//! 套件中心 API：导入、安装、生命周期管理与代理入口。

pub(crate) mod online;
mod upgrade;
use crate::api::auth::AuthenticatedAdmin;
use crate::models::NodeRuntimeClient;
use crate::models::desktop_apps::{delete_desktop_apps, hide_suite_desktop_apps};
use crate::models::logging::LogModule;
use crate::models::node_runtime_client::{AgentOperationContext, RuntimeApiError};
use crate::models::suites::{
    SuiteAppEntryManifest, SuiteAppEntryRecord, SuiteInstallTaskRecord, SuiteInstanceSummary,
    SuiteManifest, SuitePackageFile, SuitePackageSnapshot, build_compose_project_name,
    delete_instance, delete_instance_app_entries, delete_packages, fail_install_task,
    fetch_install_task, fetch_instance, fetch_instance_by_suite_and_node, fetch_package_payload,
    import_package, install_task_cancel_requested, list_catalog, list_install_tasks,
    mark_install_task_canceling, mark_install_task_recovery_pending, replace_instance_app_entries,
    reserve_installation, update_install_task, update_instance_status,
};
use crate::services::logging::{self, OperationEventBuilder};
use crate::state::{AppState, DbPool};
use crate::types::{ApiError, ApiResponse, ApiResult, new_uuid_v7};
use axum::body::Body;
use axum::extract::{
    Multipart, OriginalUri, Path, Query, Request, State, connect_info::ConnectInfo,
};
use axum::http::{HeaderMap, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, delete, get, post};
use axum::{Json, Router};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use flate2::read::GzDecoder;
use ring::digest;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::io::{Cursor, Read};
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use veydeck_contracts::api::ErrorCode;
use veydeck_contracts::types::{DockerServiceStatus, DockerStatusSummary};

const MAX_SUITE_PACKAGE_BYTES: usize = 50 * 1024 * 1024;
const MAX_SUITE_UNPACKED_BYTES: usize = 50 * 1024 * 1024;
const SUITE_PACKAGE_EXTENSION: &str = ".vsp";
const MIN_SUITE_ICON_SIZE: u32 = 128;

/// 构建套件中心路由集合。
pub fn suites_router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/list", get(list))
        .route("/online", axum::routing::put(online::settings))
        .route("/online/refresh", post(online::refresh))
        .route("/online/download", post(online::download))
        .route("/channel", axum::routing::put(set_channel))
        .route("/preflight", get(preflight))
        .route("/import", post(import_suite))
        .route("/{suite_id}/install", post(install_suite))
        .route("/{suite_id}", delete(delete_suite))
}

/// 构建不可变套件版本包路由。
pub fn suite_packages_router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/{package_id}", delete(delete_package))
        .route(
            "/{package_id}/assets/{*asset_path}",
            get(read_package_asset),
        )
}

/// 构建套件实例路由集合。
pub fn suite_instances_router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/{instance_id}/upgrades", get(upgrade::tasks))
        .route("/{instance_id}/upgrade", post(upgrade::upgrade))
        .route("/{instance_id}/enable", post(enable_instance))
        .route("/{instance_id}/disable", post(disable_instance))
        .route("/{instance_id}/uninstall", post(uninstall_instance))
        .route("/{instance_id}/assets/{*asset_path}", get(read_suite_asset))
        .route("/{instance_id}/proxy/{entry_id}/", any(proxy_suite_entry))
        .route(
            "/{instance_id}/proxy/{entry_id}/{*path}",
            any(proxy_suite_entry),
        )
        .route("/{instance_id}/proxy/{entry_id}", any(proxy_suite_entry))
}

/// 构建套件安装任务路由集合。
pub fn suite_install_tasks_router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/list", get(list_install_task_progress))
        .route("/{task_id}/progress", get(install_progress))
        .route("/{task_id}/cancel", post(cancel_install))
}

/// 安装套件的请求参数。
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallSuiteRequest {
    pub auto_enable: bool,
    #[serde(default)]
    pub adopt_retained_data: bool,
    pub node_id: String,
    pub package_id: String,
}

/// 查询套件列表的请求参数。
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SuiteListQuery {
    #[serde(default)]
    pub library: bool,
    pub node_id: Option<String>,
}

/// 安装任务列表查询参数。
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SuiteInstallTaskListQuery {
    pub node_id: Option<String>,
    #[serde(default)]
    pub active_only: bool,
}

