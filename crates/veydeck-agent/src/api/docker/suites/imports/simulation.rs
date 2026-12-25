//! 协议仿真成品仅经同节点受信 HTTPS 入口传送，主控和浏览器均不接触文件内容。
use super::*;
use std::collections::HashMap;
use veydeck_contracts::files::{CaptureEndpoints, CaptureImport, CaptureLookup};

const SOURCE: &str = "veydeck.protocol-simulation";
const SOURCE_HEADER: &str = "x-veydeck-source-instance";

/// 外部标识只允许规范 UUID，避免混入任意路径。
fn validate_id(value: &str) -> ApiResult<()> {
    if Uuid::parse_str(value).is_ok_and(|v| v.to_string() == value) {
        Ok(())
    } else {
        Err(ApiError::validation("Invalid capture identity"))
    }
}

/// 每次访问重新核对安装身份，升级或重装时绝不切换到新的同名服务。
async fn request(
    state: &Arc<AppState>,
    pair: &CaptureEndpoints,
    source: bool,
    method: Method,
    path: &str,
) -> ApiResult<reqwest::RequestBuilder> {
    let (project, instance, suite) = if source {
        (&pair.source_project, &pair.source_instance_id, SOURCE)
    } else {
        (&pair.target_project, &pair.target_instance_id, SUITE_ID)
    };
    let metadata = endpoint(&state.metadata_db, project, instance, suite).await?;
    let entry = metadata
        .app_entries
        .iter()
        .find(|item| item.id == "main" && item.entry_type == "proxied_web")
        .ok_or_else(entry_tls::unavailable)?;
    Ok(entry_tls::request(state, &metadata, entry, method, path)
        .await?
        .timeout(Duration::from_secs(10)))
}

/// 成品是否存在以目标库查询结果为准，不使用历史任务回执推断。
async fn lookup(
    state: &Arc<AppState>,
    pair: &CaptureEndpoints,
    ids: &[String],
) -> ApiResult<HashMap<String, String>> {
    if ids.len() > 256 {
        return Err(ApiError::validation("Too many capture IDs"));
    }
    for id in ids {
        validate_id(id)?;
    }
    let mut response = request(
        state,
        pair,
        false,
        Method::POST,
        "/api/pcaps/sources/lookup",
    )
    .await?
    .header(SOURCE_HEADER, &pair.source_instance_id)
    .json(ids)
    .send()
    .await
    .map_err(|_| entry_tls::unavailable())?;
    if !response.status().is_success() {
        return Err(entry_tls::unavailable());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| entry_tls::unavailable())?
    {
        if bytes.len() + chunk.len() > 65536 {
            return Err(entry_tls::unavailable());
        }
        bytes.extend_from_slice(&chunk);
    }
    let found: HashMap<String, String> =
        serde_json::from_slice(&bytes).map_err(|_| entry_tls::unavailable())?;
    for (id, value) in &found {
        if !ids.contains(id) {
            return Err(entry_tls::unavailable());
        }
        validate_id(value)?;
    }
    Ok(found)
}

/// 只接受主控核实来源后发出的批量检查。
pub(crate) async fn lookup_captures(
    State(state): State<Arc<AppState>>,
    context: DockerOperationContext,
    Json(input): Json<CaptureLookup>,
) -> ApiResult<Response> {
    owner(&context)?;
    let pair = &input.endpoints;
    endpoint(
        &state.metadata_db,
        &pair.source_project,
        &pair.source_instance_id,
        SOURCE,
    )
    .await?;
    let found = lookup(&state, pair, &input.artifacts).await?;
    Ok(ApiResponse::success_with_raw("Capture lookup", Some(found)).into_response())
}

/// 先持久化任务，随后在独立工作线程获取成品租约和执行传输。
pub(crate) async fn create_capture(
    State(state): State<Arc<AppState>>,
    context: DockerOperationContext,
    Json(input): Json<CaptureImport>,
) -> ApiResult<Response> {
    let actor = owner(&context)?;
    validate_id(&input.task_id)?;
    validate_id(&input.artifact_id)?;
    validate_id(&input.endpoints.source_instance_id)?;
    validate_id(&input.endpoints.target_instance_id)?;
    endpoint(
        &state.metadata_db,
        &input.endpoints.target_project,
        &input.endpoints.target_instance_id,
        SUITE_ID,
    )
    .await?;
    let task = tokio::spawn(async move {
        let (mut task, inserted) =
            suite_imports::enqueue_capture(&state.metadata_db, actor, &input).await?;
        if inserted {
            let id = input.task_id.clone();
            let (size, name) = match claim(&state, &input).await {
                Ok(info) => info,
                Err(error) => {
                    let _ = access(&state, &input, Method::DELETE).await;
                    finish(&state.metadata_db, &id, Err(error)).await?;
                    return get(&state.metadata_db, actor, &id).await;
                }
            };
            if let Err(error) =
                suite_imports::set_capture_metadata(&state.metadata_db, &id, size, &name).await
            {
                let _ = access(&state, &input, Method::DELETE).await;
                finish(&state.metadata_db, &id, Err(error)).await?;
                return get(&state.metadata_db, actor, &id).await;
            }
            task.total_bytes = size;
            task.path = name.clone();
            tokio::spawn(run_capture(state, context, input, size, name));
        }
        Ok(task)
    })
    .await
    .map_err(|_| ApiError::internal("Import submission interrupted"))??;
    Ok((
        StatusCode::ACCEPTED,
        ApiResponse::success_with_raw("Capture accepted", Some(task)),
    )
        .into_response())
}

