//! 将节点上的抓包文件作为独立副本导入同节点流量解析实例。

use super::*;
use crate::models::{
    apps::{AppSummary, list_apps},
    suites::{SuiteInstanceSummary, fetch_instance_by_suite_and_node},
};
use serde::Serialize;
use veydeck_contracts::files::{CaptureEndpoints, CaptureImport, CaptureLookup};
use veydeck_contracts::files::{CreateTrafficImport, TrafficImportStatus, TrafficImportTask};

const SUITE_ID: &str = "veydeck.packet";
const BASE: &str = "/api/v1/agent/docker";

/// 宿主只允许窗口请求本节点的成品，安装项目名和目标入口均由主控解析。
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct CaptureSelection {
    source_instance_id: String,
    artifact_id: String,
    task_id: String,
}

/// 一个窗口的成品状态一次批量查询。
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct CaptureQuery {
    source_instance_id: String,
    artifacts: Vec<String>,
}

/// 按节点和套件身份绑定来源，不信任浏览器的项目名或目标 URL。
async fn simulation(
    pool: &crate::state::DbPool,
    node: &str,
    id: &str,
) -> ApiResult<SuiteInstanceSummary> {
    fetch_instance_by_suite_and_node(pool, "veydeck.protocol-simulation", node)
        .await?
        .filter(|s| s.instance_id == id && s.status == "enabled" && s.node_id == node)
        .ok_or(ApiError::ForbiddenResource)
}

/// 仅将从数据库确定的安装身份发送给节点。
fn capture_endpoints(
    source: SuiteInstanceSummary,
    target: SuiteInstanceSummary,
) -> CaptureEndpoints {
    CaptureEndpoints {
        source_instance_id: source.instance_id,
        source_project: source.compose_project_name,
        target_instance_id: target.instance_id,
        target_project: target.compose_project_name,
    }
}

/// 区分未安装、停用和入口故障，目标实例不对套件前端暴露。
pub(super) async fn lookup_captures(
    State(state): State<Arc<AppState>>,
    Path(node): Path<String>,
    admin: AuthenticatedAdmin,
    headers: HeaderMap,
    Json(input): Json<CaptureQuery>,
) -> ApiResult<Response> {
    let pool = &state.metadata_db;
    let source = simulation(pool, &node, &input.source_instance_id).await?;
    let response = |status: &str, artifacts: Vec<String>| {
        ApiResponse::success_with_raw(
            "Capture availability",
            Some(json!({"status":status,"artifacts":artifacts})),
        )
        .into_response()
    };
    let Some(target) = fetch_instance_by_suite_and_node(pool, SUITE_ID, &node).await? else {
        return Ok(response("missing", vec![]));
    };
    if target.status != "enabled" {
        return Ok(response(
            if target.status == "disabled" {
                "disabled"
            } else {
                "unavailable"
            },
            vec![],
        ));
    }
    if input.artifacts.len() > 256 {
        return Err(ApiError::validation("Too many capture IDs"));
    }
    let artifacts = input
        .artifacts
        .iter()
        .map(|id| task_id(id))
        .collect::<ApiResult<Vec<_>>>()?;
    let Ok((target, _)) = resolve_target(pool, &node, None).await else {
        return Ok(response("unavailable", vec![]));
    };
    let payload = CaptureLookup {
        endpoints: capture_endpoints(source, target),
        artifacts,
    };
    let (client, _) = node_client(&state, &node).await?;
    let result: ApiResult<std::collections::HashMap<String, String>> = client
        .post_domain_with_operation_context(
            &format!("{BASE}/capture-imports/lookup"),
            &payload,
            &operation_context(&admin, &headers)?,
        )
        .await;
    Ok(match result {
        Ok(found) => response("ready", found.into_keys().collect()),
        Err(_) => response("unavailable", vec![]),
    })
}