/// 套件安装任务路径参数。
#[derive(Debug, Deserialize)]
pub struct SuiteInstallTaskPath {
    task_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UninstallSuiteRequest {
    #[serde(default)]
    pub remove_data: bool,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AgentSuiteInstallRequest {
    #[serde(default)]
    adopt_retained_data: bool,
    #[serde(default)]
    resources: Option<veydeck_contracts::suite_resources::SuiteResources>,
    instance_id: String,
    suite_id: String,
    version: String,
    compose_project_name: String,
    compose_file: String,
    runtime_images: Vec<String>,
    #[serde(default)]
    agent_access: Option<crate::models::suites::SuiteAgentAccessManifest>,
    files: Vec<SuitePackageFile>,
    app_entries: Vec<SuiteAppEntryManifest>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AgentSuiteActionRequest {
    suite_id: String,
    suite_instance_id: String,
    compose_project_name: String,
    #[serde(default)]
    remove_data: bool,
}

#[derive(Debug, Deserialize)]
pub struct SuiteCatalogPath {
    suite_id: String,
}

#[derive(Debug, Deserialize)]
pub struct SuiteProxyPath {
    instance_id: String,
    entry_id: String,
}

#[derive(Debug, Deserialize)]
pub struct SuiteAssetPath {
    instance_id: String,
    asset_path: String,
}

#[derive(Debug, Deserialize)]
pub struct SuitePackageAssetPath {
    package_id: String,
    asset_path: String,
}

#[derive(Clone, Debug)]
struct SuiteAuditContext {
    user_id: i64,
    username: String,
    client_ip: IpAddr,
    trace_id: String,
}

impl SuiteAuditContext {
    /// 从请求提取套件审计日志需要的用户、IP 与 trace 上下文。
    fn from_request(admin: &AuthenticatedAdmin, headers: &HeaderMap, conn: SocketAddr) -> Self {
        Self {
            user_id: admin.id,
            username: admin.username.clone(),
            client_ip: extract_client_ip(headers, conn),
            trace_id: logging::resolve_trace_id(headers),
        }
    }

    fn agent_operation_context(&self) -> AgentOperationContext {
        AgentOperationContext {
            actor_user_id: self.user_id,
            actor_name: self.username.clone(),
            client_ip: self.client_ip.to_string(),
            trace_id: self.trace_id.clone(),
        }
    }
}

struct SuitePlatformLog<'a> {
    event: &'a str,
    method: &'a str,
    request_path: &'a str,
    target_type: &'a str,
    target_id: &'a str,
    metadata: serde_json::Value,
    error: Option<&'a str>,
}

/// 根据代理头优先解析客户端 IP。
fn extract_client_ip(headers: &HeaderMap, conn: SocketAddr) -> IpAddr {
    if let Some(forwarded) = headers
        .get("x-forwarded-for")
        .and_then(|value| value.to_str().ok())
        && let Some(first) = forwarded.split(',').next()
        && let Ok(ip) = first.trim().parse::<IpAddr>()
    {
        return ip;
    }
    conn.ip()
}

/// 创建套件平台日志的基础记录。
fn suite_platform_log(ctx: &SuiteAuditContext, event: &str) -> OperationEventBuilder {
    OperationEventBuilder::new(&ctx.username, event, ctx.client_ip)
        .user_id(ctx.user_id)
        .module(LogModule::Docker)
        .source("veydeck_api")
        .trace_id(&ctx.trace_id)
}

/// 写入套件平台事件日志。
fn finish_suite_platform_log(
    state: &Arc<AppState>,
    ctx: &SuiteAuditContext,
    log: SuitePlatformLog<'_>,
) {
    let mut metadata = log.metadata;
    if let Some(error) = log.error {
        if let Some(object) = metadata.as_object_mut() {
            object.insert("error".to_string(), serde_json::json!(error));
        } else {
            metadata = serde_json::json!({ "value": metadata, "error": error });
        }
    }

    let mut entry = suite_platform_log(ctx, log.event)
        .target_type(log.target_type)
        .target_id(log.target_id)
        .request(log.method, log.request_path)
        .metadata(metadata);

    if log.error.is_none() {
        entry = entry.set_success();
    }
    entry.finish(&state.metadata_db);
}

/// 构建套件清单相关日志元数据。
fn suite_manifest_log_metadata(manifest: &SuiteManifest) -> serde_json::Value {
    serde_json::json!({
        "suite_id": manifest.metadata.suite_id,
        "suite_name": manifest.metadata.name,
        "version": manifest.metadata.version,
        "slug": manifest.metadata.slug,
    })
}

/// 构建套件实例相关日志元数据。
fn suite_instance_log_metadata(instance: &SuiteInstanceSummary) -> serde_json::Value {
    serde_json::json!({
        "suite_id": instance.suite_id,
        "version": instance.version,
        "instance_id": instance.instance_id,
        "node_id": instance.node_id,
        "compose_project_name": instance.compose_project_name,
    })
}

/// 返回套件目录和实例列表。
pub async fn list(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<SuiteListQuery>,
) -> ApiResult<Response> {
    // 套件清单本地化只依赖请求语言，不把语言状态写入数据库。
    let locale = resolve_request_locale(&headers);
    let node_id = query.node_id.as_deref().unwrap_or("local");
    let data = list_catalog(
        &state.metadata_db,
        locale.as_deref(),
        Some(node_id),
        query.library,
    )
    .await?;
    Ok(ApiResponse::success_with_raw("Suites loaded", data).into_response())
}

/// 全局通道开关，由管理员显式确认后保存。
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChannelSettings {
    test_channel: bool,
}

/// 仅影响新安装，已有实例继续绑定原始制品。
async fn set_channel(
    State(state): State<Arc<AppState>>,
    admin: AuthenticatedAdmin,
    ConnectInfo(conn): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(settings): Json<ChannelSettings>,
) -> ApiResult<Response> {
    sqlx::query("INSERT INTO system_config (id,suite_test_channel) VALUES (1,?) ON CONFLICT(id) DO UPDATE SET suite_test_channel=excluded.suite_test_channel")
        .bind(settings.test_channel).execute(&state.metadata_db).await?;
    let ctx = SuiteAuditContext::from_request(&admin, &headers, conn);
    finish_suite_platform_log(
        &state,
        &ctx,
        SuitePlatformLog {
            event: "suite_channel_changed",
            method: "PUT",
            request_path: "/api/v1/suites/channel",
            target_type: "suite_catalog",
            target_id: "channel",
            metadata: serde_json::json!({"test_channel":settings.test_channel}),
            error: None,
        },
    );
    Ok(ApiResponse::ok("Suite channel updated").into_response())
}

/// 预检不创建任务，提交时仍需重新确认节点与容器运行时。
async fn preflight(
    State(state): State<Arc<AppState>>,
    _admin: AuthenticatedAdmin,
    Query(query): Query<SuiteListQuery>,
) -> ApiResult<Response> {
    ensure_suite_node_ready(&state, query.node_id.as_deref().unwrap_or("local")).await?;
    Ok(ApiResponse::ok("Node ready").into_response())
}

/// 本地上传与在线下载共用不可变版本的去重和冲突处理。
async fn store_package(
    pool: &DbPool,
    manifest: &SuiteManifest,
    package: &SuitePackageSnapshot,
    checksum: &str,
) -> ApiResult<(String, bool)> {
    Ok(
        match import_package(pool, manifest, package, checksum).await {
            Ok(id) => (id, false),
            Err(err) if err.code == ErrorCode::SuiteVersionAlreadyExists => {
                let existing = sqlx::query_scalar::<_,String>("SELECT package_id FROM suite_packages WHERE suite_id=? AND version=? AND checksum=?")
                    .bind(&manifest.metadata.suite_id).bind(&manifest.metadata.version).bind(checksum)
                    .fetch_optional(pool).await?;
                (existing.ok_or(err)?, true)
            }
            Err(err) => return Err(err),
        },
    )
}

/// 上传并导入套件包。
pub async fn import_suite(
    State(state): State<Arc<AppState>>,
    admin: AuthenticatedAdmin,
    ConnectInfo(conn): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> ApiResult<Response> {
    let ctx = SuiteAuditContext::from_request(&admin, &headers, conn);
    let result = async {
        let bytes = read_suite_upload(&mut multipart).await?;
        let checksum = hex::encode(digest::digest(&digest::SHA256, &bytes).as_ref());
        let (manifest, package) = parse_suite_package(&bytes)?;
        let (package_id, skipped) =
            store_package(&state.metadata_db, &manifest, &package, &checksum).await?;
        Ok::<_, ApiError>((manifest, checksum, package_id, skipped))
    }
    .await;

    match &result {
        Ok((manifest, checksum, _, skipped)) => finish_suite_platform_log(
            &state,
            &ctx,
            SuitePlatformLog {
                event: "suite_import",
                method: "POST",
                request_path: "/api/v1/suites/import",
                target_type: "suite_catalog",
                target_id: &manifest.metadata.suite_id,
                metadata: {
                    let mut metadata = suite_manifest_log_metadata(manifest);
                    if let Some(object) = metadata.as_object_mut() {
                        object.insert("checksum".to_string(), serde_json::json!(checksum));
                        object.insert("skipped".to_string(), serde_json::json!(skipped));
                    }
                    metadata
                },
                error: None,
            },
        ),
        Err(err) => finish_suite_platform_log(
            &state,
            &ctx,
            SuitePlatformLog {
                event: "suite_import",
                method: "POST",
                request_path: "/api/v1/suites/import",
                target_type: "suite_catalog",
                target_id: "",
                metadata: serde_json::json!({}),
                error: Some(&err.to_string()),
            },
        ),
    }

    let (manifest, checksum, package_id, skipped) = result?;
    Ok(ApiResponse::success_with_raw("Suite imported", serde_json::json!({ "skipped": skipped, "packageId": package_id, "suiteId": manifest.metadata.suite_id, "version": manifest.metadata.version, "checksum": checksum })).into_response())
}

/// 删除整个套件及其全部空闲版本包。
pub async fn delete_suite(
    State(state): State<Arc<AppState>>,
    admin: AuthenticatedAdmin,
    ConnectInfo(conn): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(path): Path<SuiteCatalogPath>,
) -> ApiResult<Response> {
    delete_suite_packages(&state, &admin, &headers, conn, &path.suite_id, None).await
}

/// 删除指定的空闲版本包。
pub async fn delete_package(
    State(state): State<Arc<AppState>>,
    admin: AuthenticatedAdmin,
    ConnectInfo(conn): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(package_id): Path<String>,
) -> ApiResult<Response> {
    let (manifest, _) = fetch_package_payload(&state.metadata_db, &package_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    delete_suite_packages(
        &state,
        &admin,
        &headers,
        conn,
        &manifest.metadata.suite_id,
        Some(&package_id),
    )
    .await
}

/// 记录中心库删除审计，并把版本占用信息返回客户端。
async fn delete_suite_packages(
    state: &Arc<AppState>,
    admin: &AuthenticatedAdmin,
    headers: &HeaderMap,
    conn: SocketAddr,
    suite_id: &str,
    package_id: Option<&str>,
) -> ApiResult<Response> {
    let ctx = SuiteAuditContext::from_request(admin, headers, conn);
    let result = delete_packages(&state.metadata_db, suite_id, package_id).await;
    let blocked = result.as_ref().is_ok_and(|occupants| !occupants.is_empty());
    let error = result
        .as_ref()
        .err()
        .map(ToString::to_string)
        .or_else(|| blocked.then(|| "suite package is in use".to_string()));
    finish_suite_platform_log(
        state,
        &ctx,
        SuitePlatformLog {
            event: "suite_delete",
            method: "DELETE",
            request_path: if package_id.is_some() {
                "/api/v1/suite-packages/{package_id}"
            } else {
                "/api/v1/suites/{suite_id}"
            },
            target_type: "suite_catalog",
            target_id: suite_id,
            metadata: serde_json::json!({ "suite_id": suite_id, "package_id": package_id }),
            error: error.as_deref(),
        },
    );
    let occupants = result?;
    if !occupants.is_empty() {
        let mut response = ApiResponse::error_with_code(
            "suite package is in use",
            ErrorCode::SuiteResourceInUse,
            409,
        );
        response.data = Some(occupants);
        return Ok(response.into_response());
    }
    Ok(ApiResponse::ok("Suite deleted").into_response())
}

/// 创建绑定不可变版本包及启用意图的后台任务。
pub async fn install_suite(
    State(state): State<Arc<AppState>>,
    admin: AuthenticatedAdmin,
    ConnectInfo(conn): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(suite_id): Path<String>,
    Json(payload): Json<InstallSuiteRequest>,
) -> ApiResult<Response> {
    let ctx = SuiteAuditContext::from_request(&admin, &headers, conn);
    let node_id = payload.node_id;
    let package_id = payload.package_id;
    let (manifest, package) = match fetch_package_payload(&state.metadata_db, &package_id).await? {
        Some(payload) => payload,
        None => {
            let err = ApiError::BadRequest(format!("suite not found: {suite_id}"));
            finish_suite_platform_log(
                &state,
                &ctx,
                SuitePlatformLog {
                    event: "suite_install_start",
                    method: "POST",
                    request_path: "/api/v1/suites/{suite_id}/install",
                    target_type: "suite_catalog",
                    target_id: &suite_id,
                    metadata: serde_json::json!({
                        "suite_id": suite_id,
                        "node_id": node_id,
                    }),
                    error: Some(&err.to_string()),
                },
            );
            return Err(err);
        }
    };
    validate_manifest(&manifest, &package.files)?;
    if manifest.metadata.suite_id != suite_id {
        return Err(ApiError::validation("package does not belong to suite"));
    }
    if fetch_instance_by_suite_and_node(&state.metadata_db, &manifest.metadata.suite_id, &node_id)
        .await?
        .is_some()
    {
        let err = ApiError::conflict(
            ErrorCode::SuiteAlreadyInstalled,
            format!(
                "suite is already installed on node {node_id}: {}",
                manifest.metadata.suite_id,
            ),
        );
        let mut metadata = suite_manifest_log_metadata(&manifest);
        if let Some(object) = metadata.as_object_mut() {
            object.insert("node_id".to_string(), serde_json::json!(node_id));
        }
        finish_suite_platform_log(
            &state,
            &ctx,
            SuitePlatformLog {
                event: "suite_install_start",
                method: "POST",
                request_path: "/api/v1/suites/{suite_id}/install",
                target_type: "suite_catalog",
                target_id: &manifest.metadata.suite_id,
                metadata,
                error: Some(&err.to_string()),
            },
        );
        return Err(err);
    }
    if let Err(err) = ensure_suite_node_ready(&state, &node_id).await {
        let mut metadata = suite_manifest_log_metadata(&manifest);
        if let Some(object) = metadata.as_object_mut() {
            object.insert("node_id".to_string(), serde_json::json!(node_id));
        }
        finish_suite_platform_log(
            &state,
            &ctx,
            SuitePlatformLog {
                event: "suite_install_start",
                method: "POST",
                request_path: "/api/v1/suites/{suite_id}/install",
                target_type: "suite_catalog",
                target_id: &manifest.metadata.suite_id,
                metadata,
                error: Some(&err.to_string()),
            },
        );
        return Err(err);
    }
    let instance_id = new_uuid_v7();
    let task_id = new_uuid_v7();
    let compose_project_name = build_compose_project_name(&manifest.metadata.slug);

    let instance = SuiteInstanceSummary {
        package_id: package_id.clone(),
        instance_id: instance_id.clone(),
        suite_id: manifest.metadata.suite_id.clone(),
        version: manifest.metadata.version.clone(),
        platform_contract_version: i64::from(manifest.compatibility.platform_contract_version),
        node_id: node_id.clone(),
        compose_project_name: compose_project_name.clone(),
        status: "installing".to_string(),
        last_error: None,
        created_at: String::new(),
        updated_at: String::new(),
    };

    let request = AgentSuiteInstallRequest {
        instance_id: instance_id.clone(),
        suite_id: manifest.metadata.suite_id.clone(),
        version: manifest.metadata.version.clone(),
        compose_project_name,
        compose_file: manifest.runtime.compose_file.clone(),
        runtime_images: normalize_runtime_images(&manifest.runtime.images),
        agent_access: manifest.runtime.agent.clone(),
        resources: manifest.runtime.resources.clone(),
        adopt_retained_data: payload.adopt_retained_data,
        files: package.files,
        app_entries: manifest.app_entries,
    };

    let checksum: String =
        sqlx::query_scalar("SELECT checksum FROM suite_packages WHERE package_id = ?")
            .bind(&package_id)
            .fetch_optional(&state.metadata_db)
            .await?
            .ok_or(ApiError::NotFound)?;
    let install_task = SuiteInstallTaskRecord {
        auto_enable: payload.auto_enable,
        package_id: package_id.clone(),
        version: manifest.metadata.version.clone(),
        checksum,
        task_id: task_id.clone(),
        instance_id: instance_id.clone(),
        suite_id: manifest.metadata.suite_id.clone(),
        node_id: node_id.clone(),
        progress_percent: 1_i64,
        status: "queued".to_string(),
        current_step: "queued".to_string(),
        current_image: None,
        is_finished: false,
        error: None,
        error_code: None,
        cancel_requested: false,
        recovery_started_at: None,
        created_at: String::new(),
        updated_at: String::new(),
        finished_at: None,
    };
    let running = RunningInstall::register(&task_id);
    reserve_installation(&state.metadata_db, &instance, &install_task).await?;
    let install_task = fetch_install_task(&state.metadata_db, &task_id)
        .await?
        .ok_or(ApiError::NotFound)?;

    let state_for_task = Arc::clone(&state);
    let background_task = install_task.clone();
    let ctx_for_task = ctx.clone();
    let locale = resolve_request_locale(&headers);
    tokio::spawn(async move {
        let _running = running;
        run_suite_install_task(
            state_for_task,
            background_task,
            request,
            ctx_for_task,
            locale,
        )
        .await;
    });

    finish_suite_platform_log(
        &state,
        &ctx,
        SuitePlatformLog {
            event: "suite_install_start",
            method: "POST",
            request_path: "/api/v1/suites/{suite_id}/install",
            target_type: "suite_instance",
            target_id: &instance_id,
            metadata: serde_json::json!({
                "suite_id": manifest.metadata.suite_id,
                "suite_name": manifest.metadata.name,
                "version": manifest.metadata.version,
                "instance_id": instance_id,
                "node_id": node_id,
                "compose_project_name": instance.compose_project_name,
                "task_id": task_id,
            }),
            error: None,
        },
    );
    Ok(ApiResponse::success_with_raw("Suite install task started", install_task).into_response())
}

/// 查询节点上的套件安装任务，供应用恢复后台进度。
pub async fn list_install_task_progress(
    State(state): State<Arc<AppState>>,
    Query(query): Query<SuiteInstallTaskListQuery>,
) -> ApiResult<Response> {
    let tasks = list_install_tasks(
        &state.metadata_db,
        query.node_id.as_deref(),
        query.active_only,
    )
    .await?;
    Ok(ApiResponse::success_with_raw("Suite install tasks loaded", tasks).into_response())
}

/// 存活的后台任务拥有终态写入权，避免 Agent 的阶段完成覆盖后续启用结果。
struct RunningInstall(String);
static RUNNING_INSTALLS: std::sync::LazyLock<std::sync::Mutex<BTreeSet<String>>> =
    std::sync::LazyLock::new(Default::default);
impl RunningInstall {
    /// 重连时同一实例只能有一个切换请求，避免失败恢复后被重复投递。
    fn reserve_upgrade(id: &str) -> ApiResult<Self> {
        let key = format!("upgrade:{id}");
        if !RUNNING_INSTALLS.lock().unwrap().insert(key.clone()) {
            return Err(ApiError::validation("suite upgrade already running"));
        }
        Ok(Self(key))
    }

    /// 运行标记只在当前 Master 进程内有效，重启后由恢复流程接管。
    fn register(id: &str) -> Self {
        RUNNING_INSTALLS.lock().unwrap().insert(id.to_owned());
        Self(id.to_owned())
    }
}
impl Drop for RunningInstall {
    fn drop(&mut self) {
        RUNNING_INSTALLS.lock().unwrap().remove(&self.0);
    }
}

/// 查询套件安装任务的实时进度。
pub async fn install_progress(
    State(state): State<Arc<AppState>>,
    Path(path): Path<SuiteInstallTaskPath>,
) -> ApiResult<Response> {
    let mut progress = fetch_install_task(&state.metadata_db, &path.task_id)
        .await?
        .ok_or(ApiError::NotFound)?;

    if !progress.is_finished {
        let running = RUNNING_INSTALLS.lock().unwrap().contains(&progress.task_id);
        if running && progress.current_step == "enabling" {
            return Ok(
                ApiResponse::success_with_raw("Suite install progress fetched", progress)
                    .into_response(),
            );
        }
        let mut recovered = false;
        if let Ok(client) =
            NodeRuntimeClient::from_node_route(&state.metadata_db, Some(&progress.node_id)).await
        {
            let path = format!(
                "/api/v1/agent/docker/suites/install-progress?instanceId={}",
                progress.instance_id
            );
            if let Ok(agent_response) = client.get_json::<serde_json::Value>(&path).await
                && let Some(agent_progress) =
                    parse_agent_install_progress(&agent_response, &progress)
            {
                if running {
                    if !agent_progress.is_finished
                        && agent_progress.progress_percent > progress.progress_percent
                    {
                        progress = agent_progress;
                    }
                    return Ok(ApiResponse::success_with_raw(
                        "Suite install progress fetched",
                        progress,
                    )
                    .into_response());
                }
                // 查询恢复只核对已有结果，避免 GET 重放启用操作或把已启用实例降回已安装。
                let mut agent_progress = agent_progress;
                if agent_progress.is_finished
                    && agent_progress.status == "success"
                    && progress.auto_enable
                {
                    let installed =
                        fetch_instance(&state.metadata_db, &progress.instance_id).await?;
                    if !installed.is_some_and(|instance| instance.status == "enabled") {
                        agent_progress.status = "failed".into();
                        agent_progress.current_step = "enable_failed".into();
                        agent_progress.error=Some("Activation interrupted. Verify the installed instance and retry activation.".into());
                    }
                }
                progress = agent_progress;
                persist_install_progress(&state.metadata_db, &progress).await?;
                reconcile_recovered_install(&state.metadata_db, &progress).await?;
                recovered = true;
            }
        }

        if !recovered && !running {
            progress = mark_install_task_recovery_pending(&state.metadata_db, &progress.task_id)
                .await?
                .ok_or(ApiError::NotFound)?;
        }

        if !running
            && !recovered
            && progress
                .recovery_started_at
                .as_deref()
                .is_some_and(is_install_recovery_expired)
        {
            const RECOVERY_ERROR: &str = "Master 重启后两分钟内未能从 Agent 恢复安装任务";
            update_instance_status(
                &state.metadata_db,
                &progress.instance_id,
                "error",
                Some(RECOVERY_ERROR),
            )
            .await?;
            update_install_task(
                &state.metadata_db,
                &progress.task_id,
                u32::try_from(progress.progress_percent).unwrap_or(0),
                "failed",
                "recovery_failed",
                progress.current_image.clone(),
                true,
                Some(RECOVERY_ERROR.to_string()),
            )
            .await?;
            progress = fetch_install_task(&state.metadata_db, &path.task_id)
                .await?
                .ok_or(ApiError::NotFound)?;
        }
    }

    Ok(ApiResponse::success_with_raw("Suite install progress fetched", progress).into_response())
}

/// 取消正在执行的套件安装任务，并尽力清理未完成的实例记录。
pub async fn cancel_install(
    State(state): State<Arc<AppState>>,
    admin: AuthenticatedAdmin,
    ConnectInfo(conn): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(path): Path<SuiteInstallTaskPath>,
) -> ApiResult<Response> {
    let ctx = SuiteAuditContext::from_request(&admin, &headers, conn);
    let progress = mark_install_task_canceling(&state.metadata_db, &path.task_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    if progress.current_step == "enabling" {
        return Err(ApiError::validation("installation already completed"));
    }
    if progress.is_finished {
        finish_suite_platform_log(
            &state,
            &ctx,
            SuitePlatformLog {
                event: "suite_install_canceled",
                method: "POST",
                request_path: "/api/v1/suite-install-tasks/{task_id}/cancel",
                target_type: "suite_instance",
                target_id: &progress.instance_id,
                metadata: serde_json::json!({
                    "task_id": path.task_id,
                    "instance_id": progress.instance_id,
                    "node_id": progress.node_id,
                    "status": progress.status,
                    "already_finished": true,
                }),
                error: None,
            },
        );
        return Ok(
            ApiResponse::success_with_raw("Suite install already finished", progress)
                .into_response(),
        );
    }

    if let Ok(client) =
        NodeRuntimeClient::from_node_route(&state.metadata_db, Some(&progress.node_id)).await
    {
        let cancel_path = format!(
            "/api/v1/agent/docker/suites/install-progress/{}/cancel",
            progress.instance_id
        );
        if let Err(err) = client
            .post_json::<serde_json::Value, _>(&cancel_path, &serde_json::json!({}))
            .await
        {
            tracing::warn!(
                task_id = %path.task_id,
                instance_id = %progress.instance_id,
                error = %err,
                "Failed to forward suite install cancellation to agent"
            );
        }
    }

    let _ = delete_instance(&state.metadata_db, &progress.instance_id).await;
    update_install_progress(
        &state.metadata_db,
        &path.task_id,
        u32::try_from(progress.progress_percent).unwrap_or(100),
        "canceled",
        "canceled",
        progress.current_image,
        true,
        None,
    )
    .await;
    let canceled = fetch_install_task(&state.metadata_db, &path.task_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    finish_suite_platform_log(
        &state,
        &ctx,
        SuitePlatformLog {
            event: "suite_install_canceled",
            method: "POST",
            request_path: "/api/v1/suite-install-tasks/{task_id}/cancel",
            target_type: "suite_instance",
            target_id: &canceled.instance_id,
            metadata: serde_json::json!({
                "task_id": path.task_id,
                "instance_id": canceled.instance_id,
                "node_id": canceled.node_id,
                "status": canceled.status,
            }),
            error: None,
        },
    );
    Ok(ApiResponse::success_with_raw("Suite install canceled", canceled).into_response())
}

/// 在后台执行套件安装，并把最终状态写入进度会话。
async fn run_suite_install_task(
    state: Arc<AppState>,
    task: SuiteInstallTaskRecord,
    request: AgentSuiteInstallRequest,
    audit_ctx: SuiteAuditContext,
    locale: Option<String>,
) {
    let SuiteInstallTaskRecord {
        task_id,
        node_id,
        instance_id,
        auto_enable,
        ..
    } = task;
    if is_install_cancel_requested(&state.metadata_db, &task_id).await {
        let _ = delete_instance(&state.metadata_db, &instance_id).await;
        update_install_progress(
            &state.metadata_db,
            &task_id,
            100,
            "canceled",
            "canceled",
            None,
            true,
            None,
        )
        .await;
        finish_suite_install_task_log(
            &state,
            &audit_ctx,
            SuiteInstallTaskLog {
                error_code: None,
                event: "suite_install_canceled",
                task_id: &task_id,
                node_id: &node_id,
                instance_id: &instance_id,
                request: &request,
                error: None,
            },
        );
        return;
    }
    update_install_progress(
        &state.metadata_db,
        &task_id,
        5,
        "running",
        "prepare",
        None,
        false,
        None,
    )
    .await;

    if let Err(err) = prewarm_suite_images(Arc::clone(&state), &task_id, &node_id, &request).await {
        let detail = err.to_string();
        let canceled = is_install_cancel_requested(&state.metadata_db, &task_id).await;
        let _ = delete_instance(&state.metadata_db, &instance_id).await;
        update_install_progress(
            &state.metadata_db,
            &task_id,
            if canceled { 100 } else { 40 },
            if canceled { "canceled" } else { "failed" },
            if canceled { "canceled" } else { "failed" },
            None,
            true,
            (!canceled).then_some(detail.clone()),
        )
        .await;
        finish_suite_install_task_log(
            &state,
            &audit_ctx,
            SuiteInstallTaskLog {
                error_code: None,
                event: if canceled {
                    "suite_install_canceled"
                } else {
                    "suite_install_failed"
                },
                task_id: &task_id,
                node_id: &node_id,
                instance_id: &instance_id,
                request: &request,
                error: (!canceled).then_some(detail.as_str()),
            },
        );
        return;
    }
    update_install_progress(
        &state.metadata_db,
        &task_id,
        40,
        "running",
        "start_services",
        None,
        false,
        None,
    )
    .await;

    let client = match NodeRuntimeClient::from_node_route(&state.metadata_db, Some(&node_id)).await
    {
        Ok(client) => client,
        Err(err) => {
            let detail = err.to_string();
            let _ = delete_instance(&state.metadata_db, &instance_id).await;
            update_install_progress(
                &state.metadata_db,
                &task_id,
                100,
                "failed",
                "failed",
                None,
                true,
                Some(detail.clone()),
            )
            .await;
            finish_suite_install_task_log(
                &state,
                &audit_ctx,
                SuiteInstallTaskLog {
                    error_code: None,
                    event: "suite_install_failed",
                    task_id: &task_id,
                    node_id: &node_id,
                    instance_id: &instance_id,
                    request: &request,
                    error: Some(&detail),
                },
            );
            return;
        }
    };

    let agent_response = match client
        .post_json_with_operation_context::<serde_json::Value, _>(
            "/api/v1/agent/docker/suites/install-https",
            &request,
            &audit_ctx.agent_operation_context(),
        )
        .await
    {
        Ok(value) => value,
        Err(err) => {
            let detail = err.to_string();
            compensate_failed_install(&client, &request, &instance_id, &audit_ctx).await;
            let _ = delete_instance(&state.metadata_db, &instance_id).await;
            if is_install_cancel_requested(&state.metadata_db, &task_id).await
                || is_install_canceled_error(&detail)
            {
                update_install_progress(
                    &state.metadata_db,
                    &task_id,
                    100,
                    "canceled",
                    "canceled",
                    None,
                    true,
                    None,
                )
                .await;
                finish_suite_install_task_log(
                    &state,
                    &audit_ctx,
                    SuiteInstallTaskLog {
                        error_code: None,
                        event: "suite_install_canceled",
                        task_id: &task_id,
                        node_id: &node_id,
                        instance_id: &instance_id,
                        request: &request,
                        error: None,
                    },
                );
            } else {
                let runtime_error = err.downcast_ref::<RuntimeApiError>();
                let error_code = runtime_error.and_then(|error| error.error_code);
                let summary =
                    runtime_error
                        .filter(|error| {
                            matches!(error.error_code,
                        Some(veydeck_contracts::api::ErrorCode::SuiteRetainedDataRequiresAdoption
                            | veydeck_contracts::api::ErrorCode::SuiteResourceInUse))
                        })
                        .map(|error| error.message.as_str())
                        .unwrap_or(&detail);
                if let Err(error) = fail_install_task(
                    &state.metadata_db,
                    &task_id,
                    summary,
                    error_code.map(|code| code.as_str()),
                )
                .await
                {
                    tracing::error!(task_id, %error, "Failed to persist suite installation failure");
                }
                let progress = fetch_install_task(&state.metadata_db, &task_id)
                    .await
                    .ok()
                    .flatten();
                finish_suite_install_task_log(
                    &state,
                    &audit_ctx,
                    SuiteInstallTaskLog {
                        error_code: progress
                            .as_ref()
                            .and_then(|item| item.error_code.as_deref()),
                        event: "suite_install_failed",
                        task_id: &task_id,
                        node_id: &node_id,
                        instance_id: &instance_id,
                        request: &request,
                        error: progress.as_ref().and_then(|item| item.error.as_deref()),
                    },
                );
            }
            return;
        }
    };
    if is_install_cancel_requested(&state.metadata_db, &task_id).await {
        let _ = delete_instance(&state.metadata_db, &instance_id).await;
        update_install_progress(
            &state.metadata_db,
            &task_id,
            100,
            "canceled",
            "canceled",
            None,
            true,
            None,
        )
        .await;
        finish_suite_install_task_log(
            &state,
            &audit_ctx,
            SuiteInstallTaskLog {
                error_code: None,
                event: "suite_install_canceled",
                task_id: &task_id,
                node_id: &node_id,
                instance_id: &instance_id,
                request: &request,
                error: None,
            },
        );
        return;
    }
    if let Err(err) = ensure_agent_install_success(&agent_response, &request) {
        if is_install_canceled_error(&err) {
            let _ = delete_instance(&state.metadata_db, &instance_id).await;
        } else {
            // 安装结果身份异常时保留实例，供管理员检查和清理实际部署。
            let _ =
                update_instance_status(&state.metadata_db, &instance_id, "error", Some(&err)).await;
        }
        if is_install_canceled_error(&err) {
            update_install_progress(
                &state.metadata_db,
                &task_id,
                100,
                "canceled",
                "canceled",
                None,
                true,
                None,
            )
            .await;
            finish_suite_install_task_log(
                &state,
                &audit_ctx,
                SuiteInstallTaskLog {
                    error_code: None,
                    event: "suite_install_canceled",
                    task_id: &task_id,
                    node_id: &node_id,
                    instance_id: &instance_id,
                    request: &request,
                    error: None,
                },
            );
        } else {
            update_install_progress(
                &state.metadata_db,
                &task_id,
                100,
                "failed",
                "failed",
                None,
                true,
                Some(err.clone()),
            )
            .await;
            finish_suite_install_task_log(
                &state,
                &audit_ctx,
                SuiteInstallTaskLog {
                    error_code: None,
                    event: "suite_install_failed",
                    task_id: &task_id,
                    node_id: &node_id,
                    instance_id: &instance_id,
                    request: &request,
                    error: Some(&err),
                },
            );
        }
        return;
    }

    if let Err(err) =
        update_instance_status(&state.metadata_db, &instance_id, "installed", None).await
    {
        let detail = err.to_string();
        update_install_progress(
            &state.metadata_db,
            &task_id,
            100,
            "failed",
            "failed",
            None,
            true,
            Some(detail.clone()),
        )
        .await;
        finish_suite_install_task_log(
            &state,
            &audit_ctx,
            SuiteInstallTaskLog {
                error_code: None,
                event: "suite_install_failed",
                task_id: &task_id,
                node_id: &node_id,
                instance_id: &instance_id,
                request: &request,
                error: Some(&detail),
            },
        );
        return;
    }

    // 安装已持久化，启用失败时保留实例，允许管理员独立重试。
    if auto_enable {
        update_install_progress(
            &state.metadata_db,
            &task_id,
            99,
            "running",
            "enabling",
            None,
            false,
            None,
        )
        .await;
        if let Err(err) = enable_installed(&state, &audit_ctx, instance_id.clone(), locale).await {
            let detail = err.to_string();
            let _ =
                update_instance_status(&state.metadata_db, &instance_id, "error", Some(&detail))
                    .await;
            update_install_progress(
                &state.metadata_db,
                &task_id,
                100,
                "failed",
                "enable_failed",
                None,
                true,
                Some(detail),
            )
            .await;
            return;
        }
    }

    update_install_progress(
        &state.metadata_db,
        &task_id,
        100,
        "success",
        "completed",
        None,
        true,
        None,
    )
    .await;
    finish_suite_install_task_log(
        &state,
        &audit_ctx,
        SuiteInstallTaskLog {
            error_code: None,
            event: "suite_install_completed",
            task_id: &task_id,
            node_id: &node_id,
            instance_id: &instance_id,
            request: &request,
            error: None,
        },
    );
}

/// 提取套件声明的静态镜像并通过主控统一镜像任务预热目标节点。
async fn prewarm_suite_images(
    state: Arc<AppState>,
    suite_task_id: &str,
    node_id: &str,
    request: &AgentSuiteInstallRequest,
) -> anyhow::Result<()> {
    let images = extract_suite_images(request)?;
    let count = images.len().max(1);
    for (index, image_ref) in images.iter().enumerate() {
        if is_install_cancel_requested(&state.metadata_db, suite_task_id).await {
            anyhow::bail!("suite install canceled");
        }
        let image_task = state.image_acquisition.start(
            Arc::clone(&state),
            node_id.to_string(),
            image_ref.clone(),
            None,
        );
        loop {
            if is_install_cancel_requested(&state.metadata_db, suite_task_id).await {
                state.image_acquisition.cancel(&image_task.task_id);
                anyhow::bail!("suite install canceled");
            }
            let progress = state
                .image_acquisition
                .get(&image_task.task_id)
                .ok_or_else(|| anyhow::anyhow!("image task disappeared"))?;
            let image_progress = 5
                + (((index * 35) + usize::from(progress.progress_percent) * 35 / 100) / count)
                    as u32;
            let step = match progress.stage {
                crate::services::image_acquisition::ImageStage::Checking => "check_image",
                crate::services::image_acquisition::ImageStage::Exporting
                | crate::services::image_acquisition::ImageStage::Uploading
                | crate::services::image_acquisition::ImageStage::Loading => {
                    "transfer_controller_image"
                }
                crate::services::image_acquisition::ImageStage::Pulling => "pull_registry_image",
            };
            update_install_progress(
                &state.metadata_db,
                suite_task_id,
                image_progress.min(40),
                "running",
                step,
                Some(image_ref.clone()),
                false,
                None,
            )
            .await;
            match progress.status {
                crate::services::image_acquisition::ImageTaskStatus::Success => break,
                crate::services::image_acquisition::ImageTaskStatus::Failed => {
                    anyhow::bail!(progress.status_text)
                }
                crate::services::image_acquisition::ImageTaskStatus::Cancelled => {
                    anyhow::bail!("suite install canceled")
                }
                _ => tokio::time::sleep(std::time::Duration::from_millis(200)).await,
            }
        }
    }
    Ok(())
}

fn extract_suite_images(request: &AgentSuiteInstallRequest) -> anyhow::Result<BTreeSet<String>> {
    let mut images = request
        .runtime_images
        .iter()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty() && !value.contains("${"))
        .collect::<BTreeSet<_>>();
    let compose = request
        .files
        .iter()
        .find(|file| file.path == request.compose_file)
        .ok_or_else(|| anyhow::anyhow!("compose file is missing"))?;
    let bytes = STANDARD.decode(&compose.content_base64)?;
    let document: serde_yaml::Value = serde_yaml::from_slice(&bytes)?;
    if let Some(services) = document
        .get("services")
        .and_then(serde_yaml::Value::as_mapping)
    {
        for service in services.values() {
            if let Some(image) = service.get("image").and_then(serde_yaml::Value::as_str) {
                let image = image.trim();
                if !image.is_empty() && !image.contains("${") {
                    images.insert(image.to_string());
                }
            }
        }
    }
    Ok(images)
}

struct SuiteInstallTaskLog<'a> {
    event: &'a str,
    task_id: &'a str,
    node_id: &'a str,
    instance_id: &'a str,
    request: &'a AgentSuiteInstallRequest,
    error: Option<&'a str>,
    error_code: Option<&'a str>,
}

/// 写入主控侧套件安装后台任务终态日志。
fn finish_suite_install_task_log(
    state: &Arc<AppState>,
    ctx: &SuiteAuditContext,
    log: SuiteInstallTaskLog<'_>,
) {
    finish_suite_platform_log(
        state,
        ctx,
        SuitePlatformLog {
            event: log.event,
            method: "POST",
            request_path: "/api/v1/suites/{suite_id}/install",
            target_type: "suite_instance",
            target_id: log.instance_id,
            metadata: serde_json::json!({
                "errorCode": log.error_code,
                "suite_id": log.request.suite_id,
                "version": log.request.version,
                "instance_id": log.instance_id,
                "node_id": log.node_id,
                "compose_project_name": log.request.compose_project_name,
                "task_id": log.task_id,
            }),
            error: log.error,
        },
    );
}

/// Agent 安装请求发生传输异常时，尽力清理可能已经写入的远端安装内容。
async fn compensate_failed_install(
    client: &NodeRuntimeClient,
    request: &AgentSuiteInstallRequest,
    instance_id: &str,
    context: &SuiteAuditContext,
) {
    let action = AgentSuiteActionRequest {
        suite_id: request.suite_id.clone(),
        suite_instance_id: instance_id.to_string(),
        compose_project_name: request.compose_project_name.clone(),
        remove_data: false,
    };
    let path = format!(
        "/api/v1/agent/docker/suite/{}/uninstall",
        request.compose_project_name
    );
    if let Err(err) = client
        .post_json_with_operation_context::<serde_json::Value, _>(
            &path,
            &action,
            &context.agent_operation_context(),
        )
        .await
    {
        tracing::warn!(
            instance_id,
            error = %err,
            "Failed to compensate interrupted suite installation"
        );
    }
}

/// 判断安装任务是否已经收到取消请求。
async fn is_install_cancel_requested(pool: &DbPool, task_id: &str) -> bool {
    install_task_cancel_requested(pool, task_id)
        .await
        .unwrap_or(false)
}

/// 判断 Agent 返回的安装错误是否由用户取消触发。
fn is_install_canceled_error(message: &str) -> bool {
    message.contains("suite install canceled")
}

/// 更新持久化安装任务进度，并保持百分比单调递增。
#[allow(clippy::too_many_arguments)]
async fn update_install_progress(
    pool: &DbPool,
    task_id: &str,
    progress_percent: u32,
    status: &str,
    current_step: &str,
    current_image: Option<String>,
    is_finished: bool,
    error: Option<String>,
) {
    if let Err(err) = update_install_task(
        pool,
        task_id,
        progress_percent,
        status,
        current_step,
        current_image,
        is_finished,
        error,
    )
    .await
    {
        tracing::error!(task_id, error = %err, "Failed to persist suite install progress");
    }
}

/// 持久化从 Agent 合并得到的完整进度。
async fn persist_install_progress(
    pool: &DbPool,
    progress: &SuiteInstallTaskRecord,
) -> sqlx::Result<()> {
    if progress.status == "failed" && progress.error_code.is_some() {
        return fail_install_task(
            pool,
            &progress.task_id,
            progress
                .error
                .as_deref()
                .unwrap_or("Suite installation failed."),
            progress.error_code.as_deref(),
        )
        .await;
    }
    update_install_task(
        pool,
        &progress.task_id,
        u32::try_from(progress.progress_percent).unwrap_or(100),
        &progress.status,
        &progress.current_step,
        progress.current_image.clone(),
        progress.is_finished,
        progress.error.clone(),
    )
    .await
}

/// 将 Agent 返回的安装进度合并到主控任务进度中。
fn parse_agent_install_progress(
    response: &serde_json::Value,
    base: &SuiteInstallTaskRecord,
) -> Option<SuiteInstallTaskRecord> {
    if response.get("success").and_then(serde_json::Value::as_bool) != Some(true) {
        return None;
    }
    let data = response.get("data")?;
    if data.get("instanceId")?.as_str()? != base.instance_id
        || data.get("suiteId")?.as_str()? != base.suite_id
        || data.get("version")?.as_str()? != base.version
    {
        return None;
    }
    let mut progress = base.clone();
    let agent_percent = data
        .get("progressPercent")
        .and_then(serde_json::Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
        .unwrap_or(0)
        .min(100);
    progress.progress_percent = progress
        .progress_percent
        .max(i64::from(40 + agent_percent * 60 / 100));
    progress.status = data
        .get("status")
        .and_then(serde_json::Value::as_str)
        .unwrap_or(&progress.status)
        .to_string();
    progress.current_step = data
        .get("currentStep")
        .and_then(serde_json::Value::as_str)
        .unwrap_or(&progress.current_step)
        .to_string();
    progress.current_image = data
        .get("currentImage")
        .and_then(serde_json::Value::as_str)
        .map(ToOwned::to_owned);
    progress.is_finished = data
        .get("isFinished")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(progress.is_finished);
    progress.error = data
        .get("error")
        .and_then(serde_json::Value::as_str)
        .map(ToOwned::to_owned);
    progress.error_code = data
        .get("errorCode")
        .and_then(serde_json::Value::as_str)
        .map(ToOwned::to_owned);
    progress.cancel_requested = data
        .get("cancelRequested")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(progress.cancel_requested);
    Some(progress)
}

/// 判断持久化任务是否已经超过 Agent 恢复宽限期。
fn is_install_recovery_expired(updated_at: &str) -> bool {
    chrono::DateTime::parse_from_rfc3339(updated_at)
        .map(|updated_at| {
            chrono::Utc::now()
                .signed_duration_since(updated_at)
                .num_seconds()
                >= 120
        })
        .unwrap_or(false)
}

/// 将 Agent 已结束的安装结果同步回实例状态。
async fn reconcile_recovered_install(
    pool: &DbPool,
    progress: &SuiteInstallTaskRecord,
) -> sqlx::Result<()> {
    if !progress.is_finished {
        return Ok(());
    }
    match progress.status.as_str() {
        "success" if progress.auto_enable => Ok(()),
        "success" => update_instance_status(pool, &progress.instance_id, "installed", None).await,
        "canceled" => delete_instance(pool, &progress.instance_id).await,
        _ => {
            update_instance_status(
                pool,
                &progress.instance_id,
                "error",
                progress.error.as_deref(),
            )
            .await
        }
    }
}

/// 启用套件实例并注册应用入口。
pub async fn enable_instance(
    State(state): State<Arc<AppState>>,
    admin: AuthenticatedAdmin,
    ConnectInfo(conn): ConnectInfo<SocketAddr>,
    Path(instance_id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let ctx = SuiteAuditContext::from_request(&admin, &headers, conn);
    enable_installed(&state, &ctx, instance_id, resolve_request_locale(&headers)).await
}

/// 手动启用和安装后的自动启用使用相同校验、入口注册与审计路径。
async fn enable_installed(
    state: &Arc<AppState>,
    ctx: &SuiteAuditContext,
    instance_id: String,
    locale: Option<String>,
) -> ApiResult<Response> {
    let instance = fetch_instance(&state.metadata_db, &instance_id)
        .await?
        .ok_or_else(|| ApiError::BadRequest(format!("suite instance not found: {instance_id}")))?;
    validate_instance_transition(&instance, "enable")?;
    let client =
        NodeRuntimeClient::from_node_route(&state.metadata_db, Some(&instance.node_id)).await?;
    require_entry_https(&client).await?;
    require_suite_docker(&client, &instance.node_id).await?;
    begin_transition(&state.metadata_db, &instance, "enabling").await?;

    let request = AgentSuiteActionRequest {
        suite_id: instance.suite_id.clone(),
        suite_instance_id: instance.instance_id.clone(),
        compose_project_name: instance.compose_project_name.clone(),
        remove_data: false,
    };
    let result = async {
        let agent_response = match client
            .post_json_with_operation_context::<serde_json::Value, _>(
                &format!(
                    "/api/v1/agent/docker/suite/{}/enable-https",
                    instance.compose_project_name
                ),
                &request,
                &ctx.agent_operation_context(),
            )
            .await
        {
            Ok(value) => value,
            Err(err) => {
                let detail = err.to_string();
                update_instance_status(&state.metadata_db, &instance_id, "error", Some(&detail))
                    .await?;
                return Err(ApiError::Internal(detail));
            }
        };
        if let Err(err) = ensure_agent_success(&agent_response) {
            update_instance_status(&state.metadata_db, &instance_id, "error", Some(&err)).await?;
            return Err(ApiError::Internal(err));
        }

        let (manifest, _) = fetch_package_payload(&state.metadata_db, &instance.package_id)
            .await?
            .ok_or_else(|| {
                ApiError::BadRequest(format!("suite not found: {}", instance.suite_id))
            })?;

        let entries = build_app_entry_records(
            &instance,
            &manifest.metadata.icon,
            &manifest.app_entries,
            &manifest,
            locale.as_deref(),
        );
        replace_instance_app_entries(&state.metadata_db, &instance_id, &entries).await?;
        update_instance_status(&state.metadata_db, &instance_id, "enabled", None).await?;
        Ok::<_, ApiError>(fetch_instance(&state.metadata_db, &instance_id).await?)
    }
    .await;
    let error = result.as_ref().err().map(ToString::to_string);
    finish_suite_platform_log(
        state,
        ctx,
        SuitePlatformLog {
            event: "suite_enable",
            method: "POST",
            request_path: "/api/v1/suite-instances/{instance_id}/enable",
            target_type: "suite_instance",
            target_id: &instance_id,
            metadata: suite_instance_log_metadata(&instance),
            error: error.as_deref(),
        },
    );
    let enabled = result?;
    Ok(ApiResponse::success_with_raw("Suite enabled", enabled).into_response())
}

/// 接受节点执行结果并同步入口；错误不丢失已持久化的启停意图。
pub(crate) async fn apply_runtime_suite_state(
    state: &Arc<AppState>,
    node: &str,
    report: &veydeck_contracts::suite_lifecycle::SuiteStateReport,
) -> ApiResult<()> {
    let instance = fetch_instance(&state.metadata_db, &report.instance_id)
        .await?
        .filter(|instance| {
            instance.node_id == node && instance.compose_project_name == report.compose_project_name
        })
        .ok_or_else(|| ApiError::BadRequest("suite report does not belong to this node".into()))?;
    // 卸载请求负责收尾，后台结果不能重新创建已移除的应用入口。
    if instance.status == "upgrading" {
        return Ok(());
    }
    if instance.status == "uninstalling" {
        return Err(ApiError::BadRequest(
            "suite uninstall is still in progress".into(),
        ));
    }
    let status = if report.error.is_some() {
        "error"
    } else if report.desired_enabled {
        "enabled"
    } else {
        "disabled"
    };
    if report.error.is_none() && instance.status != status {
        let (manifest, _) = fetch_package_payload(&state.metadata_db, &instance.package_id)
            .await?
            .ok_or_else(|| ApiError::BadRequest("suite package is missing".into()))?;
        if report.desired_enabled {
            let entries = build_app_entry_records(
                &instance,
                &manifest.metadata.icon,
                &manifest.app_entries,
                &manifest,
                None,
            );
            replace_instance_app_entries(&state.metadata_db, &instance.instance_id, &entries)
                .await?;
        } else {
            let ids = build_suite_app_ids(&instance.instance_id, &manifest.app_entries);
            hide_suite_desktop_apps(&state.metadata_db, &instance.node_id, &ids).await?;
            delete_instance_app_entries(&state.metadata_db, &instance.instance_id).await?;
        }
    }
    update_instance_status(
        &state.metadata_db,
        &instance.instance_id,
        status,
        report.error.as_deref(),
    )
    .await?;
    sqlx::query("UPDATE suite_instances SET enabled=? WHERE instance_id=?")
        .bind(report.desired_enabled)
        .bind(&instance.instance_id)
        .execute(&state.metadata_db)
        .await?;
    Ok(())
}

/// 停用套件实例并隐藏应用入口。
pub async fn disable_instance(
    State(state): State<Arc<AppState>>,
    admin: AuthenticatedAdmin,
    ConnectInfo(conn): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(instance_id): Path<String>,
) -> ApiResult<Response> {
    let ctx = SuiteAuditContext::from_request(&admin, &headers, conn);
    let instance = fetch_instance(&state.metadata_db, &instance_id)
        .await?
        .ok_or_else(|| ApiError::BadRequest(format!("suite instance not found: {instance_id}")))?;
    validate_instance_transition(&instance, "disable")?;
    let client =
        NodeRuntimeClient::from_node_route(&state.metadata_db, Some(&instance.node_id)).await?;
    require_suite_docker(&client, &instance.node_id).await?;
    begin_transition(&state.metadata_db, &instance, "disabling").await?;
    let request = AgentSuiteActionRequest {
        suite_id: instance.suite_id.clone(),
        suite_instance_id: instance.instance_id.clone(),
        compose_project_name: instance.compose_project_name.clone(),
        remove_data: false,
    };
    let result = async {
        let agent_response = match client
            .post_json_with_operation_context::<serde_json::Value, _>(
                &format!(
                    "/api/v1/agent/docker/suite/{}/disable",
                    instance.compose_project_name
                ),
                &request,
                &ctx.agent_operation_context(),
            )
            .await
        {
            Ok(value) => value,
            Err(err) => {
                let detail = err.to_string();
                update_instance_status(&state.metadata_db, &instance_id, "error", Some(&detail))
                    .await?;
                return Err(ApiError::Internal(detail));
            }
        };
        if let Err(err) = ensure_agent_success(&agent_response) {
            update_instance_status(&state.metadata_db, &instance_id, "error", Some(&err)).await?;
            return Err(ApiError::Internal(err));
        }

        let (manifest, _) = fetch_package_payload(&state.metadata_db, &instance.package_id)
            .await?
            .ok_or_else(|| {
                ApiError::BadRequest(format!("suite not found: {}", instance.suite_id))
            })?;
        let app_ids = build_suite_app_ids(&instance_id, &manifest.app_entries);
        hide_suite_desktop_apps(&state.metadata_db, &instance.node_id, &app_ids).await?;
        delete_instance_app_entries(&state.metadata_db, &instance_id).await?;
        update_instance_status(&state.metadata_db, &instance_id, "disabled", None).await?;
        Ok::<_, ApiError>(fetch_instance(&state.metadata_db, &instance_id).await?)
    }
    .await;
    let error = result.as_ref().err().map(ToString::to_string);
    finish_suite_platform_log(
        &state,
        &ctx,
        SuitePlatformLog {
            event: "suite_disable",
            method: "POST",
            request_path: "/api/v1/suite-instances/{instance_id}/disable",
            target_type: "suite_instance",
            target_id: &instance_id,
            metadata: suite_instance_log_metadata(&instance),
            error: error.as_deref(),
        },
    );
    let disabled = result?;
    Ok(ApiResponse::success_with_raw("Suite disabled", disabled).into_response())
}

/// 卸载套件实例。
pub async fn uninstall_instance(
    State(state): State<Arc<AppState>>,
    admin: AuthenticatedAdmin,
    ConnectInfo(conn): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(instance_id): Path<String>,
    Json(payload): Json<UninstallSuiteRequest>,
) -> ApiResult<Response> {
    let ctx = SuiteAuditContext::from_request(&admin, &headers, conn);
    let instance = fetch_instance(&state.metadata_db, &instance_id)
        .await?
        .ok_or_else(|| ApiError::BadRequest(format!("suite instance not found: {instance_id}")))?;
    let active: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM suite_install_tasks WHERE instance_id = ? AND is_finished = 0)")
        .bind(&instance_id).fetch_one(&state.metadata_db).await?;
    if active {
        return Err(ApiError::conflict(
            ErrorCode::SuiteOperationBusy,
            "suite installation is still active",
        ));
    }
    validate_instance_transition(&instance, "uninstall")?;
    let client =
        NodeRuntimeClient::from_node_route(&state.metadata_db, Some(&instance.node_id)).await?;
    require_suite_docker(&client, &instance.node_id).await?;
    begin_transition(&state.metadata_db, &instance, "uninstalling").await?;
    let request = AgentSuiteActionRequest {
        suite_id: instance.suite_id.clone(),
        suite_instance_id: instance.instance_id.clone(),
        compose_project_name: instance.compose_project_name.clone(),
        remove_data: payload.remove_data,
    };
    let result = async {
        client
            .post_json_with_operation_context::<serde_json::Value, _>(
                &format!(
                    "/api/v1/agent/docker/suite/{}/disable",
                    instance.compose_project_name
                ),
                &request,
                &ctx.agent_operation_context(),
            )
            .await
            .ok();
        let agent_response = match client
            .post_json_with_operation_context::<serde_json::Value, _>(
                &format!(
                    "/api/v1/agent/docker/suite/{}/uninstall",
                    instance.compose_project_name
                ),
                &request,
                &ctx.agent_operation_context(),
            )
            .await
        {
            Ok(value) => value,
            Err(err) => {
                let detail = err.to_string();
                update_instance_status(&state.metadata_db, &instance_id, "error", Some(&detail))
                    .await?;
                return Err(ApiError::Internal(detail));
            }
        };
        if let Err(err) = ensure_agent_success(&agent_response) {
            update_instance_status(&state.metadata_db, &instance_id, "error", Some(&err)).await?;
            return Err(ApiError::Internal(err));
        }
        if let Some((manifest, _)) =
            fetch_package_payload(&state.metadata_db, &instance.package_id).await?
        {
            let app_ids = build_suite_app_ids(&instance_id, &manifest.app_entries);
            delete_desktop_apps(&state.metadata_db, &instance.node_id, &app_ids).await?;
        }
        delete_instance_app_entries(&state.metadata_db, &instance_id).await?;
        delete_instance(&state.metadata_db, &instance_id).await?;
        Ok::<(), ApiError>(())
    }
    .await;
    let mut metadata = suite_instance_log_metadata(&instance);
    if let Some(object) = metadata.as_object_mut() {
        object.insert(
            "remove_data".to_string(),
            serde_json::json!(payload.remove_data),
        );
    }
    let error = result.as_ref().err().map(ToString::to_string);
    finish_suite_platform_log(
        &state,
        &ctx,
        SuitePlatformLog {
            event: "suite_uninstall",
            method: "POST",
            request_path: "/api/v1/suite-instances/{instance_id}/uninstall",
            target_type: "suite_instance",
            target_id: &instance_id,
            metadata,
            error: error.as_deref(),
        },
    );
    result?;
    Ok(ApiResponse::ok("Suite uninstalled").into_response())
}

/// 读取套件目录包内的静态资源。
pub async fn read_package_asset(
    State(state): State<Arc<AppState>>,
    Path(path): Path<SuitePackageAssetPath>,
) -> ApiResult<Response> {
    let (_, package) = fetch_package_payload(&state.metadata_db, &path.package_id)
        .await?
        .ok_or_else(|| ApiError::BadRequest(format!("suite not found: {}", path.package_id)))?;
    let asset_path = normalize_asset_path(&format!("assets/{}", path.asset_path))?;
    respond_suite_asset(&package, &asset_path)
}

/// 读取套件交付包内的静态资源。
pub async fn read_suite_asset(
    State(state): State<Arc<AppState>>,
    Path(path): Path<SuiteAssetPath>,
) -> ApiResult<Response> {
    let instance = fetch_instance(&state.metadata_db, &path.instance_id)
        .await?
        .ok_or_else(|| {
            ApiError::BadRequest(format!("suite instance not found: {}", path.instance_id))
        })?;
    let (_, package) = fetch_package_payload(&state.metadata_db, &instance.package_id)
        .await?
        .ok_or_else(|| ApiError::BadRequest(format!("suite not found: {}", instance.suite_id)))?;
    let asset_path = normalize_asset_path(&format!("assets/{}", path.asset_path))?;
    respond_suite_asset(&package, &asset_path)
}

fn respond_suite_asset(package: &SuitePackageSnapshot, asset_path: &str) -> ApiResult<Response> {
    let file = package
        .files
        .iter()
        .find(|file| file.path == asset_path)
        .ok_or_else(|| ApiError::BadRequest(format!("suite asset not found: {asset_path}")))?;
    let content_type = content_type_for_asset(asset_path);
    let content = decode_package_file(file)?;
    Response::builder()
        .header(header::CONTENT_TYPE, content_type)
        .body(Body::from(content))
        .map_err(|err| ApiError::Internal(format!("failed to build suite asset response: {err}")))
}

/// 将套件入口请求代理到目标 Agent。
pub async fn proxy_suite_entry(
    State(state): State<Arc<AppState>>,
    admin: AuthenticatedAdmin,
    ConnectInfo(conn): ConnectInfo<SocketAddr>,
    OriginalUri(uri): OriginalUri,
    Path(path): Path<SuiteProxyPath>,
    request: Request,
) -> ApiResult<Response> {
    let (request_parts, body) = request.into_parts();
    let method = request_parts.method;
    let mut headers = request_parts.headers;
    headers.remove(header::COOKIE);
    headers.remove(header::AUTHORIZATION);
    let audit_context = SuiteAuditContext::from_request(&admin, &headers, conn);
    let instance = fetch_instance(&state.metadata_db, &path.instance_id)
        .await?
        .ok_or_else(|| {
            ApiError::BadRequest(format!("suite instance not found: {}", path.instance_id))
        })?;
    if path.entry_id.trim().is_empty() {
        return Err(ApiError::BadRequest(
            "suite app entry id is required".to_string(),
        ));
    }
    if instance.status != "enabled" {
        return Err(ApiError::BadRequest(
            "suite instance is not enabled".to_string(),
        ));
    }
    let client =
        NodeRuntimeClient::from_node_route(&state.metadata_db, Some(&instance.node_id)).await?;
    let raw_path = uri
        .path_and_query()
        .map(|value| value.as_str())
        .unwrap_or(uri.path());
    let public_prefix = format!("/api/v1/suite-instances/{}", path.instance_id);
    let agent_prefix = format!(
        "/api/v1/agent/docker/suite/{}/https",
        instance.compose_project_name
    );
    let agent_path = raw_path.replacen(&public_prefix, &agent_prefix, 1);
    client
        .forward_streaming_with_operation_context(
            method,
            &agent_path,
            headers,
            body,
            &audit_context.agent_operation_context(),
        )
        .await
}

async fn read_suite_upload(multipart: &mut Multipart) -> ApiResult<Vec<u8>> {
    while let Some(mut field) = multipart.next_field().await? {
        if field.name() != Some("file") {
            continue;
        }
        let file_name = field.file_name().unwrap_or_default().to_string();
        if !file_name
            .to_ascii_lowercase()
            .ends_with(SUITE_PACKAGE_EXTENSION)
        {
            return Err(ApiError::BadRequest(
                "suite package must be .vsp".to_string(),
            ));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = field.chunk().await? {
            if chunk.len() > MAX_SUITE_PACKAGE_BYTES - bytes.len() {
                return Err(ApiError::BadRequest(
                    "suite package is too large".to_string(),
                ));
            }
            bytes.extend_from_slice(&chunk);
        }
        return Ok(bytes);
    }
    Err(ApiError::BadRequest(
        "missing suite package file".to_string(),
    ))
}

fn parse_suite_package(bytes: &[u8]) -> ApiResult<(SuiteManifest, SuitePackageSnapshot)> {
    let decoder = GzDecoder::new(Cursor::new(bytes));
    let mut archive = tar::Archive::new(decoder);
    let mut files = Vec::new();
    let mut unpacked_bytes = 0usize;
    for entry in archive
        .entries()
        .map_err(|err| ApiError::BadRequest(format!("invalid suite archive: {err}")))?
    {
        let mut entry =
            entry.map_err(|err| ApiError::BadRequest(format!("invalid suite entry: {err}")))?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let path = entry
            .path()
            .map_err(|err| ApiError::BadRequest(format!("invalid suite path: {err}")))?;
        let path = normalize_package_path(path.as_ref())?;
        let declared_size = usize::try_from(entry.header().size().map_err(|err| {
            ApiError::BadRequest(format!("invalid suite entry size: {path}: {err}"))
        })?)
        .map_err(|_| ApiError::BadRequest(format!("suite entry is too large: {path}")))?;
        unpacked_bytes = unpacked_bytes
            .checked_add(declared_size)
            .ok_or_else(|| ApiError::BadRequest("suite unpacked size exceeds limit".to_string()))?;
        if unpacked_bytes > MAX_SUITE_UNPACKED_BYTES {
            return Err(ApiError::BadRequest(
                "suite unpacked size exceeds limit".to_string(),
            ));
        }
        let mut content = Vec::new();
        entry.read_to_end(&mut content)?;
        files.push(SuitePackageFile {
            path,
            content_base64: STANDARD.encode(content),
        });
    }

    strip_common_package_root(&mut files);

    let manifest_text = files
        .iter()
        .find(|file| file.path == "suite.yaml")
        .ok_or_else(|| ApiError::BadRequest("suite.yaml is missing".to_string()))
        .and_then(decode_package_text)?;
    let manifest = serde_yaml::from_str::<SuiteManifest>(&manifest_text)
        .map_err(|err| ApiError::BadRequest(format!("invalid suite.yaml: {err}")))?;
    let compose_file = manifest.runtime.compose_file.trim();
    let compose = files
        .iter()
        .find(|file| file.path == compose_file)
        .ok_or_else(|| ApiError::BadRequest(format!("compose file is missing: {compose_file}")))?;
    decode_package_text(compose)?;
    validate_manifest(&manifest, &files)?;
    Ok((manifest, SuitePackageSnapshot { files }))
}

fn normalize_package_path(path: &std::path::Path) -> ApiResult<String> {
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            std::path::Component::Normal(value) => {
                parts.push(value.to_string_lossy().to_string());
            }
            std::path::Component::CurDir => {}
            _ => {
                return Err(ApiError::BadRequest(
                    "suite package contains unsafe path".to_string(),
                ));
            }
        }
    }
    if parts.is_empty() {
        return Err(ApiError::BadRequest(
            "suite package path is empty".to_string(),
        ));
    }
    Ok(parts.join("/"))
}

fn strip_common_package_root(files: &mut [SuitePackageFile]) {
    if files.iter().any(|file| file.path == "suite.yaml") {
        return;
    }
    let Some(first_root) = files
        .first()
        .and_then(|file| file.path.split('/').next())
        .map(str::to_string)
    else {
        return;
    };
    if first_root.is_empty()
        || !files
            .iter()
            .all(|file| file.path.split('/').next() == Some(first_root.as_str()))
    {
        return;
    }
    for file in files {
        if let Some(stripped) = file.path.strip_prefix(&format!("{first_root}/")) {
            file.path = stripped.to_string();
        }
    }
}

/// 契约号保持 1，额外核对服务、端口与健康检查，拒绝旧 HTTP 包。
fn validate_web_entries(manifest: &SuiteManifest, files: &[SuitePackageFile]) -> ApiResult<()> {
    if !manifest
        .app_entries
        .iter()
        .any(|entry| entry.entry_type == "proxied_web")
    {
        return Ok(());
    }
    let compose = files
        .iter()
        .find(|file| file.path == manifest.runtime.compose_file)
        .ok_or_else(|| ApiError::validation("缺少 compose.yaml"))?;
    let config: serde_yaml::Value = serde_yaml::from_str(&decode_package_text(compose)?)
        .map_err(|_| ApiError::validation("Compose 配置无效"))?;
    let mut ids = BTreeSet::new();
    for entry in &manifest.app_entries {
        if !ids.insert(&entry.id) {
            return Err(ApiError::validation("套件入口 ID 重复"));
        }
        if entry.entry_type != "proxied_web" {
            continue;
        }
        let service = entry
            .service
            .as_deref()
            .ok_or_else(|| ApiError::validation("Web 入口缺少服务名"))?;
        validate_id("service", service)?;
        let port = entry
            .port
            .filter(|p| *p != 0)
            .ok_or_else(|| ApiError::validation("Web 入口端口无效"))?;
        if matches!(service, "." | "..")
            || service.starts_with('-')
            || entry.protocol.as_deref().is_some_and(|v| v != "https")
            || entry
                .path
                .as_deref()
                .is_some_and(|p| p.starts_with("//") || p.contains("://") || p.contains('\\'))
        {
            return Err(ApiError::validation("套件入口仅支持 HTTPS 和站内路径"));
        }
        let mut declared = manifest
            .services
            .iter()
            .filter(|item| item["name"] == service);
        let health = declared.next().map(|item| &item["health"]);
        if declared.next().is_some()
            || !health.is_some_and(|h| {
                h["type"] == "https" && h["path"] == "/health" && h["port"] == port
            })
        {
            return Err(ApiError::validation(
                "套件需要在 Web 入口同一端口声明 HTTPS /health 检查，请迁移套件",
            ));
        }
        let web = &config["services"][service];
        let test = &web["healthcheck"]["test"];
        let command = match test {
            serde_yaml::Value::String(text) => text.to_owned(),
            serde_yaml::Value::Sequence(parts) => parts
                .iter()
                .filter_map(|v| v.as_str())
                .collect::<Vec<_>>()
                .join(" "),
            _ => String::new(),
        };
        if !web.is_mapping()
            || command.trim().is_empty()
            || command == "NONE"
            || web["healthcheck"]["disable"].as_bool() == Some(true)
            || command.to_ascii_lowercase().contains("http://")
            || command.split_whitespace().any(|arg| {
                arg == "--insecure"
                    || (arg.starts_with('-') && !arg.starts_with("--") && arg.contains('k'))
            })
        {
            return Err(ApiError::validation(
                "套件 Web 服务必须配置安全的容器健康检查",
            ));
        }
    }
    Ok(())
}

fn validate_manifest(manifest: &SuiteManifest, files: &[SuitePackageFile]) -> ApiResult<()> {
    if manifest.kind != "ComposeSuite" {
        return Err(ApiError::BadRequest(
            "suite kind must be ComposeSuite".to_string(),
        ));
    }
    validate_id("suite_id", &manifest.metadata.suite_id)?;
    validate_slug(&manifest.metadata.slug)?;
    if semver::Version::parse(&manifest.metadata.version).is_err() {
        return Err(ApiError::BadRequest(
            "suite version must follow SemVer".to_string(),
        ));
    }
    if manifest.metadata.name.trim().is_empty() {
        return Err(ApiError::BadRequest("suite name is required".to_string()));
    }
    validate_suite_icon(&manifest.metadata.icon, files, true)?;
    if manifest.runtime.runtime_type != "compose" {
        return Err(ApiError::BadRequest(
            "suite runtime type must be compose".to_string(),
        ));
    }
    validate_min_veydeck_version(&manifest.metadata.min_veydeck_version)?;
    validate_platform_contract_version(manifest.compatibility.platform_contract_version)?;
    if manifest.runtime.compose_file != "compose.yaml" {
        return Err(ApiError::BadRequest(
            "suite compose file must be compose.yaml".to_string(),
        ));
    }
    if let Some(resources) = &manifest.runtime.resources {
        veydeck_contracts::suite_resources::SuiteResources::data_directory(
            &manifest.metadata.suite_id,
        )
        .map_err(|error| ApiError::BadRequest(error.into()))?;
        resources
            .validate()
            .map_err(|e| ApiError::BadRequest(e.into()))?;
        if !manifest.runtime.agent.as_ref().is_some_and(|a| {
            a.services.contains(&resources.manager_service)
                && a.capabilities.iter().any(|c| c == "services.control")
        }) {
            return Err(ApiError::BadRequest(
                "resource manager must declare services.control".into(),
            ));
        }
        let compose = files
            .iter()
            .find(|f| f.path == "compose.yaml")
            .ok_or_else(|| ApiError::BadRequest("compose.yaml is required".into()))?;
        let bytes = STANDARD
            .decode(&compose.content_base64)
            .map_err(|e| ApiError::BadRequest(e.to_string()))?;
        let value: serde_yaml::Value =
            serde_yaml::from_slice(&bytes).map_err(|e| ApiError::BadRequest(e.to_string()))?;
        for name in [&resources.engine_service, &resources.manager_service] {
            if value.get("services").and_then(|v| v.get(name)).is_none() {
                return Err(ApiError::BadRequest(format!(
                    "resource service does not exist: {name}"
                )));
            }
        }
    }
    validate_runtime_images(&manifest.runtime.images)?;
    validate_agent_access(manifest, files)?;
    if manifest.app_entries.is_empty() {
        return Err(ApiError::BadRequest(
            "suite must declare at least one app entry".to_string(),
        ));
    }
    for entry in &manifest.app_entries {
        validate_id("app entry id", &entry.id)?;
        if !matches!(entry.entry_type.as_str(), "proxied_web" | "compose_detail") {
            return Err(ApiError::BadRequest(format!(
                "unsupported suite app entry type: {}",
                entry.entry_type
            )));
        }
        if entry.entry_type == "proxied_web" && (entry.service.is_none() || entry.port.is_none()) {
            return Err(ApiError::BadRequest(
                "proxied_web entry must declare service and port".to_string(),
            ));
        }
        if !entry.icon.trim().is_empty() {
            validate_suite_icon(&entry.icon, files, true)?;
        }
    }
    validate_web_entries(manifest, files)?;
    validate_i18n(manifest)?;
    Ok(())
}

fn validate_min_veydeck_version(value: &str) -> ApiResult<()> {
    let minimum = semver::Version::parse(value).map_err(|err| {
        ApiError::BadRequest(format!("metadata.minVeydeckVersion is invalid: {err}"))
    })?;
    let current = semver::Version::parse(env!("CARGO_PKG_VERSION"))
        .map_err(|err| ApiError::Internal(format!("current Veydeck version is invalid: {err}")))?;
    if current.cmp_precedence(&minimum).is_lt() {
        return Err(ApiError::BadRequest(format!(
            "suite requires Veydeck {} or newer, current version is {}",
            minimum, current
        )));
    }
    Ok(())
}

fn validate_platform_contract_version(value: u32) -> ApiResult<()> {
    if value == 0 {
        return Err(ApiError::BadRequest(
            "compatibility.platformContractVersion must be a positive integer".to_string(),
        ));
    }
    if !crate::services::upgrades::current_supported_suite_contract_versions()?.contains(&value) {
        return Err(ApiError::BadRequest(format!(
            "suite platform contract version {value} is not supported by this Veydeck release"
        )));
    }
    Ok(())
}

/// 校验套件 Agent 能力及其目标 Compose 服务。
fn validate_agent_access(manifest: &SuiteManifest, files: &[SuitePackageFile]) -> ApiResult<()> {
    let Some(access) = manifest.runtime.agent.as_ref() else {
        return Ok(());
    };
    if access.services.is_empty() {
        return Err(ApiError::BadRequest(
            "runtime.agent.services must not be empty".to_string(),
        ));
    }
    if access.capabilities.is_empty() {
        return Err(ApiError::BadRequest(
            "runtime.agent.capabilities must not be empty".to_string(),
        ));
    }
    const ALLOWED_CAPABILITIES: [&str; 4] = [
        "workloads.manage",
        "captures.manage",
        "operation-logs.write",
        "services.control",
    ];
    let mut capabilities = BTreeSet::new();
    for capability in &access.capabilities {
        let capability = capability.trim();
        if !ALLOWED_CAPABILITIES.contains(&capability) {
            return Err(ApiError::BadRequest(format!(
                "unsupported runtime.agent capability: {capability}"
            )));
        }
        if !capabilities.insert(capability) {
            return Err(ApiError::BadRequest(format!(
                "duplicate runtime.agent capability: {capability}"
            )));
        }
    }

    let compose = files
        .iter()
        .find(|file| file.path == manifest.runtime.compose_file)
        .ok_or_else(|| ApiError::BadRequest("suite compose file is missing".to_string()))
        .and_then(decode_package_text)?;
    let compose: serde_yaml::Value = serde_yaml::from_str(&compose)
        .map_err(|err| ApiError::BadRequest(format!("invalid compose file: {err}")))?;
    let services = compose
        .get("services")
        .and_then(serde_yaml::Value::as_mapping)
        .ok_or_else(|| ApiError::BadRequest("compose services are missing".to_string()))?;
    let mut declared_services = BTreeSet::new();
    for service in &access.services {
        let service = service.trim();
        validate_id("runtime.agent service", service)?;
        if !declared_services.insert(service) {
            return Err(ApiError::BadRequest(format!(
                "duplicate runtime.agent service: {service}"
            )));
        }
        if !services.contains_key(serde_yaml::Value::String(service.to_string())) {
            return Err(ApiError::BadRequest(format!(
                "runtime.agent service does not exist in compose: {service}"
            )));
        }
    }
    Ok(())
}

fn normalize_runtime_images(images: &[String]) -> Vec<String> {
    images
        .iter()
        .map(|image| image.trim())
        .filter(|image| !image.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

fn validate_runtime_images(images: &[String]) -> ApiResult<()> {
    for image in images {
        if image.trim().is_empty() {
            return Err(ApiError::BadRequest(
                "suite runtime image must not be empty".to_string(),
            ));
        }
    }
    Ok(())
}

fn validate_suite_icon(
    icon_path: &str,
    files: &[SuitePackageFile],
    require_png_dimensions: bool,
) -> ApiResult<()> {
    let icon_path = normalize_asset_path(icon_path.trim())?;
    if !icon_path.chars().all(|character| {
        character.is_ascii_alphanumeric() || matches!(character, '/' | '.' | '-' | '_')
    }) {
        return Err(ApiError::BadRequest(format!(
            "suite icon path contains unsupported characters: {icon_path}"
        )));
    }
    let extension = std::path::Path::new(&icon_path)
        .extension()
        .and_then(|value| value.to_str())
        .map(str::to_ascii_lowercase)
        .ok_or_else(|| ApiError::BadRequest("suite icon extension is required".to_string()))?;
    if !matches!(extension.as_str(), "png" | "webp" | "svg") {
        return Err(ApiError::BadRequest(format!(
            "unsupported suite icon format: {icon_path}"
        )));
    }
    let file = files
        .iter()
        .find(|file| file.path == icon_path)
        .ok_or_else(|| ApiError::BadRequest(format!("suite icon is missing: {icon_path}")))?;
    let content = decode_package_file(file)?;
    if extension == "png" && require_png_dimensions {
        validate_png_icon(&content, &icon_path)?;
    }
    Ok(())
}

fn validate_png_icon(content: &[u8], path: &str) -> ApiResult<()> {
    let decoder = png::Decoder::new(Cursor::new(content));
    let mut reader = decoder.read_info().map_err(|err| {
        ApiError::BadRequest(format!("suite icon is not a valid PNG: {path}: {err}"))
    })?;
    let mut buffer = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buffer).map_err(|err| {
        ApiError::BadRequest(format!("suite icon is not a valid PNG: {path}: {err}"))
    })?;
    let width = info.width;
    let height = info.height;
    if width != height {
        return Err(ApiError::BadRequest(format!(
            "suite PNG icon must be square: {path}"
        )));
    }
    if width < MIN_SUITE_ICON_SIZE {
        return Err(ApiError::BadRequest(format!(
            "suite PNG icon must be at least {MIN_SUITE_ICON_SIZE}x{MIN_SUITE_ICON_SIZE}: {path}"
        )));
    }
    Ok(())
}

fn decode_package_file(file: &SuitePackageFile) -> ApiResult<Vec<u8>> {
    STANDARD.decode(&file.content_base64).map_err(|err| {
        ApiError::BadRequest(format!(
            "suite file has invalid base64 content: {}: {err}",
            file.path
        ))
    })
}

fn decode_package_text(file: &SuitePackageFile) -> ApiResult<String> {
    let bytes = STANDARD.decode(&file.content_base64).map_err(|err| {
        ApiError::BadRequest(format!(
            "suite file has invalid base64 content: {}: {err}",
            file.path
        ))
    })?;
    String::from_utf8(bytes)
        .map_err(|_| ApiError::BadRequest(format!("suite file must be UTF-8 text: {}", file.path)))
}

fn validate_id(label: &str, value: &str) -> ApiResult<()> {
    if value.trim().is_empty()
        || !value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err(ApiError::BadRequest(format!(
            "{label} may only contain letters, digits, hyphen, underscore, and dot"
        )));
    }
    Ok(())
}

fn validate_slug(slug: &str) -> ApiResult<()> {
    if slug.trim().is_empty()
        || slug.starts_with('-')
        || slug.ends_with('-')
        || !slug
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return Err(ApiError::BadRequest(
            "suite slug may only contain lowercase letters, digits, and hyphen".to_string(),
        ));
    }
    Ok(())
}

fn validate_i18n(manifest: &SuiteManifest) -> ApiResult<()> {
    let Some(i18n) = &manifest.i18n else {
        return Ok(());
    };
    validate_locale_tag("defaultLocale", &i18n.default_locale)?;
    // i18n 只能覆盖已声明应用入口，避免打包后出现无法生效的翻译配置。
    let entry_ids = manifest
        .app_entries
        .iter()
        .map(|entry| entry.id.as_str())
        .collect::<std::collections::HashSet<_>>();
    for (locale, override_value) in &i18n.locales {
        validate_locale_tag("locale", locale)?;
        for entry_id in override_value.app_entries.keys() {
            if !entry_ids.contains(entry_id.as_str()) {
                return Err(ApiError::BadRequest(format!(
                    "suite i18n references unknown app entry: {entry_id}"
                )));
            }
        }
    }
    Ok(())
}

fn validate_locale_tag(label: &str, value: &str) -> ApiResult<()> {
    if value.trim().is_empty() || !value.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return Err(ApiError::BadRequest(format!(
            "suite i18n {label} may only contain letters, digits, and hyphen"
        )));
    }
    Ok(())
}

fn build_app_entry_records(
    instance: &SuiteInstanceSummary,
    suite_icon: &str,
    entries: &[SuiteAppEntryManifest],
    manifest: &SuiteManifest,
    locale: Option<&str>,
) -> Vec<SuiteAppEntryRecord> {
    entries
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let width = entry
                .window
                .as_ref()
                .and_then(|window| window.width)
                .unwrap_or(entry.default_width);
            let height = entry
                .window
                .as_ref()
                .and_then(|window| window.height)
                .unwrap_or(entry.default_height);
            let min_width = entry
                .window
                .as_ref()
                .and_then(|window| window.min_width)
                .unwrap_or(entry.min_width);
            let min_height = entry
                .window
                .as_ref()
                .and_then(|window| window.min_height)
                .unwrap_or(entry.min_height);
            let app_id = format!("suite:{}:{}", instance.instance_id, entry.id);
            let entry_target = if entry.entry_type == "compose_detail" {
                instance.compose_project_name.clone()
            } else {
                build_suite_proxy_target(&instance.instance_id, &entry.id, entry.path.as_deref())
            };
            SuiteAppEntryRecord {
                app_id,
                suite_instance_id: instance.instance_id.clone(),
                node_id: instance.node_id.clone(),
                app_entry_id: entry.id.clone(),
                title: manifest.localized_app_entry_title(entry, locale),
                icon: resolve_suite_icon(instance, suite_icon, entry),
                entry_type: entry.entry_type.clone(),
                entry_target,
                default_width: width,
                default_height: height,
                min_width,
                min_height,
                sort_order: 10_000 + index as i64,
                enabled: 1,
            }
        })
        .collect()
}

