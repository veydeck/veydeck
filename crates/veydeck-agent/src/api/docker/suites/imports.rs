//! 节点内流量导入。文件经本机受信 HTTPS 入口交付，主控只读写任务元数据。
use super::{
    DockerOperationContext, SuiteAgentMetadata, entry_tls, read_suite_metadata,
    validate_project_name,
};
use crate::services::suite_imports::{self, begin, cancel_owned, enqueue, finish, get, progress};
use crate::{
    api::suite_operation_logs::{SUITE_OPERATION_CONTEXT_HEADER, issue_operation_context},
    services::files,
    state::{AppState, DbPool},
    types::{ApiError, ApiResponse, ApiResult},
};
use axum::{
    Json,
    body::{Body, Bytes},
    extract::{Path, State},
    http::{Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use futures_util::StreamExt;
use std::{io, sync::Arc, time::Duration};
use tokio::sync::Semaphore;
use uuid::Uuid;
use veydeck_contracts::{
    api::ErrorCode,
    files::{CreateTrafficImport, FileEntryDetail, FileEntryKind},
};

mod simulation;
pub(crate) use simulation::{create_capture, lookup_captures};

const SUITE_ID: &str = "veydeck.packet";
const MAX_CAPTURE_BYTES: u64 = 512 * 1024 * 1024;
static SLOTS: Semaphore = Semaphore::const_new(2);

/// 导入入口只接受有可信用户身份的主控调用。
fn owner(context: &DockerOperationContext) -> ApiResult<i64> {
    context.actor_user_id.ok_or(ApiError::ForbiddenResource)
}

/// 仅恢复本人正在运行的节点任务。
pub(crate) async fn active(
    State(state): State<Arc<AppState>>,
    context: DockerOperationContext,
) -> ApiResult<Response> {
    let tasks = suite_imports::active(&state.metadata_db, owner(&context)?).await?;
    Ok(ApiResponse::success_with_raw("Active imports", Some(tasks)).into_response())
}

/// 返回持久化进度；轮询不会重新执行导入。
pub(crate) async fn detail(
    State(state): State<Arc<AppState>>,
    context: DockerOperationContext,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    let task = get(&state.metadata_db, owner(&context)?, &id).await?;
    Ok(ApiResponse::success_with_raw("Import loaded", Some(task)).into_response())
}

/// 已发出的文件片段不能构成完整的 multipart 上传。
pub(crate) async fn cancel(
    State(state): State<Arc<AppState>>,
    context: DockerOperationContext,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    let task = cancel_owned(&state.metadata_db, owner(&context)?, &id).await?;
    Ok(ApiResponse::success_with_raw("Import status", Some(task)).into_response())
}

/// 在节点上固定实际运行的流量解析实例，不接受任意服务地址和入口。
async fn target(pool: &DbPool, request: &CreateTrafficImport) -> ApiResult<SuiteAgentMetadata> {
    endpoint(
        pool,
        &request.target_project,
        &request.target_instance_id,
        SUITE_ID,
    )
    .await
}

/// 将安装记录与本机元数据、期望状态和 HTTPS 入口逐项核对。
async fn endpoint(
    pool: &DbPool,
    project: &str,
    instance: &str,
    suite: &str,
) -> ApiResult<SuiteAgentMetadata> {
    validate_project_name(project)?;
    let metadata = read_suite_metadata(project).await?;
    let enabled: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM suite_lifecycle WHERE project_name=? AND desired_state='enabled')")
        .bind(project).fetch_one(pool).await?;
    if !enabled
        || !metadata.entry_https
        || metadata.suite_id != suite
        || metadata.instance_id != instance
        || metadata.compose_project_name != project
        || !metadata
            .app_entries
            .iter()
            .any(|e| e.id == "main" && e.entry_type == "proxied_web")
    {
        return Err(entry_tls::unavailable());
    }
    Ok(metadata)
}

/// 固定文件管理器选中时的版本，排队后会再次核对打开的文件句柄。
async fn source(pool: &DbPool, request: &CreateTrafficImport) -> ApiResult<FileEntryDetail> {
    let path = files::normalize_absolute_path(&request.path)?;
    let detail = files::detail(pool, &path).await?;
    validate_capture(&detail)?;
    if detail.summary.revision != request.revision {
        return Err(ApiError::conflict(
            ErrorCode::FileChanged,
            "Capture file changed",
        ));
    }
    Ok(detail)
}

/// 在独立任务中完成登记和执行，主控收到受理回执后即可断开连接。
pub(crate) async fn create(
    State(state): State<Arc<AppState>>,
    context: DockerOperationContext,
    Json(request): Json<CreateTrafficImport>,
) -> ApiResult<Response> {
    let actor = owner(&context)?;
    Uuid::parse_str(&request.task_id).map_err(|_| ApiError::validation("Invalid import ID"))?;
    let pool = &state.metadata_db;
    target(pool, &request).await?;
    let detail = source(pool, &request).await?;
    let size = detail.summary.size_bytes.unwrap_or_default();
    let task = tokio::spawn(async move {
        let pool = &state.metadata_db;
        let (task, inserted) = enqueue(pool, actor, &request, size).await?;
        if inserted {
            tokio::spawn(run(state, context, request, size));
        }
        Ok::<_, ApiError>(task)
    })
    .await
    .map_err(|_| ApiError::internal("Import submission interrupted"))??;
    Ok((
        StatusCode::ACCEPTED,
        ApiResponse::success_with_raw("Import accepted", Some(task)),
    )
        .into_response())
}

/// 节点限制并行传输数量。排队和等待网络期间也会响应持久化取消状态。
async fn run(
    state: Arc<AppState>,
    context: DockerOperationContext,
    request: CreateTrafficImport,
    size: u64,
) {
    let pool = &state.metadata_db;
    let id = &request.task_id;
    let worker = async {
        let _slot = SLOTS
            .acquire()
            .await
            .map_err(|_| ApiError::internal("Import worker stopped"))?;
        begin(pool, id).await?;
        upload(&state, &context, &request, size).await
    };
    let cancelled = async {
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            if matches!(suite_imports::cancelled(pool, id).await, Ok(true)) {
                break;
            }
        }
    };
    let result = tokio::select! {
        _ = cancelled => return,
        result = worker => result,
    };
    if let Err(error) = finish(pool, id, result).await {
        tracing::error!(%id, %error, "Failed to persist traffic import result");
    }
}