/// 提交时重新验证来源、目标及操作者，导入完成后沿用任务中心的打开逻辑。
pub(super) async fn create_capture(
    State(state): State<Arc<AppState>>,
    Path(node): Path<String>,
    admin: AuthenticatedAdmin,
    headers: HeaderMap,
    Json(input): Json<CaptureSelection>,
) -> ApiResult<Response> {
    let context = operation_context(&admin, &headers)?;
    let pool = &state.metadata_db;
    let source = simulation(pool, &node, &input.source_instance_id).await?;
    let (target, _) = resolve_target(pool, &node, None).await?;
    let payload = CaptureImport {
        endpoints: capture_endpoints(source, target),
        task_id: task_id(&input.task_id)?,
        artifact_id: task_id(&input.artifact_id)?,
    };
    let (client, _) = node_client(&state, &node).await?;
    let task: TrafficImportTask = client
        .post_domain_with_operation_context(&format!("{BASE}/capture-imports"), &payload, &context)
        .await?;
    file_task_audit::register_import(pool, &node, &task.task_id, &context).await;
    if task.status.is_terminal() {
        return import_response(pool, &node, &headers, task).await;
    }
    Ok((
        StatusCode::ACCEPTED,
        ApiResponse::success_with_raw("Capture accepted", Some(task)),
    )
        .into_response())
}

/// 仅接收文件管理器的选中版本，目标实例由主控查询并固定。
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct SendRequest {
    task_id: String,
    path: String,
    revision: String,
}

/// 导入完成后才附带仍然有效的目标入口。
#[derive(Serialize)]
struct ImportResult {
    #[serde(flatten)]
    task: TrafficImportTask,
    app: Option<AppSummary>,
}

/// 仅从指定节点解析已启用实例及入口，不使用其他节点的安装作为后备。
async fn resolve_target(
    pool: &crate::state::DbPool,
    node_id: &str,
    locale: Option<&str>,
) -> ApiResult<(SuiteInstanceSummary, AppSummary)> {
    let instance = fetch_instance_by_suite_and_node(pool, SUITE_ID, node_id)
        .await?
        .ok_or_else(|| {
            ApiError::validation("Traffic analysis is not installed on this node")
                .with_message_key("fileBrowser.trafficNotInstalled")
        })?;
    if instance.status != "enabled" {
        return Err(ApiError::validation("Please enable traffic analysis first")
            .with_message_key("fileBrowser.enableTrafficAnalysisFirst"));
    }
    let app = list_apps(pool, locale, Some(node_id))
        .await?
        .into_iter()
        .find(|app| {
            app.suite_instance_id.as_deref() == Some(&instance.instance_id)
                && app.app_entry_id.as_deref() == Some("main")
                && app.entry_type.as_deref() == Some("proxied_web")
        })
        .ok_or_else(|| {
            ApiError::validation("Traffic analysis web entry is unavailable")
                .with_message_key("fileBrowser.trafficEntryUnavailable")
        })?;
    Ok((instance, app))
}

/// 所有路径段只使用规范 UUID。
fn task_id(value: &str) -> ApiResult<String> {
    uuid::Uuid::parse_str(value)
        .map(|id| id.to_string())
        .map_err(|_| ApiError::validation("Invalid traffic import ID"))
}

/// 将文件选择转换成固定节点的异步导入，主控不读取文件流。
pub(super) async fn create(
    State(state): State<Arc<AppState>>,
    Path(node): Path<String>,
    admin: AuthenticatedAdmin,
    headers: HeaderMap,
    Json(request): Json<SendRequest>,
) -> ApiResult<Response> {
    let context = operation_context(&admin, &headers)?;
    let result: ApiResult<TrafficImportTask> = async {
        let (target, _) = resolve_target(&state.metadata_db, &node, None).await?;
        let (client, _) = node_client(&state, &node).await?;
        let payload = CreateTrafficImport {
            task_id: task_id(&request.task_id)?,
            path: request.path.clone(),
            revision: request.revision,
            target_instance_id: target.instance_id,
            target_project: target.compose_project_name,
        };
        client
            .post_domain_with_operation_context(
                &format!("{BASE}/traffic-imports"),
                &payload,
                &context,
            )
            .await
    }
    .await;
    if result.is_err() {
        record_sync_operation(
            &state,
            &admin,
            &headers,
            &node,
            SyncOperationLog {
                event: "file_send_to_traffic_analysis",
                method: "POST",
                target: &request.path,
                high_impact: false,
                durability: None,
            },
            &result,
        );
    }
    let task = result?;
    if task.status.is_terminal() {
        // 使用相同 ID 重试已完成的任务时，同样核对打开的实例。
        return import_response(&state.metadata_db, &node, &headers, task).await;
    }
    file_task_audit::register_import(&state.metadata_db, &node, &task.task_id, &context).await;
    Ok((
        StatusCode::ACCEPTED,
        ApiResponse::success_with_raw("Import accepted", Some(task)),
    )
        .into_response())
}