fn resolve_request_locale(headers: &HeaderMap) -> Option<String> {
    let raw = headers
        .get(header::ACCEPT_LANGUAGE)
        .and_then(|value| value.to_str().ok())?;
    // 当前只使用首选语言；质量权重不影响 Veydeck 目前的 zh-CN/en-US 双语选择。
    raw.split(',')
        .filter_map(|part| part.trim().split(';').next())
        .map(str::trim)
        .find(|part| !part.is_empty())
        .map(|part| part.replace('_', "-"))
}

fn build_suite_app_ids(instance_id: &str, entries: &[SuiteAppEntryManifest]) -> Vec<String> {
    entries
        .iter()
        .map(|entry| format!("suite:{instance_id}:{}", entry.id))
        .collect()
}

fn resolve_suite_icon(
    instance: &SuiteInstanceSummary,
    suite_icon: &str,
    entry: &SuiteAppEntryManifest,
) -> String {
    let icon = if entry.icon.trim().is_empty() {
        suite_icon
    } else {
        entry.icon.trim()
    };
    build_suite_asset_url(&instance.instance_id, icon)
}

fn build_suite_asset_url(instance_id: &str, asset_path: &str) -> String {
    format!("/api/v1/suite-instances/{instance_id}/{asset_path}")
}

fn normalize_asset_path(asset_path: &str) -> ApiResult<String> {
    let path = normalize_package_path(std::path::Path::new(asset_path))?;
    if !path.starts_with("assets/") {
        return Err(ApiError::BadRequest(
            "suite asset path must be under assets/".to_string(),
        ));
    }
    Ok(path)
}

