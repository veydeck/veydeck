//! 节点离线备份。每个快照对应一个已确认归属的本地卷或业务目录。
use super::*;
use std::os::unix::ffi::OsStrExt;
use tokio::fs;

/// 客户端只能提交实例标识和卷名，不接受路径、归档文件或命令。
#[derive(Deserialize, Serialize, PartialEq, Debug)]
#[serde(rename_all = "camelCase")]
pub(in crate::api::docker) struct Resource {
    project: String,
    instance_id: String,
    version: String,
    volume: Option<String>,
}

/// 归档和清单一并提交，未完成的目录不会进入列表。
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    id: Uuid,
    resource: Resource,
    created_at: u64,
    bytes: u64,
    sha256: String,
}

/// 备份独立于 Compose 部署目录，升级和卸载不删除快照。
fn root() -> PathBuf {
    veydeck_contracts::paths::data_dir().join("suite-backups")
}

/// 从 Agent 已登记的实例和 Docker 元数据解析本地路径。
async fn resolve(state: &AppState, r: &Resource) -> ApiResult<PathBuf> {
    validate_project_name(&r.project)?;
    let meta = read_suite_metadata(&r.project).await?;
    let disabled:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM suite_lifecycle l JOIN docker_compose_projects p ON p.name=l.project_name WHERE p.management_kind='suite' AND l.project_name=? AND l.desired_state='disabled')")
        .bind(&r.project).fetch_one(&state.metadata_db).await?;
    if !disabled
        || !meta.managed()
        || meta.instance_id != r.instance_id
        || meta.version != r.version
        || meta.compose_project_name != r.project
    {
        return Err(ApiError::BadRequest(
            "Stop the matching suite version first".into(),
        ));
    }
    require_suite_docker(state).await?;
    let docker = state.docker_client().await?;
    let path = if let Some(name) = &r.volume {
        validate_id("volume", name)?;
        let v = docker.inspect_volume(name).await?;
        if v.driver != "local"
            || !v.options.is_empty()
            || v.labels.get("com.docker.compose.project") != Some(&r.project)
            || !v.labels.contains_key("com.docker.compose.volume")
            || v.labels.get("veydeck.owner").map(String::as_str) != Some("suite")
        {
            return Err(ApiError::ForbiddenResource);
        }
        PathBuf::from(v.mountpoint)
    } else {
        crate::api::suite_services::owned_directories()
            .await?
            .into_iter()
            .find(|(p, id, _)| p == &r.project && id == &r.instance_id)
            .ok_or(ApiError::ForbiddenResource)?
            .2
    };
    if !path.is_absolute()
        || path.parent().is_none()
        || fs::canonicalize(&path).await? != path
        || !fs::metadata(&path).await?.is_dir()
    {
        return Err(ApiError::ForbiddenResource);
    }
    for c in docker
        .list_containers(None::<query_parameters::ListContainersOptions>)
        .await?
    {
        if c.labels
            .as_ref()
            .and_then(|l| l.get("com.docker.compose.project"))
            == Some(&r.project)
            || c.mounts.iter().flatten().any(|m| {
                m.source.as_deref().is_some_and(|s| {
                    !s.is_empty() && (FsPath::new(s).starts_with(&path) || path.starts_with(s))
                })
            })
        {
            return Err(ApiError::BadRequest("Suite data still in use".into()));
        }
    }
    Ok(path)
}

/// 使用节点内置工具流式计算摘要，不把归档载入内存。
async fn checksum(file: &FsPath) -> ApiResult<String> {
    let output = Command::new("sha256sum")
        .arg("--")
        .arg(file)
        .output()
        .await?;
    if !output.status.success() {
        return Err(ApiError::Internal("Cannot read suite backup".into()));
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_owned())
}

/// 只接受平台生成的归档，在独立目录中解包并保留文件属性。
async fn archive(path: &FsPath, file: &FsPath, extract: bool) -> ApiResult<()> {
    let mut cmd = Command::new("tar");
    cmd.args(["--numeric-owner", "--acls", "--xattrs", "--sparse"]);
    if extract {
        cmd.arg("-xpf").arg(file);
    } else {
        cmd.args(["--one-file-system", "-cf"]).arg(file).arg(".");
    }
    if !cmd
        .current_dir(path)
        .kill_on_drop(true)
        .status()
        .await?
        .success()
    {
        return Err(ApiError::Internal("Suite archive operation failed".into()));
    }
    Ok(())
}