/// 在同一节点通过已校验的 HTTPS 入口上传，只将目标返回的文件 ID 存入任务。
async fn upload(
    state: &Arc<AppState>,
    context: &DockerOperationContext,
    request: &CreateTrafficImport,
    size: u64,
) -> ApiResult<String> {
    let pool = &state.metadata_db;
    let metadata = target(pool, request).await?;
    let entry = metadata
        .app_entries
        .iter()
        .find(|e| e.id == "main" && e.entry_type == "proxied_web")
        .ok_or_else(entry_tls::unavailable)?;
    let client = entry_tls::request(state, &metadata, entry, Method::POST, "/api/pcaps").await?;
    let operation = issue_operation_context(pool, SUITE_ID, &metadata.instance_id, context).await?;
    let check_pool = pool.clone();
    let check_request = request.clone();
    upload_file(
        pool,
        request,
        size,
        client.header(SUITE_OPERATION_CONTEXT_HEADER, operation),
        async move { target(&check_pool, &check_request).await.map(|_| ()) },
    )
    .await
}

/// 使用已由节点选定的受信请求发送文件，上传结束前再次核对目标实例。
async fn upload_file(
    pool: &DbPool,
    request: &CreateTrafficImport,
    size: u64,
    client: reqwest::RequestBuilder,
    verify_target: impl std::future::Future<Output = ApiResult<()>> + Send + 'static,
) -> ApiResult<String> {
    let _reservation = crate::services::file_path_coordinator::reserve(
        pool,
        vec![files::normalize_absolute_path(&request.path)?],
        None,
    )
    .await?;
    let detail = source(pool, request).await?;
    let path = files::normalize_absolute_path(&request.path)?;
    let file = tokio::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&path)
        .await
        .map_err(|e| files::map_io_error(e, "open capture"))?;
    let opened = file.metadata().await?;
    if !opened.is_file() || files::revision(&opened) != request.revision || opened.len() != size {
        return Err(ApiError::conflict(
            ErrorCode::FileChanged,
            "Capture file changed",
        ));
    }
    let source_pool = pool.clone();
    let source_request = request.clone();
    let reader = tokio_util::io::ReaderStream::with_capacity(file, 128 * 1024);
    upload_stream(
        pool,
        &request.task_id,
        size,
        client,
        &detail.summary.name,
        Body::from_stream(reader),
        async move {
            source(&source_pool, &source_request).await?;
            verify_target.await
        },
    )
    .await
}