fn content_type_for_asset(asset_path: &str) -> &'static str {
    match std::path::Path::new(asset_path)
        .extension()
        .and_then(|value| value.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("png") => "image/png",
        Some("webp") => "image/webp",
        Some("svg") => "image/svg+xml; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn build_suite_proxy_target(instance_id: &str, entry_id: &str, entry_path: Option<&str>) -> String {
    let base = format!("/api/v1/suite-instances/{instance_id}/proxy/{entry_id}");
    let Some(path) = entry_path.map(str::trim).filter(|value| !value.is_empty()) else {
        return format!("{base}/");
    };
    if path == "/" {
        return format!("{base}/");
    }
    if path.starts_with('/') {
        format!("{base}{path}")
    } else {
        format!("{base}/{path}")
    }
}

/// 只允许仍指向读到的版本和状态的实例开始启停或卸载，避免与升级交错。
async fn begin_transition(
    pool: &DbPool,
    instance: &SuiteInstanceSummary,
    status: &str,
) -> ApiResult<()> {
    let changed=sqlx::query("UPDATE suite_instances SET status=?,last_error=NULL WHERE instance_id=? AND package_id=? AND status=?")
        .bind(status).bind(&instance.instance_id).bind(&instance.package_id).bind(&instance.status).execute(pool).await?;
    if changed.rows_affected() != 1 {
        return Err(ApiError::validation("suite instance changed"));
    }
    Ok(())
}

