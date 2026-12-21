//! 主控保留旧绑定直到 Agent 确认切换。连接中断时只允许重新确认原目标。
use super::*;
use crate::models::suites::{test_channel_enabled, write_entries};

/// 恢复请求不接受新的候选版本。
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RequestBody {
    package_id: Option<String>,
}

/// 新请求还需通过通道检查，恢复已登记目标时仍强制执行版本边界。
fn check_version(old: &str, new: &str, test: bool) -> ApiResult<()> {
    let parse =
        |v: &str| semver::Version::parse(v).map_err(|_| ApiError::validation("invalid version"));
    let next = parse(new)?;
    if !veydeck_upgrade::suite::can_upgrade_suite(&parse(old)?, &next)
        || (!test && !next.pre.is_empty())
    {
        return Err(ApiError::validation("version unavailable for upgrade"));
    }
    Ok(())
}

/// 只有持有实例运行锁的 Master 才能报告执行中，重启后保留原目标等待确认。
pub(super) async fn tasks(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    let rows = sqlx::query_as::<_, (String, String, String, i64, Option<i64>, Option<String>)>(
        "SELECT task_id, from_version, to_version, started_at, finished_at, error
         FROM suite_upgrade_tasks WHERE instance_id=?
         ORDER BY started_at DESC, task_id DESC LIMIT 20",
    )
    .bind(&id)
    .fetch_all(&state.metadata_db)
    .await?;
    let running = RUNNING_INSTALLS
        .lock()
        .unwrap()
        .contains(&format!("upgrade:{id}"));
    let items = rows
        .into_iter()
        .map(|(task, old, new, start, end, error)| {
            let status = match (end, error.is_some(), running) {
                (None, _, true) => "running",
                (None, _, false) => "pending",
                (Some(_), true, _) => "failed",
                _ => "succeeded",
            };
            serde_json::json!({
                "taskId": task, "fromVersion": old, "toVersion": new, "startedAt": start,
                "finishedAt": end, "status": status, "error": error,
            })
        })
        .collect::<Vec<_>>();
    Ok(ApiResponse::success_with_raw("Suite upgrade tasks", items).into_response())
}

/// 请求断开后继续完成本地提交，避免浏览器关闭导致实例处于过渡状态。
pub(super) async fn upgrade(
    State(state): State<Arc<AppState>>,
    admin: AuthenticatedAdmin,
    ConnectInfo(conn): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<RequestBody>,
) -> ApiResult<Response> {
    let ctx = SuiteAuditContext::from_request(&admin, &headers, conn);
    let (accepted, receiver) = tokio::sync::oneshot::channel();
    let worker = tokio::spawn(async move {
        let result = execute(
            &state,
            &ctx,
            &id,
            &body,
            resolve_request_locale(&headers),
            accepted,
        )
        .await;
        let error = result.as_ref().err().map(ToString::to_string);
        finish_suite_platform_log(
            &state,
            &ctx,
            SuitePlatformLog {
                event: "suite_upgrade",
                method: "POST",
                request_path: "/api/v1/suite-instances/{instance_id}/upgrade",
                target_type: "suite_instance",
                target_id: &id,
                metadata: serde_json::json!({"package_id":body.package_id}),
                error: error.as_deref(),
            },
        );
        result
    });
    match receiver.await {
        Ok(task_id) => Ok(ApiResponse::success_with_raw(
            "Suite upgrade accepted",
            serde_json::json!({"taskId":task_id}),
        )
        .into_response()),
        Err(_) => {
            worker
                .await
                .map_err(|e| ApiError::Internal(e.to_string()))??;
            Err(ApiError::Internal("Upgrade reservation failed".into()))
        }
    }
}