/// 同文件系统原子交换，遇到挂载点或不支持交换的文件系统时保持原数据。
fn exchange(live: &FsPath, stage: &FsPath) -> std::io::Result<()> {
    let left = std::ffi::CString::new(live.as_os_str().as_bytes())?;
    let right = std::ffi::CString::new(stage.as_os_str().as_bytes())?;
    // 直接调用内核，避免依赖 musl 静态库中缺失的 renameat2 包装函数。
    // SAFETY: 参数按 renameat2 的顺序传入，两个 C 字符串在系统调用结束前保持有效。
    if unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            left.as_ptr(),
            libc::AT_FDCWD,
            right.as_ptr(),
            libc::RENAME_EXCHANGE,
        )
    } != 0
    {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// 仅列出属于当前实例的已完成快照，其他版本可见但不能覆盖当前版本。
pub(in crate::api::docker) async fn list(Query(q): Query<Resource>) -> ApiResult<Response> {
    validate_project_name(&q.project)?;
    let meta = read_suite_metadata(&q.project).await?;
    if meta.instance_id != q.instance_id {
        return Err(ApiError::ForbiddenResource);
    }
    let mut rows = vec![];
    if root().try_exists()? {
        let mut dirs = fs::read_dir(root()).await?;
        while let Some(dir) = dirs.next_entry().await? {
            if dir.file_type().await?.is_dir()
                && let Ok(id) = Uuid::parse_str(&dir.file_name().to_string_lossy())
                && let Ok(row) = read_snapshot(id).await
                && row.resource.instance_id == q.instance_id
                && row.resource.project == q.project
            {
                rows.push(row);
            }
        }
    }
    rows.sort_by_key(|s| std::cmp::Reverse(s.created_at));
    Ok(ApiResponse::success_with_raw("Suite backups", rows).into_response())
}

/// 校验清单身份，归档路径完全由 UUID 派生。
async fn read_snapshot(id: Uuid) -> ApiResult<Snapshot> {
    let dir = root().join(id.to_string());
    if !fs::symlink_metadata(&dir).await?.is_dir() {
        return Err(ApiError::ForbiddenResource);
    }
    let row: Snapshot = serde_json::from_slice(&fs::read(dir.join("snapshot.json")).await?)
        .map_err(|_| ApiError::BadRequest("Invalid snapshot".into()))?;
    if row.id != id {
        return Err(ApiError::ForbiddenResource);
    }
    Ok(row)
}

/// 先构建私有临时目录，校验完成后才原子发布。
async fn save(resource: Resource, path: &FsPath) -> ApiResult<Snapshot> {
    let id = Uuid::new_v4();
    let stage = root().join(format!(".{id}"));
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(root())
        .await?;
    fs::DirBuilder::new().mode(0o700).create(&stage).await?;
    let result = async {
        let file = stage.join("data.tar");
        archive(path, &file, false).await?;
        let row = Snapshot {
            id,
            resource,
            created_at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
            bytes: fs::metadata(&file).await?.len(),
            sha256: checksum(&file).await?,
        };
        fs::write(
            stage.join("snapshot.json"),
            serde_json::to_vec(&row).map_err(|e| ApiError::Internal(e.to_string()))?,
        )
        .await?;
        fs::rename(&stage, root().join(id.to_string())).await?;
        Ok(row)
    }
    .await;
    if result.is_err() {
        let _ = fs::remove_dir_all(stage).await;
    }
    result
}

/// 断开浏览器后仍持有生命周期锁直到归档完成。
pub(in crate::api::docker) async fn create(
    State(state): State<Arc<AppState>>,
    _context: DockerOperationContext,
    Json(r): Json<Resource>,
) -> ApiResult<Response> {
    let row = tokio::spawn(async move {
        validate_project_name(&r.project)?;
        let _guard = suite_lifecycle::change_guard()?;
        let _lock = suite_lifecycle::project_guard(&r.project).await;
        let path = resolve(&state, &r).await?;
        save(r, &path).await
    })
    .await
    .map_err(|e| ApiError::Internal(e.to_string()))??;
    Ok(ApiResponse::success_with_raw("Suite backup created", row).into_response())
}

/// 对完整性和目标身份进行二次核对，恢复前自动保留当前数据。
pub(in crate::api::docker) async fn restore(
    State(state): State<Arc<AppState>>,
    _context: DockerOperationContext,
    Path(id): Path<Uuid>,
    Json(r): Json<Resource>,
) -> ApiResult<Response> {
    tokio::spawn(async move {
        validate_project_name(&r.project)?;
        let _guard = suite_lifecycle::change_guard()?;
        let _lock = suite_lifecycle::project_guard(&r.project).await;
        let row = read_snapshot(id).await?;
        let file = root().join(id.to_string()).join("data.tar");
        if row.resource != r || row.sha256 != checksum(&file).await? {
            return Err(ApiError::BadRequest("Backup mismatch".into()));
        }
        let path = resolve(&state, &r).await?;
        let stage = path.with_file_name(format!(".restore-{}", Uuid::new_v4()));
        fs::DirBuilder::new().mode(0o700).create(&stage).await?;
        let result = async {
            archive(&stage, &file, true).await?;
            if resolve(&state, &r).await? != path {
                return Err(ApiError::ForbiddenResource);
            }
            save(r, &path).await?;
            exchange(&path, &stage)?;
            Ok::<_, ApiError>(())
        }
        .await;
        if let Err(e) = fs::remove_dir_all(stage).await {
            tracing::warn!(error=%e,"Suite restore cleanup deferred");
        }
        result
    })
    .await
    .map_err(|e| ApiError::Internal(e.to_string()))??;
    Ok(ApiResponse::ok("Suite backup restored").into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 解包和校验失败不能提前触碰原目录，成功交换后旧内容留在暂存目录。
    #[tokio::test]
    async fn archive_restore_keeps_live_data_until_atomic_exchange() {
        let base = std::env::temp_dir().join(format!("veydeck-backup-{}", Uuid::new_v4()));
        let live = base.join("live");
        let stage = base.join("stage");
        let file = base.join("data.tar");
        fs::create_dir_all(&live).await.unwrap();
        fs::create_dir(&stage).await.unwrap();
        fs::write(live.join("data"), "saved").await.unwrap();
        fs::symlink("data", live.join("link")).await.unwrap();
        archive(&live, &file, false).await.unwrap();
        let digest = checksum(&file).await.unwrap();
        fs::write(live.join("data"), "current").await.unwrap();
        archive(&stage, &file, true).await.unwrap();
        assert_eq!(fs::read(live.join("data")).await.unwrap(), b"current");
        exchange(&live, &stage).unwrap();
        assert_eq!(fs::read(live.join("link")).await.unwrap(), b"saved");
        assert_eq!(fs::read(stage.join("data")).await.unwrap(), b"current");
        fs::write(&file, "bad").await.unwrap();
        assert_ne!(checksum(&file).await.unwrap(), digest);
        fs::remove_dir_all(base).await.unwrap();
    }
}
