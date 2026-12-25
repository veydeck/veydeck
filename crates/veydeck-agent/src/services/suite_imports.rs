//! 节点导入任务的持久化状态机。取消与提交用条件更新互斥，终态不可覆盖。
use crate::{
    state::DbPool,
    types::{ApiError, ApiResult},
};
use sqlx::Row;
use veydeck_contracts::{
    api::ErrorCode,
    files::{CreateTrafficImport, TrafficImportStatus, TrafficImportTask},
};

/// 主控短暂离线不会影响执行。Agent 重启时不能重放可能已提交的表单。
pub(crate) async fn initialize(pool: &DbPool) -> ApiResult<()> {
    sqlx::query(
        "UPDATE traffic_imports SET status='failed', finished_at=unixepoch(),
        error_summary='Agent restarted during import; check the traffic library before retrying'
        WHERE finished_at IS NULL",
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// 统一将持久化状态映射为对外快照，隐藏本地项目位置和身份信息。
fn snapshot(row: sqlx::sqlite::SqliteRow) -> ApiResult<TrafficImportTask> {
    Ok(TrafficImportTask {
        source_instance_id: row.try_get("source_instance_id")?,
        artifact_id: row.try_get("artifact_id")?,
        task_id: row.try_get("task_id")?,
        path: row.try_get("path")?,
        target_instance_id: row.try_get("target_instance_id")?,
        status: match row.try_get::<&str, _>("status")? {
            "queued" => TrafficImportStatus::Queued,
            "running" => TrafficImportStatus::Running,
            "committing" => TrafficImportStatus::Committing,
            "completed" => TrafficImportStatus::Completed,
            "failed" => TrafficImportStatus::Failed,
            "cancelled" => TrafficImportStatus::Cancelled,
            _ => return Err(ApiError::internal("Invalid import state")),
        },
        total_bytes: row.try_get::<i64, _>("total_bytes")? as u64,
        transferred_bytes: row.try_get::<i64, _>("transferred_bytes")? as u64,
        import_id: row.try_get("import_id")?,
        error_summary: row.try_get("error_summary")?,
        created_at: row.try_get("created_at")?,
    })
}

/// 任务标识与操作者联合校验，避免跨账号读取文件路径和导入结果。
pub(crate) async fn get(pool: &DbPool, actor: i64, id: &str) -> ApiResult<TrafficImportTask> {
    snapshot(
        sqlx::query("SELECT * FROM traffic_imports WHERE task_id=? AND actor_id=?")
            .bind(id)
            .bind(actor)
            .fetch_optional(pool)
            .await?
            .ok_or(ApiError::NotFound)?,
    )
}

/// 活动列表只包含当前用户尚未进入终态的任务。
pub(crate) async fn active(pool: &DbPool, actor: i64) -> ApiResult<Vec<TrafficImportTask>> {
    sqlx::query(
        "SELECT * FROM traffic_imports WHERE actor_id=? AND finished_at IS NULL ORDER BY created_at",
    )
    .bind(actor)
    .fetch_all(pool)
    .await?
    .into_iter()
    .map(snapshot)
    .collect()
}

/// 取消与上传结束标记使用同一行状态竞争，提交后只返回实际状态。
pub(crate) async fn cancel_owned(
    pool: &DbPool,
    actor: i64,
    id: &str,
) -> ApiResult<TrafficImportTask> {
    sqlx::query(
        "UPDATE traffic_imports SET status='cancelled',finished_at=unixepoch()
        WHERE task_id=? AND actor_id=? AND status IN ('queued','running')",
    )
    .bind(id)
    .bind(actor)
    .execute(pool)
    .await?;
    get(pool, actor, id).await
}

/// 相同任务 ID 可安全重试。重复点击和跨窗口并发提交由唯一索引隔离。
pub(crate) async fn enqueue(
    pool: &DbPool,
    actor: i64,
    request: &CreateTrafficImport,
    size: u64,
) -> ApiResult<(TrafficImportTask, bool)> {
    let inserted = sqlx::query(
        "INSERT INTO traffic_imports(task_id, actor_id, path, revision, target_instance_id, status, total_bytes)
         VALUES(?,?,?,?,?,'queued',?) ON CONFLICT DO NOTHING",
    )
    .bind(&request.task_id)
    .bind(actor)
    .bind(&request.path)
    .bind(&request.revision)
    .bind(&request.target_instance_id)
    .bind(size as i64)
    .execute(pool)
    .await?
    .rows_affected() == 1;
    let row = sqlx::query(
        "SELECT * FROM traffic_imports
         WHERE task_id=? AND actor_id=? AND path=? AND revision=? AND target_instance_id=? AND artifact_id IS NULL",
    )
    .bind(&request.task_id)
    .bind(actor)
    .bind(&request.path)
    .bind(&request.revision)
    .bind(&request.target_instance_id)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| {
        ApiError::conflict(
            ErrorCode::FileOperationConflict,
            "Import already active or task ID reused",
        )
    })?;
    Ok((snapshot(row)?, inserted))
}

/// 终态只允许写入一次，取消后迟到的网络错误不覆盖取消结果。
pub(crate) async fn finish(pool: &DbPool, id: &str, result: ApiResult<String>) -> ApiResult<()> {
    let (status, import_id, error) = match result {
        Ok(value) => ("completed", Some(value), None),
        Err(err) => {
            tracing::warn!(task_id=id,code=?err.code,"Node-local traffic import failed");
            ("failed", None, Some(err.message.to_string()))
        }
    };
    sqlx::query(
        "UPDATE traffic_imports SET status=?,import_id=?,error_summary=?,finished_at=unixepoch()
        WHERE task_id=? AND finished_at IS NULL",
    )
    .bind(status)
    .bind(import_id)
    .bind(error)
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

/// 获得并发槽位后才开始读取源文件，排队中取消的任务不能复活。
pub(crate) async fn begin(pool: &DbPool, id: &str) -> ApiResult<()> {
    let result = sqlx::query(
        "UPDATE traffic_imports SET status='running' WHERE task_id=? AND status='queued'",
    )
    .bind(id)
    .execute(pool)
    .await?;
    if result.rows_affected() != 1 {
        return Err(ApiError::validation("Import cancelled"));
    }
    Ok(())
}

/// 记录已送入传输流的字节。最终更新与取消互斥，成功后才可发出表单尾。
pub(crate) async fn progress(
    pool: &DbPool,
    id: &str,
    bytes: u64,
    committing: bool,
) -> ApiResult<()> {
    let status = if committing { "committing" } else { "running" };
    let updated = sqlx::query(
        "UPDATE traffic_imports SET transferred_bytes=?1, status=?2
         WHERE task_id=?3 AND status='running' AND transferred_bytes<=?1 AND total_bytes>=?1
         AND (?2!='committing' OR total_bytes=?1)",
    )
    .bind(bytes as i64)
    .bind(status)
    .bind(id)
    .execute(pool)
    .await?;
    if updated.rows_affected() != 1 {
        return Err(ApiError::validation("Import cancelled or invalid progress"));
    }
    Ok(())
}

/// 检查提交边界，目标提前返回成功不能绕过表单末尾的版本校验。
pub(crate) async fn committing(pool: &DbPool, id: &str) -> ApiResult<bool> {
    Ok(
        sqlx::query_scalar("SELECT status='committing' FROM traffic_imports WHERE task_id=?")
            .bind(id)
            .fetch_one(pool)
            .await?,
    )
}

/// 检查取消是否已经落盘，等待网络的任务也可以及时退出。
pub(crate) async fn cancelled(pool: &DbPool, id: &str) -> ApiResult<bool> {
    Ok(
        sqlx::query_scalar("SELECT status='cancelled' FROM traffic_imports WHERE task_id=?")
            .bind(id)
            .fetch_one(pool)
            .await?,
    )
}

/// 排队前取得成品租约后登记展示名称和真实长度，取消的任务不得复活。
pub(crate) async fn set_capture_metadata(
    pool: &DbPool,
    id: &str,
    size: u64,
    name: &str,
) -> ApiResult<()> {
    let changed = sqlx::query(
        "UPDATE traffic_imports SET total_bytes=?,path=? WHERE task_id=? AND status='queued'",
    )
    .bind(size as i64)
    .bind(name)
    .bind(id)
    .execute(pool)
    .await?;
    if changed.rows_affected() != 1 {
        return Err(ApiError::validation("Import cancelled"));
    }
    Ok(())
}

/// 唯一索引串行化不同窗口的提交。相同任务可重试，其他用户只能看到冲突。
pub(crate) async fn enqueue_capture(
    pool: &DbPool,
    actor: i64,
    input: &veydeck_contracts::files::CaptureImport,
) -> ApiResult<(TrafficImportTask, bool)> {
    let pair = &input.endpoints;
    let mut tx = pool.begin().await?;
    let inserted = sqlx::query(
        "INSERT INTO traffic_imports(
            task_id,actor_id,path,revision,target_instance_id,status,total_bytes,source_instance_id,artifact_id
         ) VALUES(?,?,?,?,?,'queued',0,?,?) ON CONFLICT DO NOTHING",
    )
    .bind(&input.task_id)
    .bind(actor)
    .bind(format!("capture-{}.pcap",input.artifact_id))
    .bind(&input.artifact_id)
    .bind(&pair.target_instance_id)
    .bind(&pair.source_instance_id)
    .bind(&input.artifact_id)
    .execute(&mut *tx).await?.rows_affected()==1;
    let row = sqlx::query(
        "SELECT * FROM traffic_imports
         WHERE actor_id=?1 AND source_instance_id=?2 AND artifact_id=?3 AND target_instance_id=?4
           AND (task_id=?5 OR (finished_at IS NULL AND NOT EXISTS(
               SELECT 1 FROM traffic_imports WHERE task_id=?5
           )))",
    )
    .bind(actor)
    .bind(&pair.source_instance_id)
    .bind(&input.artifact_id)
    .bind(&pair.target_instance_id)
    .bind(&input.task_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| {
        ApiError::conflict(
            ErrorCode::FileOperationConflict,
            "Capture import in progress or task ID reused",
        )
    })?;
    tx.commit().await?;
    Ok((snapshot(row)?, inserted))
}