/// 校验实例生命周期操作是否允许从当前状态进入。
fn validate_instance_transition(instance: &SuiteInstanceSummary, action: &str) -> ApiResult<()> {
    let allowed = match action {
        "enable" => matches!(instance.status.as_str(), "installed" | "disabled" | "error"),
        "disable" => matches!(instance.status.as_str(), "enabled" | "error"),
        "uninstall" => matches!(
            instance.status.as_str(),
            "installed" | "enabled" | "disabled" | "error"
        ),
        _ => false,
    };
    if allowed {
        return Ok(());
    }
    Err(ApiError::BadRequest(format!(
        "cannot {action} suite instance {} while status is {}",
        instance.instance_id, instance.status
    )))
}

/// 在拉取镜像或改变实例状态之前阻止旧 Agent，实际请求也使用独立的 HTTPS 路由。
async fn require_entry_https(client: &NodeRuntimeClient) -> ApiResult<()> {
    let supported = client
        .get_json::<ApiResponse<bool>>("/api/v1/agent/docker/suites/entry-https")
        .await;
    if !supported.is_ok_and(|response| response.success && response.data == Some(true)) {
        return Err(ApiError::BadRequest(
            "无法确认节点的套件 HTTPS 能力，请检查连接并升级 Agent".into(),
        ));
    }
    Ok(())
}