/// 把升级目标和原启停状态一起保存。外键阻止切换期间删除任一版本。
async fn execute(
    state: &Arc<AppState>,
    ctx: &SuiteAuditContext,
    id: &str,
    body: &RequestBody,
    locale: Option<String>,
    accepted: tokio::sync::oneshot::Sender<String>,
) -> ApiResult<()> {
    let _guard = RunningInstall::reserve_upgrade(id)?;
    let pool = &state.metadata_db;
    let mut instance = fetch_instance(pool, id).await?.ok_or(ApiError::NotFound)?;
    let (target, status) = match (&body.package_id, instance.status.as_str()) {
        (Some(target), "enabled" | "disabled" | "installed") => {
            (target.clone(), instance.status.clone())
        }
        (None, "upgrading") => {
            sqlx::query_as::<_, (String, String)>(
                "SELECT target_id,prior_status FROM suite_upgrades WHERE instance_id=?",
            )
            .bind(id)
            .fetch_one(pool)
            .await?
        }
        _ => return Err(ApiError::validation("invalid upgrade state")),
    };
    let (manifest, package) = fetch_package_payload(pool, &target)
        .await?
        .ok_or(ApiError::NotFound)?;
    validate_manifest(&manifest, &package.files)?;
    if manifest.metadata.suite_id != instance.suite_id
        || build_compose_project_name(&manifest.metadata.slug) != instance.compose_project_name
    {
        return Err(ApiError::validation("suite identity mismatch"));
    }
    // 重放不得绕过升级规则。先检查版本，再发起任何节点请求。
    check_version(&instance.version, &manifest.metadata.version, true)?;
    ensure_suite_node_ready(state, &instance.node_id).await?;
    let client = NodeRuntimeClient::from_node_route(pool, Some(&instance.node_id)).await?;
    let task_id = if body.package_id.is_some() {
        let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
        check_version(
            &instance.version,
            &manifest.metadata.version,
            test_channel_enabled(&mut *tx).await?,
        )?;
        online::ensure_consistent_package(&mut tx, &target).await?;
        let changed=sqlx::query("UPDATE suite_instances SET status='upgrading',last_error=NULL WHERE instance_id=? AND status=? AND package_id=? AND EXISTS(SELECT 1 FROM suite_packages WHERE package_id=? AND status='available') AND NOT EXISTS(SELECT 1 FROM suite_install_tasks WHERE instance_id=? AND is_finished=0)")
            .bind(id).bind(&status).bind(&instance.package_id).bind(&target).bind(id).execute(&mut *tx).await?;
        if changed.rows_affected() != 1 {
            return Err(ApiError::validation("suite busy or unavailable"));
        }
        sqlx::query("INSERT INTO suite_upgrades VALUES(?,?,?)")
            .bind(id)
            .bind(&target)
            .bind(&status)
            .execute(&mut *tx)
            .await?;
        let task_id = new_uuid_v7();
        sqlx::query("INSERT INTO suite_upgrade_tasks(task_id,instance_id,from_version,to_version) VALUES(?,?,?,?)")
            .bind(&task_id).bind(id).bind(&instance.version).bind(&manifest.metadata.version).execute(&mut *tx).await?;
        tx.commit().await?;
        task_id
    } else {
        sqlx::query_scalar(
            "SELECT task_id FROM suite_upgrade_tasks WHERE instance_id=? AND finished_at IS NULL",
        )
        .bind(id)
        .fetch_one(pool)
        .await?
    };
    let _ = accepted.send(task_id.clone());
    let request = AgentSuiteInstallRequest {
        instance_id: id.to_owned(),
        suite_id: instance.suite_id.clone(),
        version: manifest.metadata.version.clone(),
        compose_project_name: instance.compose_project_name.clone(),
        compose_file: manifest.runtime.compose_file.clone(),
        runtime_images: normalize_runtime_images(&manifest.runtime.images),
        agent_access: manifest.runtime.agent.clone(),
        resources: manifest.runtime.resources.clone(),
        adopt_retained_data: false,
        files: package.files,
        app_entries: manifest.app_entries.clone(),
    };
    let response = client
        .post_json_with_operation_context::<serde_json::Value, _>(
            "/api/v1/agent/docker/suites/upgrade-https",
            &serde_json::json!({"fromVersion":instance.version,"target":request}),
            &ctx.agent_operation_context(),
        )
        .await
        .map_err(|e| ApiError::Internal(e.to_string()))?;
    ensure_agent_success(&response).map_err(ApiError::Internal)?;
    let error = match &response["data"]["error"] {
        serde_json::Value::Null if response["data"].get("error").is_some() => None,
        serde_json::Value::String(message) => Some(message.as_str()),
        _ => return Err(ApiError::Internal("Invalid upgrade confirmation".into())),
    };
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    if sqlx::query("DELETE FROM suite_upgrades WHERE instance_id=? AND target_id=?")
        .bind(id)
        .bind(&target)
        .execute(&mut *tx)
        .await?
        .rows_affected()
        != 1
    {
        return Err(ApiError::validation("upgrade already resolved"));
    }
    if error.is_none() {
        instance.package_id = target;
        instance.version = manifest.metadata.version.clone();
        instance.platform_contract_version =
            manifest.compatibility.platform_contract_version.into();
        if status == "enabled" {
            let entries = build_app_entry_records(
                &instance,
                &manifest.metadata.icon,
                &manifest.app_entries,
                &manifest,
                locale.as_deref(),
            );
            write_entries(&mut tx, id, &entries).await?;
        }
    }
    sqlx::query("UPDATE suite_instances SET package_id=?,version=?,platform_contract_version=?,status=?,last_error=? WHERE instance_id=?")
        .bind(&instance.package_id).bind(&instance.version).bind(instance.platform_contract_version).bind(&status).bind(error).bind(id).execute(&mut *tx).await?;
    sqlx::query("UPDATE suite_upgrade_tasks SET finished_at=unixepoch(),error=? WHERE task_id=?")
        .bind(error)
        .bind(task_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    if let Some(message) = error {
        return Err(ApiError::Internal(message.into()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn upgrade_respects_channel_and_precedence() {
        for test in [false, true] {
            assert!(check_version("1.0.0-alpha.1", "1.0.0", test).is_err());
            assert!(check_version("1.0.0-alpha.1", "2.0.0-beta.1", test).is_err());
            assert!(check_version("1.0.0", "2.0.0-alpha.1", test).is_err());
            assert!(check_version("1.0.0-beta.1", "2.0.0", test).is_ok());
        }
        assert!(check_version("1.2.9", "1.2.10", false).is_ok());
        assert!(check_version("1.2.9", "2.0.0-beta.1", false).is_err());
        assert!(check_version("1.2.9", "2.0.0-beta.1", true).is_ok());
        assert!(check_version("1.2.9", "1.2.9+build", true).is_err());
        assert!(check_version("1.2.9", "1.2.8", true).is_err());
    }
}