/// 刷新桌面时只恢复当前账号的活动任务。
pub(super) async fn active(
    State(state): State<Arc<AppState>>,
    Path(node): Path<String>,
    admin: AuthenticatedAdmin,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let (client, _) = node_client(&state, &node).await?;
    let tasks: Vec<TrafficImportTask> = client
        .get_domain_with_operation_context(
            &format!("{BASE}/traffic-imports/active"),
            &operation_context(&admin, &headers)?,
        )
        .await?;
    Ok(ApiResponse::success_with_raw("Active imports", Some(tasks)).into_response())
}

/// 桌面与后台审计协调器按相同身份查询任务。
pub(crate) async fn read_task(
    client: &NodeRuntimeClient,
    id: &str,
    context: &AgentOperationContext,
) -> ApiResult<TrafficImportTask> {
    client
        .get_domain_with_operation_context(
            &format!("{BASE}/traffic-import/{}/detail", task_id(id)?),
            context,
        )
        .await
}

/// 目标卸载或重装时保留导入事实，禁止将旧文件 ID 交给另一实例。
async fn import_response(
    pool: &crate::state::DbPool,
    node: &str,
    headers: &HeaderMap,
    task: TrafficImportTask,
) -> ApiResult<Response> {
    let app = if task.status == TrafficImportStatus::Completed {
        let locale = headers
            .get(header::ACCEPT_LANGUAGE)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split([',', ';']).next());
        match resolve_target(pool, node, locale).await {
            Ok((target, app)) if target.instance_id == task.target_instance_id => Some(app),
            Ok(_) => None,
            Err(error) if error.status.is_client_error() => None,
            Err(error) => return Err(error),
        }
    } else {
        None
    };
    Ok(
        ApiResponse::success_with_raw("Import status", Some(ImportResult { task, app }))
            .into_response(),
    )
}

/// 返回节点保存的快照，控制请求没有文件传输时限。
pub(super) async fn detail(
    State(state): State<Arc<AppState>>,
    Path((node, id)): Path<(String, String)>,
    admin: AuthenticatedAdmin,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let (client, _) = node_client(&state, &node).await?;
    let task = read_task(&client, &id, &operation_context(&admin, &headers)?).await?;
    import_response(&state.metadata_db, &node, &headers, task).await
}