/// 新装和升级同时要求 HTTPS 入口能力与可用的容器引擎。
async fn ensure_suite_node_ready(state: &Arc<AppState>, node_id: &str) -> ApiResult<()> {
    let client = NodeRuntimeClient::from_node_route(&state.metadata_db, Some(node_id)).await?;
    require_entry_https(&client).await?;
    require_suite_docker(&client, node_id).await
}

/// 在写入过渡状态之前检查实例所属节点，停用和卸载不额外要求 HTTPS 能力。
async fn require_suite_docker(client: &NodeRuntimeClient, node_id: &str) -> ApiResult<()> {
    let response: ApiResponse<DockerStatusSummary> = client
        .get_json("/api/v1/agent/docker/status")
        .await
        .map_err(|err| {
            ApiError::BadRequest(format!(
                "failed to check docker status on node {node_id}: {err}"
            ))
        })?;
    if !response.success {
        let message = if response.message.trim().is_empty() {
            format!("docker status check failed on node {node_id}")
        } else {
            response.message
        };
        return Err(ApiError::BadRequest(message));
    }
    let status = response.data.ok_or_else(|| {
        ApiError::BadRequest(format!(
            "docker status check returned empty data on node {node_id}"
        ))
    })?;
    validate_suite_docker(&status, node_id)
}