/// 两种来源共用有界流、进度、提交边界和回执检查。
async fn upload_stream(
    pool: &DbPool,
    task_id: &str,
    size: u64,
    client: reqwest::RequestBuilder,
    name: &str,
    body: Body,
    verify_target: impl std::future::Future<Output = ApiResult<()>> + Send + 'static,
) -> ApiResult<String> {
    let boundary = format!("veydeck-{}", Uuid::now_v7());
    let filename = name.replace(['\r', '\n', '"', '\\'], "_");
    let start = Bytes::from(format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
    ));
    let end = Bytes::from(format!("\r\n--{boundary}--\r\n"));
    let reader = body.into_data_stream();
    let tracker = pool.clone();
    let id = task_id.to_owned();
    let chunks = futures_util::stream::try_unfold(
        (reader, 0u64, tracker, id),
        |(mut reader, sent, pool, id)| async move {
            let Some(chunk) = reader.next().await else {
                return Ok::<_, io::Error>(None);
            };
            let chunk = chunk.map_err(io::Error::other)?;
            let next = sent + chunk.len() as u64;
            if next / (1024 * 1024) != sent / (1024 * 1024) {
                progress(&pool, &id, next, false)
                    .await
                    .map_err(io::Error::other)?;
            }
            Ok(Some((chunk, (reader, next, pool, id))))
        },
    );
    let verify_pool = pool.clone();
    let commit_id = task_id.to_owned();
    let body = capture_multipart_body(Body::from_stream(chunks), size, start, end, async move {
        verify_target.await?;
        progress(&verify_pool, &commit_id, size, true).await
    });
    let response = client
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={boundary}"),
        )
        .timeout(Duration::from_secs(600))
        .body(reqwest::Body::wrap_stream(body.into_data_stream()))
        .send()
        .await
        .map_err(|_| ApiError::validation("Traffic import interrupted; check source and target"))?;
    let import_id = read_result(response).await?;
    // 目标若未读完整个请求就提前返回成功，不得把未校验的传输标成完成。
    if !suite_imports::committing(pool, task_id).await? {
        return Err(ApiError::validation(
            "Import response received before commit",
        ));
    }
    Ok(import_id)
}

/// 仅接受有界的 JSON 响应，禁止将上游错误页或入口信息透传给客户端。
async fn read_result(mut response: reqwest::Response) -> ApiResult<String> {
    if !response.status().is_success() {
        return Err(ApiError::validation(format!(
            "Traffic analysis rejected import (HTTP {})",
            response.status().as_u16()
        )));
    }
    let mut payload = Vec::new();
    while let Some(bytes) = response
        .chunk()
        .await
        .map_err(|_| entry_tls::unavailable())?
    {
        if payload.len() + bytes.len() > 64 * 1024 {
            return Err(ApiError::validation("Invalid import response"));
        }
        payload.extend_from_slice(&bytes);
    }
    serde_json::from_slice::<serde_json::Value>(&payload)
        .ok()
        .and_then(|v| v.get("id")?.as_str().map(str::to_owned))
        .filter(|id| !id.trim().is_empty() && id.len() <= 128)
        .ok_or_else(|| ApiError::validation("Missing capture import ID"))
}

/// 检查普通文件、可读权限、扩展名及套件上传大小上限。
fn validate_capture(detail: &FileEntryDetail) -> ApiResult<()> {
    let entry = &detail.summary;
    let extension = std::path::Path::new(&entry.name)
        .extension()
        .and_then(|value| value.to_str());
    if entry.kind != FileEntryKind::File
        || !extension.is_some_and(|value| {
            value.eq_ignore_ascii_case("pcap") || value.eq_ignore_ascii_case("pcapng")
        })
    {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::FileTypeUnsupported,
            "Only regular .pcap and .pcapng files can be sent",
        ));
    }
    if !entry.capabilities.can_read {
        return Err(ApiError::forbidden(
            ErrorCode::FilePermissionDenied,
            "File is not readable",
        ));
    }
    if entry.size_bytes.is_none_or(|size| size > MAX_CAPTURE_BYTES) {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            ErrorCode::ValidationFailed,
            "Traffic analysis accepts files up to 512 MiB",
        )
        .with_message_key("fileBrowser.trafficCaptureTooLarge"));
    }
    Ok(())
}

/// 流式传输时检查实际长度，验证成功后才允许套件收到完整表单。
fn capture_multipart_body(
    source: Body,
    size: u64,
    start: Bytes,
    end: Bytes,
    verify: impl std::future::Future<Output = ApiResult<()>> + Send + 'static,
) -> Body {
    let chunks = futures_util::stream::try_unfold(
        (source.into_data_stream(), 0_u64, Some(verify), end),
        move |(mut stream, received, verify, end)| async move {
            let Some(verify) = verify else {
                return Ok(None);
            };
            if let Some(chunk) = stream.next().await {
                let chunk = chunk.map_err(io::Error::other)?;
                let total = received + chunk.len() as u64;
                if total > size || total > MAX_CAPTURE_BYTES {
                    return Err(io::Error::other("Capture file exceeded expected size"));
                }
                return Ok(Some((chunk, (stream, total, Some(verify), end))));
            }
            if received != size {
                return Err(io::Error::other("Capture file was truncated"));
            }
            verify
                .await
                .map_err(|error| io::Error::other(error.to_string()))?;
            Ok(Some((end, (stream, received, None, Bytes::new()))))
        },
    );
    Body::from_stream(futures_util::stream::once(async { Ok::<_, io::Error>(start) }).chain(chunks))
}

#[cfg(test)]
mod tests;