/// 读取和释放都使用相同的任务标识，过期的释放请求不会影响新租约。
async fn access(
    state: &Arc<AppState>,
    input: &CaptureImport,
    method: Method,
) -> ApiResult<reqwest::Response> {
    let timeout = if method == Method::GET { 600 } else { 10 };
    let response = request(
        state,
        &input.endpoints,
        true,
        method,
        &format!("/api/pcap-artifacts/{}", input.artifact_id),
    )
    .await?
    .header("x-veydeck-import-task", &input.task_id)
    .timeout(Duration::from_secs(timeout))
    .send()
    .await
    .map_err(|_| entry_tls::unavailable())?;
    match response.status() {
        StatusCode::OK | StatusCode::NO_CONTENT => Ok(response),
        StatusCode::CONFLICT => Err(ApiError::validation("Capture import in progress")),
        _ => Err(ApiError::validation("Source capture is unavailable")),
    }
}

/// 校验来源报告的实际长度，拒绝空包和超出限制的成品。
async fn claim(state: &Arc<AppState>, input: &CaptureImport) -> ApiResult<(u64, String)> {
    let response = access(state, input, Method::POST).await?;
    let size = response
        .headers()
        .get("x-veydeck-capture-size")
        .and_then(|h| h.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|n| *n > 24 && *n <= MAX_CAPTURE_BYTES);
    let name = response
        .headers()
        .get("x-veydeck-capture-name")
        .and_then(|h| h.to_str().ok())
        .filter(|name| {
            name.len() <= 128
                && name.ends_with(".pcap")
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_'))
        })
        .ok_or_else(|| ApiError::validation("Invalid capture name"))?;
    Ok((
        size.ok_or_else(|| ApiError::validation("Invalid capture size"))?,
        name.to_owned(),
    ))
}

/// 排队和传输期间续租，提交边界之后只等待目标确认。
async fn run_capture(
    state: Arc<AppState>,
    context: DockerOperationContext,
    input: CaptureImport,
    size: u64,
    name: String,
) {
    let pool = &state.metadata_db;
    let worker = async {
        let _slot = SLOTS
            .acquire()
            .await
            .map_err(|_| entry_tls::unavailable())?;
        begin(pool, &input.task_id).await?;
        let pair = &input.endpoints;
        let found = lookup(&state, pair, std::slice::from_ref(&input.artifact_id)).await?;
        if let Some(id) = found.get(&input.artifact_id) {
            progress(pool, &input.task_id, size, true).await?;
            return Ok(id.clone());
        }
        let source = access(&state, &input, Method::GET).await?;
        if source.content_length() != Some(size) {
            return Err(ApiError::validation("Capture size changed"));
        }
        let operation =
            issue_operation_context(pool, SUITE_ID, &pair.target_instance_id, &context).await?;
        let destination = request(
            &state,
            pair,
            false,
            Method::POST,
            "/api/pcaps/from-simulation",
        )
        .await?
        .header(SOURCE_HEADER, &pair.source_instance_id)
        .header("x-veydeck-source-artifact", &input.artifact_id)
        .header(SUITE_OPERATION_CONTEXT_HEADER, operation);
        let check_pool = pool.clone();
        let verify = pair.clone();
        upload_stream(
            pool,
            &input.task_id,
            size,
            destination,
            &name,
            Body::from_stream(source.bytes_stream()),
            async move {
                endpoint(
                    &check_pool,
                    &verify.target_project,
                    &verify.target_instance_id,
                    SUITE_ID,
                )
                .await
                .map(|_| ())
            },
        )
        .await
    };
    let monitor = async {
        let mut renewal = tokio::time::Instant::now();
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            if suite_imports::cancelled(pool, &input.task_id).await? {
                return Err(ApiError::validation("Import cancelled"));
            }
            if renewal.elapsed() >= Duration::from_secs(30)
                && !suite_imports::committing(pool, &input.task_id).await?
            {
                if claim(&state, &input).await?.0 != size {
                    return Err(ApiError::validation("Capture changed"));
                }
                renewal = tokio::time::Instant::now();
            }
        }
    };
    let result = tokio::select! {r=worker=>r,r=monitor=>r};
    let _ = access(&state, &input, Method::DELETE).await;
    if let Err(error) = finish(pool, &input.task_id, result).await {
        tracing::error!(%error,"Failed to finish capture import");
    }
}