/// 可用标志与状态必须一致，探测失败时不允许写入实例状态。
fn validate_suite_docker(status: &DockerStatusSummary, node_id: &str) -> ApiResult<()> {
    if status.docker_available && status.docker_status == DockerServiceStatus::Available {
        return Ok(());
    }
    Err(ApiError::conflict(
        ErrorCode::DockerUnavailable,
        format!(
            "Docker is not available on node {node_id}: {:?}",
            status.docker_status
        ),
    ))
}

/// 确认 Agent 安装结果对应本次目标实例和版本。
fn ensure_agent_install_success(
    value: &serde_json::Value,
    request: &AgentSuiteInstallRequest,
) -> Result<(), String> {
    ensure_agent_success(value)?;
    let data = &value["data"];
    if data["instanceId"].as_str() != Some(&request.instance_id)
        || data["suiteId"].as_str() != Some(&request.suite_id)
        || data["version"].as_str() != Some(&request.version)
    {
        return Err(
            "agent installation result does not match requested instance and version".to_string(),
        );
    }
    Ok(())
}

fn ensure_agent_success(value: &serde_json::Value) -> Result<(), String> {
    if value
        .get("success")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
    {
        return Ok(());
    }
    let message = value
        .get("message")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("agent operation failed");
    let detail = match value.get("data") {
        Some(serde_json::Value::String(detail)) => detail.clone(),
        Some(detail) if !detail.is_null() => detail.to_string(),
        _ => String::new(),
    };
    if detail.is_empty() || detail == message {
        Err(message.to_string())
    } else {
        Err(format!("{message}: {detail}"))
    }
}