/// 取消与完成可能同时发生，始终回传节点确认的最终状态。
pub(super) async fn cancel(
    State(state): State<Arc<AppState>>,
    Path((node, id)): Path<(String, String)>,
    admin: AuthenticatedAdmin,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let (client, _) = node_client(&state, &node).await?;
    let task = client
        .post_domain_with_operation_context(
            &format!("{BASE}/traffic-import/{}/cancel", task_id(&id)?),
            &json!({}),
            &operation_context(&admin, &headers)?,
        )
        .await?;
    import_response(&state.metadata_db, &node, &headers, task).await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 调用方不能改选目标套件或向内部路径插入额外 URL 片段。
    #[test]
    fn source_does_not_accept_arbitrary_targets() {
        assert!(task_id("../file/detail").is_err());
        assert!(
            serde_json::from_value::<SendRequest>(
                json!({"taskId":"id","path":"/a.pcap","revision":"1","targetProject":"other"})
            )
            .is_err()
        );
    }

    /// 其他节点的实例不作为后备，未启用及卸载后的旧状态均不能导入。
    #[tokio::test]
    async fn target_resolution_is_node_scoped_and_requires_enabled_instance() {
        use crate::models::suites::{
            SuiteManifest, SuitePackageSnapshot, import_package, insert_instance,
            update_instance_status,
        };
        let pool = crate::test_support::setup_test_db().await;
        let manifest: SuiteManifest = serde_json::from_value(json!({
            "kind": "ComposeSuite",
            "metadata": {"suiteId": SUITE_ID, "slug": "packet", "version": "1.0.0", "name": "流量解析", "icon": "assets/icon.png", "minVeydeckVersion": "0.1.0"},
            "compatibility": {"platformContractVersion": 1},
            "runtime": {"type": "compose", "composeFile": "compose.yaml"},
            "appEntries": [{"id": "main", "title": "流量解析", "type": "proxied_web"}]
        })).unwrap();
        let package_id = import_package(
            &pool,
            &manifest,
            &SuitePackageSnapshot { files: vec![] },
            "checksum",
        )
        .await
        .unwrap();
        let instance = SuiteInstanceSummary {
            package_id,
            instance_id: "packet-instance".to_owned(),
            suite_id: SUITE_ID.to_owned(),
            version: "1.0.0".to_owned(),
            platform_contract_version: 1,
            node_id: "node-a".to_owned(),
            compose_project_name: "veydeck-packet".to_owned(),
            status: "enabled".to_owned(),
            last_error: None,
            created_at: String::new(),
            updated_at: String::new(),
        };
        insert_instance(&pool, &instance).await.unwrap();
        sqlx::query("INSERT INTO suite_app_entries (app_id, suite_instance_id, node_id, app_entry_id, title, icon, entry_type, entry_target) VALUES ('packet-app', 'packet-instance', 'node-a', 'main', '流量解析', '/icon.png', 'proxied_web', '/suite/')").execute(&pool).await.unwrap();
        assert!(
            simulation(&pool, "node-a", "packet-instance")
                .await
                .is_err()
        );
        let mut sim_manifest = manifest;
        sim_manifest.metadata.suite_id = "veydeck.protocol-simulation".into();
        sim_manifest.metadata.slug = "protocol-simulation".into();
        let source_package = import_package(
            &pool,
            &sim_manifest,
            &SuitePackageSnapshot { files: vec![] },
            "source-checksum",
        )
        .await
        .unwrap();
        let source = SuiteInstanceSummary {
            package_id: source_package,
            instance_id: "sim-instance".into(),
            suite_id: "veydeck.protocol-simulation".into(),
            compose_project_name: "sim".into(),
            ..instance.clone()
        };
        insert_instance(&pool, &source).await.unwrap();
        assert!(simulation(&pool, "node-a", "sim-instance").await.is_ok());
        assert!(simulation(&pool, "node-b", "sim-instance").await.is_err());
        assert!(
            simulation(&pool, "node-a", "previous-instance")
                .await
                .is_err()
        );
        update_instance_status(&pool, "sim-instance", "disabled", None)
            .await
            .unwrap();
        assert!(simulation(&pool, "node-a", "sim-instance").await.is_err());
        assert!(resolve_target(&pool, "local", None).await.is_err());
        assert!(resolve_target(&pool, "node-b", None).await.is_err());
        let (target, app) = resolve_target(&pool, "node-a", None).await.unwrap();
        assert_eq!(target.instance_id, "packet-instance");
        assert_eq!(app.node_id.as_deref(), Some("node-a"));
        // 已重新安装的同名套件禁止接收旧文件 ID，任务完成状态仍然可查。
        for (instance_id, can_open) in [("packet-instance", true), ("old-instance", false)] {
            let response = import_response(
                &pool,
                "node-a",
                &HeaderMap::new(),
                TrafficImportTask {
                    source_instance_id: None,
                    artifact_id: None,
                    task_id: uuid::Uuid::now_v7().to_string(),
                    path: "/capture.pcap".into(),
                    target_instance_id: instance_id.into(),
                    status: TrafficImportStatus::Completed,
                    total_bytes: 42,
                    transferred_bytes: 42,
                    import_id: Some("pcap1".into()),
                    error_summary: None,
                    created_at: String::new(),
                },
            )
            .await
            .unwrap();
            let bytes = axum::body::to_bytes(response.into_body(), 65536)
                .await
                .unwrap();
            let parsed: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(parsed["data"]["status"], "completed");
            assert_eq!(parsed["data"]["app"].is_object(), can_open);
        }
        for status in ["disabled", "disabling", "uninstalling", "error"] {
            update_instance_status(&pool, "packet-instance", status, None)
                .await
                .unwrap();
            assert!(resolve_target(&pool, "node-a", None).await.is_err());
        }
    }
}