#[cfg(test)]
mod suite_asset_tests {
    use super::*;
    use png::{BitDepth, ColorType, Encoder};

    fn png_image(width: u32, height: u32) -> Vec<u8> {
        let mut content = Vec::new();
        {
            let mut encoder = Encoder::new(&mut content, width, height);
            encoder.set_color(ColorType::Rgba);
            encoder.set_depth(BitDepth::Eight);
            let mut writer = encoder.write_header().unwrap();
            let pixels = vec![0; width as usize * height as usize * 4];
            writer.write_image_data(&pixels).unwrap();
        }
        content
    }

    #[test]
    fn png_icon_requires_square_minimum_dimensions() {
        assert!(validate_png_icon(&png_image(256, 256), "assets/suite-icon.png").is_ok());
        assert!(validate_png_icon(&png_image(256, 128), "assets/suite-icon.png").is_err());
        assert!(validate_png_icon(&png_image(64, 64), "assets/suite-icon.png").is_err());
        assert!(validate_png_icon(b"not-png", "assets/suite-icon.png").is_err());
    }

    #[test]
    fn suite_asset_content_types_cover_supported_images() {
        assert_eq!(content_type_for_asset("assets/suite-icon.png"), "image/png");
        assert_eq!(
            content_type_for_asset("assets/suite-icon.webp"),
            "image/webp"
        );
        assert_eq!(
            content_type_for_asset("assets/suite-icon.svg"),
            "image/svg+xml; charset=utf-8"
        );
        assert_eq!(
            content_type_for_asset("assets/readme.txt"),
            "application/octet-stream"
        );
    }

    #[test]
    fn package_file_base64_round_trips_binary_content() {
        let expected = vec![0, 159, 146, 150, 255];
        let file = SuitePackageFile {
            path: "assets/suite-icon.png".to_string(),
            content_base64: STANDARD.encode(&expected),
        };
        assert_eq!(decode_package_file(&file).unwrap(), expected);
    }

    #[test]
    fn suite_platform_contract_requires_supported_positive_version() {
        assert!(validate_platform_contract_version(1).is_ok());
        assert!(validate_platform_contract_version(0).is_err());
        assert!(validate_platform_contract_version(2).is_err());
    }

    #[test]
    fn app_entry_inherits_suite_icon() {
        let instance = SuiteInstanceSummary {
            package_id: "package-1".to_string(),
            instance_id: "instance-1".to_string(),
            suite_id: "veydeck.example".to_string(),
            version: "0.1.0-alpha.1".to_string(),
            platform_contract_version: 1,
            node_id: "local".to_string(),
            compose_project_name: "veydeck-example".to_string(),
            status: "enabled".to_string(),
            last_error: None,
            created_at: String::new(),
            updated_at: String::new(),
        };
        let entry = SuiteAppEntryManifest {
            id: "main".to_string(),
            title: "Example".to_string(),
            icon: String::new(),
            entry_type: "proxied_web".to_string(),
            protocol: None,
            service: Some("web".to_string()),
            port: Some(8080),
            path: Some("/".to_string()),
            target: None,
            default_width: 1024,
            default_height: 720,
            min_width: 860,
            min_height: 560,
            window: None,
        };
        assert_eq!(
            resolve_suite_icon(&instance, "assets/suite-icon.png", &entry),
            "/api/v1/suite-instances/instance-1/assets/suite-icon.png"
        );
    }

    #[test]
    fn runtime_images_are_optional_but_entries_must_not_be_empty() {
        assert!(validate_runtime_images(&[]).is_ok());
        assert!(
            validate_runtime_images(&[
                " veydeck/protocol-simulation-engine:0.1.0-alpha.1 ".to_string()
            ])
            .is_ok()
        );
        assert!(validate_runtime_images(&[" ".to_string()]).is_err());
        assert_eq!(
            normalize_runtime_images(&[
                " veydeck/protocol-simulation-engine:0.1.0-alpha.1 ".to_string(),
                "".to_string(),
            ]),
            vec!["veydeck/protocol-simulation-engine:0.1.0-alpha.1".to_string()]
        );
    }

    #[test]
    fn suite_minimum_version_is_required_and_cannot_exceed_current_build() {
        assert!(validate_min_veydeck_version(env!("CARGO_PKG_VERSION")).is_ok());
        assert!(validate_min_veydeck_version("not-semver").is_err());
        assert!(validate_min_veydeck_version("999.0.0").is_err());
    }

    /// 版本一的入口必须同时满足清单声明、服务端口与容器健康检查约束。
    #[test]
    fn entry_https_is_mandatory_without_contract_bump() {
        let mut manifest:SuiteManifest=serde_json::from_value(serde_json::json!({
            "kind":"ComposeSuite","metadata":{"suiteId":"example.test","slug":"test","version":"1.0.0","minVeydeckVersion":"0.1.0-alpha.1","name":"Test","icon":"assets/icon.png"},
            "runtime":{"type":"compose","composeFile":"compose.yaml"},
            "compatibility":{"platformContractVersion":1},
            "services":[{"name":"web","health":{"type":"https","port":8080,"path":"/health"}}],
            "appEntries":[{"id":"main","title":"Test","type":"proxied_web","service":"web","port":8080}]
        })).unwrap();
        let files = |protocol: &str| {
            [SuitePackageFile{path:"compose.yaml".into(),content_base64:STANDARD.encode(format!("services:\n  web:\n    healthcheck:\n      test: [CMD, curl, '{protocol}://test:8080/health']\n"))}]
        };
        assert!(validate_web_entries(&manifest, &files("https")).is_ok());
        assert!(validate_web_entries(&manifest, &files("http")).is_err());
        manifest.app_entries[0].protocol = Some("http".into());
        assert!(validate_web_entries(&manifest, &files("https")).is_err());
        manifest.app_entries[0].protocol = None;
        manifest.services[0]["health"]["port"] = serde_json::json!(443);
        assert!(validate_web_entries(&manifest, &files("https")).is_err());
        manifest.services.clear();
        assert!(validate_web_entries(&manifest, &files("https")).is_err());
    }

    #[test]
    fn agent_access_requires_known_capabilities_and_existing_services() {
        let manifest = serde_yaml::from_str::<SuiteManifest>(
            r#"
kind: ComposeSuite
metadata:
  suiteId: suite.example
  slug: example
  version: 1.0.0
  minVeydeckVersion: 0.1.0-alpha.1
  name: Example
  icon: assets/icon.png
compatibility:
  platformContractVersion: 1
runtime:
  type: compose
  composeFile: compose.yaml
  agent:
    services: [api]
    capabilities: [workloads.manage, captures.manage]
appEntries: []
"#,
        )
        .unwrap();
        let files = vec![SuitePackageFile {
            path: "compose.yaml".to_string(),
            content_base64: STANDARD.encode("services:\n  api:\n    image: example/api:1\n"),
        }];
        assert!(validate_agent_access(&manifest, &files).is_ok());

        let mut unknown_capability = manifest.clone();
        unknown_capability
            .runtime
            .agent
            .as_mut()
            .unwrap()
            .capabilities = vec!["docker.admin".to_string()];
        assert!(validate_agent_access(&unknown_capability, &files).is_err());

        let mut unknown_service = manifest;
        unknown_service.runtime.agent.as_mut().unwrap().services = vec!["missing".to_string()];
        assert!(validate_agent_access(&unknown_service, &files).is_err());
    }

    #[test]
    fn suite_images_merge_compose_and_runtime_images() {
        let compose = r#"services:
  api:
    image: example/api:1.0
  dynamic:
    image: ${DYNAMIC_IMAGE}
"#;
        let request = AgentSuiteInstallRequest {
            instance_id: "instance".to_string(),
            suite_id: "suite".to_string(),
            version: "1.0.0".to_string(),
            compose_project_name: "suite-project".to_string(),
            compose_file: "compose.yaml".to_string(),
            runtime_images: vec![
                "example/engine:1.0".to_string(),
                "example/api:1.0".to_string(),
            ],
            agent_access: None,
            resources: None,
            adopt_retained_data: false,
            files: vec![SuitePackageFile {
                path: "compose.yaml".to_string(),
                content_base64: STANDARD.encode(compose),
            }],
            app_entries: Vec::new(),
        };
        assert_eq!(
            extract_suite_images(&request).unwrap(),
            BTreeSet::from([
                "example/api:1.0".to_string(),
                "example/engine:1.0".to_string()
            ])
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 所有实例写操作共用这一判定，拒绝不可用和互相矛盾的探测结果。
    #[test]
    fn suite_writes_require_a_confirmed_docker_engine() {
        use DockerServiceStatus::*;
        for docker_status in [
            Available,
            NotInstalled,
            NotRunning,
            Masked,
            PermissionDenied,
            Unknown,
        ] {
            for docker_available in [false, true] {
                let summary = DockerStatusSummary {
                    docker_available,
                    docker_status: docker_status.clone(),
                };
                let result = validate_suite_docker(&summary, "node-2");
                if docker_available && docker_status == Available {
                    result.unwrap();
                } else {
                    assert_eq!(result.unwrap_err().code, ErrorCode::DockerUnavailable);
                }
            }
        }
    }

    /// 模拟持久化任务，恢复进度必须匹配完整部署身份。
    fn persisted_task() -> SuiteInstallTaskRecord {
        serde_json::from_value(serde_json::json!({
            "taskId": "task-1", "instanceId": "instance-1", "suiteId": "suite-1",
            "packageId": "package-v1", "version": "1.0.0", "checksum": "checksum",
            "nodeId": "local", "progressPercent": 40, "status": "running", "currentStep": "prepare",
            "isFinished": false, "cancelRequested": false, "createdAt": "", "updatedAt": ""
        }))
        .unwrap()
    }

    #[test]
    fn recovered_suite_progress_rejects_other_instances_and_versions() {
        let task = persisted_task();
        let mut response = serde_json::json!({ "success": true, "data": {
            "instanceId": "instance-1", "suiteId": "suite-1", "version": "1.0.0",
            "progressPercent": 100, "status": "success", "isFinished": true
        }});
        let recovered = parse_agent_install_progress(&response, &task).unwrap();
        assert_eq!(recovered.package_id, task.package_id);
        assert_eq!(recovered.checksum, task.checksum);
        assert!(recovered.is_finished);
        for field in ["instanceId", "suiteId", "version"] {
            let original = response["data"][field].clone();
            response["data"][field] = serde_json::json!("other");
            assert!(parse_agent_install_progress(&response, &task).is_none());
            response["data"][field] = original;
        }
        response["success"] = serde_json::json!(false);
        assert!(parse_agent_install_progress(&response, &task).is_none());
    }

    #[test]
    fn suite_installation_result_requires_requested_version() {
        let request: AgentSuiteInstallRequest = serde_json::from_value(serde_json::json!({
            "instanceId": "instance-1", "suiteId": "suite-1", "version": "1.0.0",
            "composeProjectName": "suite-1", "composeFile": "compose.yaml", "runtimeImages": [],
            "files": [], "appEntries": []
        }))
        .unwrap();
        let mut response = serde_json::json!({ "success": true, "data": {
            "instanceId": "instance-1", "suiteId": "suite-1", "version": "1.0.0"
        }});
        assert!(ensure_agent_install_success(&response, &request).is_ok());
        response["data"]["version"] = serde_json::json!("2.0.0");
        assert!(ensure_agent_install_success(&response, &request).is_err());
    }

    #[test]
    fn compose_project_name_uses_slug_and_does_not_include_instance_id() {
        assert_eq!(
            build_compose_project_name("host-scanner"),
            "veydeck-host-scanner"
        );
    }

    #[test]
    fn suite_proxy_target_keeps_web_entry_as_directory() {
        assert_eq!(
            build_suite_proxy_target("instance-1", "main", Some("/")),
            "/api/v1/suite-instances/instance-1/proxy/main/"
        );
        assert_eq!(
            build_suite_proxy_target("instance-1", "main", None),
            "/api/v1/suite-instances/instance-1/proxy/main/"
        );
        assert_eq!(
            build_suite_proxy_target("instance-1", "main", Some("/console")),
            "/api/v1/suite-instances/instance-1/proxy/main/console"
        );
    }
}
