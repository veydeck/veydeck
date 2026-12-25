//! 节点运行时客户端模型：封装 veydeck 到节点执行面的 HTTP/WS 通信。

use crate::models::node_sessions::{AgentCommandTransport, resolve_active_command_access};
use crate::services::node_connection::Permit;
use crate::services::node_connection::{self, Group};
use crate::state::DbPool;
use crate::types::{AgentClientError, ApiError, ApiResult, agent_socket_path};
use axum::{
    body::Body,
    http::{HeaderMap, header},
    response::Response,
};
use futures_util::{SinkExt, TryStreamExt};
use reqwest::{Client, Method, RequestBuilder, StatusCode};
use reqwest_websocket::RequestBuilderExt;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use tokio_stream::StreamExt;
use veydeck_contracts::api::{ApiResponse as ContractApiResponse, ErrorCode};
use veydeck_transport::{BusinessSocket, Channel};

const PROXY_CONNECT_TIMEOUT_SECS: u64 = 3;
const PROXY_REQUEST_TIMEOUT_SECS: u64 = 20;
const PROXY_LONG_RUNNING_REQUEST_TIMEOUT_SECS: u64 = 600;
const PROXY_FILE_STREAM_TIMEOUT_SECS: u64 = 24 * 60 * 60;

#[derive(Debug, Deserialize)]
struct RuntimeErrorResponse {
    success: bool,
    message: String,
    data: Option<Value>,
    #[serde(rename = "errorCode")]
    error_code: Option<Value>,
}

/// Agent 返回的结构化业务错误，保留错误码与可公开的消息。
#[derive(Debug)]
pub struct RuntimeApiError {
    pub status: u16,
    pub error_code: Option<ErrorCode>,
    pub message: String,
    detail: String,
}

impl std::fmt::Display for RuntimeApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "runtime api error: status={}; message={}; detail={}",
            self.status, self.message, self.detail
        )
    }
}

impl std::error::Error for RuntimeApiError {}

/// 封装与节点运行时的 HTTP/WS 通讯与认证。
#[derive(Debug, Clone)]
pub struct NodeRuntimeClient {
    client: Client,
    group: Option<Arc<Group>>,
    base_url: String,
    ws_base_url: String,
    command_credential: Option<String>,
}

/// Master 向 Agent 发起变更请求时注入的可信操作者上下文。
#[derive(Debug, Clone)]
pub struct AgentOperationContext {
    pub actor_user_id: i64,
    pub actor_name: String,
    pub client_ip: String,
    pub trace_id: String,
}

impl NodeRuntimeClient {
    /// 根据节点和活跃会话选择本机命令套接字或反向连接组。
    pub async fn from_node_route(pool: &DbPool, node_id: Option<&str>) -> ApiResult<Self> {
        let target = node_id.unwrap_or("local");
        let access = resolve_active_command_access(pool, target)
            .await
            .map_err(|err| ApiError::Internal(err.to_string()))?
            .ok_or(AgentClientError::NotFound)?;
        match access.transport {
            AgentCommandTransport::Uds => Self::from_uds(Some(access.credential)),
            AgentCommandTransport::Reverse => {
                let group = node_connection::lookup(&access.session.session_id)
                    .ok_or(AgentClientError::Refused)?;
                static BUILDER: LazyLock<Client> = LazyLock::new(Client::new);
                Ok(Self {
                    client: BUILDER.clone(),
                    group: Some(group),
                    base_url: "https://agent".into(),
                    ws_base_url: String::new(),
                    command_credential: Some(access.credential),
                })
            }
        }
        .map_err(|err| ApiError::Internal(err.to_string()))
    }

    fn from_uds(command_credential: Option<String>) -> anyhow::Result<Self> {
        let socket_path = agent_socket_path();
        if !socket_path.exists() {
            return Err(anyhow::anyhow!(
                "agent unix socket not found: {}",
                socket_path.display()
            ));
        }
        let client = Client::builder()
            .unix_socket(socket_path)
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(PROXY_CONNECT_TIMEOUT_SECS))
            .timeout(Duration::from_secs(PROXY_REQUEST_TIMEOUT_SECS))
            .no_proxy()
            .build()?;
        Ok(Self {
            client,
            group: None,
            base_url: "http://local".to_string(),
            ws_base_url: "ws://local".to_string(),
            command_credential,
        })
    }

    /// 上传镜像时沿用同一请求分类，不向业务层暴露底层客户端。
    pub fn multipart_post(&self, path: &str) -> RequestBuilder {
        self.client.post(self.build_uri(path))
    }

    /// 反向通道使用 HTTP/2，剔除只能由本跳设置的字段。
    async fn dispatch(
        &self,
        kind: Channel,
        mut request: axum::http::Request<reqwest::Body>,
    ) -> Result<(axum::http::Response<hyper::body::Incoming>, Permit), AgentClientError> {
        let group = self.group.as_ref().ok_or(AgentClientError::Refused)?;
        let permit = group.acquire(kind).await?;
        let mut tx = group.channel(kind).await?;
        *request.version_mut() = axum::http::Version::HTTP_2;
        for name in [
            "host",
            "connection",
            "upgrade",
            "transfer-encoding",
            "keep-alive",
            "proxy-connection",
            "te",
        ] {
            request.headers_mut().remove(name);
        }
        tx.ready().await.map_err(|_| AgentClientError::Refused)?;
        tx.send_request(request)
            .await
            .map(|response| (response, permit))
            .map_err(|e| AgentClientError::Other(e.to_string()))
    }

    /// 本地经 UDS，远端只构造请求体，由会话内的 HTTP/2 发送器执行。
    pub async fn execute(
        &self,
        builder: RequestBuilder,
    ) -> Result<reqwest::Response, AgentClientError> {
        if self.group.is_none() {
            return Ok(builder.send().await?);
        }
        let req = builder.build()?;
        let path = req.url().path();
        let kind = if is_file_content_stream(path) {
            Channel::Bulk
        } else if is_suite_progress_stream(path) {
            Channel::Interactive
        } else {
            Channel::Control
        };
        let timeout = req
            .timeout()
            .copied()
            .unwrap_or(Duration::from_secs(PROXY_REQUEST_TIMEOUT_SECS));
        let deadline = tokio::time::Instant::now() + timeout;
        let (response, permit) =
            tokio::time::timeout_at(deadline, self.dispatch(kind, req.try_into()?))
                .await
                .map_err(|_| AgentClientError::Timeout)??;
        let (parts, body) = response.into_parts();
        let stream = Body::new(body).into_data_stream();
        let stream = futures_util::stream::try_unfold(
            (stream, permit),
            move |(mut stream, permit)| async move {
                match tokio::time::timeout_at(deadline, stream.next()).await {
                    Ok(Some(Ok(bytes))) => Ok(Some((bytes, (stream, permit)))),
                    Ok(Some(Err(err))) => Err(std::io::Error::other(err)),
                    Ok(None) => Ok(None),
                    Err(_) => Err(std::io::ErrorKind::TimedOut.into()),
                }
            },
        );
        Ok(axum::http::Response::from_parts(parts, reqwest::Body::wrap_stream(stream)).into())
    }

    /// 签发短时票据前先完成交互通道建连。
    pub async fn prepare_interactive(&self) -> ApiResult<()> {
        if let Some(group) = &self.group {
            group.channel(Channel::Interactive).await?;
        }
        Ok(())
    }

    /// 限定在当前节点的业务路径，返回拒绝响应供终端映射错误。
    pub async fn websocket(
        &self,
        path: &str,
        headers: HeaderMap,
    ) -> anyhow::Result<SocketResponse> {
        if self.group.is_none() {
            let req = self.authorize(self.client.get(self.build_ws_uri(path)).headers(headers));
            return Ok(SocketResponse::Local(req.upgrade().send().await?));
        }
        let req = self
            .authorize(
                self.client
                    .request(Method::CONNECT, self.build_uri(path))
                    .headers(headers),
            )
            .header("sec-websocket-version", "13")
            .build()?;
        let mut req: axum::http::Request<reqwest::Body> = req.try_into()?;
        req.extensions_mut()
            .insert(hyper::ext::Protocol::from_static("websocket"));
        let response = tokio::time::timeout(
            Duration::from_secs(12),
            self.dispatch(Channel::Interactive, req),
        )
        .await??;
        Ok(SocketResponse::Remote(response))
    }

    fn authorize(&self, request: RequestBuilder) -> RequestBuilder {
        match self.command_credential.as_deref() {
            Some(credential) => request.bearer_auth(credential),
            None => request,
        }
    }

    /// 构造运行时 WebSocket URI。
    pub fn build_ws_uri(&self, path: &str) -> String {
        if path.starts_with('/') {
            format!("{}{}", self.ws_base_url, path)
        } else {
            format!("{}/{}", self.ws_base_url, path)
        }
    }

    /// 构造运行时 HTTP URI。
    pub fn build_uri(&self, path: &str) -> String {
        if path.starts_with('/') {
            format!("{}{}", self.base_url, path)
        } else {
            format!("{}/{}", self.base_url, path)
        }
    }

    /// 发起 GET 请求并解析 JSON 响应。
    pub async fn get_json<T: DeserializeOwned>(&self, path: &str) -> anyhow::Result<T> {
        let url = self.build_uri(path);
        let resp = self.execute(self.authorize(self.client.get(url))).await?;
        decode_json_response(resp).await
    }

    /// 发起 POST 请求并解析 JSON 响应。
    pub async fn post_json<T: DeserializeOwned, B: Serialize>(
        &self,
        path: &str,
        payload: &B,
    ) -> anyhow::Result<T> {
        let url = self.build_uri(path);
        let mut request = self.authorize(self.client.post(url)).json(payload);
        if is_long_running_request(path) {
            request = request.timeout(long_running_request_timeout(path));
        }
        let resp = self.execute(request).await?;
        decode_json_response(resp).await
    }

    /// 携带可信操作者上下文发起 POST 请求。
    pub async fn post_json_with_operation_context<T: DeserializeOwned, B: Serialize>(
        &self,
        path: &str,
        payload: &B,
        context: &AgentOperationContext,
    ) -> anyhow::Result<T> {
        let url = self.build_uri(path);
        let mut request = apply_operation_context(
            self.authorize(self.client.post(url)),
            "user",
            Some(context.actor_user_id),
            &context.actor_name,
            Some(&context.client_ip),
            &context.trace_id,
        )
        .json(payload);
        if is_long_running_request(path) {
            request = request.timeout(long_running_request_timeout(path));
        }
        let response = self.execute(request).await?;
        decode_json_response(response).await
    }

    /// 为后台任务请求注入可信系统操作上下文。
    pub fn with_system_operation_context(
        &self,
        request: RequestBuilder,
        source: &str,
        trace_id: &str,
    ) -> RequestBuilder {
        apply_operation_context(
            self.authorize(request),
            "system",
            None,
            source,
            None,
            trace_id,
        )
    }

    /// 携带可信系统操作上下文发起 POST 请求。
    pub async fn post_json_with_system_context<T: DeserializeOwned, B: Serialize>(
        &self,
        path: &str,
        payload: &B,
        source: &str,
        trace_id: &str,
    ) -> anyhow::Result<T> {
        let url = self.build_uri(path);
        let mut request = self
            .with_system_operation_context(self.client.post(url), source, trace_id)
            .json(payload);
        if is_long_running_request(path) {
            request = request.timeout(long_running_request_timeout(path));
        }
        let response = self.execute(request).await?;
        decode_json_response(response).await
    }

    /// 携带可信系统操作上下文发起 DELETE 请求。
    pub async fn delete_json_with_system_context<T: DeserializeOwned>(
        &self,
        path: &str,
        source: &str,
        trace_id: &str,
    ) -> anyhow::Result<T> {
        let url = self.build_uri(path);
        let response = self
            .execute(self.with_system_operation_context(self.client.delete(url), source, trace_id))
            .await?;
        decode_json_response(response).await
    }

    /// 发起 PUT 请求并解析 JSON 响应。
    pub async fn put_json<T: DeserializeOwned, B: Serialize>(
        &self,
        path: &str,
        payload: &B,
    ) -> anyhow::Result<T> {
        let url = self.build_uri(path);
        let resp = self
            .execute(self.authorize(self.client.put(url)).json(payload))
            .await?;
        decode_json_response(resp).await
    }

    /// 发起 DELETE 请求并解析 JSON 响应。
    pub async fn delete_json<T: DeserializeOwned>(&self, path: &str) -> anyhow::Result<T> {
        let url = self.build_uri(path);
        let resp = self
            .execute(self.authorize(self.client.delete(url)))
            .await?;
        decode_json_response(resp).await
    }

    /// 读取领域接口并保留 Agent 返回的 HTTP 状态与稳定错误码。
    pub async fn get_domain<T: DeserializeOwned>(&self, path: &str) -> ApiResult<T> {
        let response = self
            .execute(self.authorize(self.client.get(self.build_uri(path))))
            .await?;
        decode_domain_response(path, response).await
    }

    /// 读取由 Agent 按提交人隔离的资源，身份仅来自主控会话。
    pub async fn get_domain_with_operation_context<T: DeserializeOwned>(
        &self,
        path: &str,
        context: &AgentOperationContext,
    ) -> ApiResult<T> {
        let request = apply_operation_context(
            self.authorize(self.client.get(self.build_uri(path))),
            "user",
            Some(context.actor_user_id),
            &context.actor_name,
            Some(&context.client_ip),
            &context.trace_id,
        );
        decode_domain_response(path, self.execute(request).await?).await
    }

    /// 携带可信用户上下文更新领域资源。
    pub async fn put_domain_with_operation_context<T: DeserializeOwned, B: Serialize>(
        &self,
        path: &str,
        payload: &B,
        context: &AgentOperationContext,
    ) -> ApiResult<T> {
        let response = self
            .execute(
                apply_operation_context(
                    self.authorize(self.client.put(self.build_uri(path))),
                    "user",
                    Some(context.actor_user_id),
                    &context.actor_name,
                    Some(&context.client_ip),
                    &context.trace_id,
                )
                .json(payload),
            )
            .await?;
        decode_domain_response(path, response).await
    }

    /// 携带可信用户上下文创建领域资源或后台任务。
    pub async fn post_domain_with_operation_context<T: DeserializeOwned, B: Serialize>(
        &self,
        path: &str,
        payload: &B,
        context: &AgentOperationContext,
    ) -> ApiResult<T> {
        let response = self
            .execute(
                apply_operation_context(
                    self.authorize(self.client.post(self.build_uri(path))),
                    "user",
                    Some(context.actor_user_id),
                    &context.actor_name,
                    Some(&context.client_ip),
                    &context.trace_id,
                )
                .json(payload),
            )
            .await?;
        decode_domain_response(path, response).await
    }

    /// 携带可信用户上下文转发文件分块或下载流。
    pub async fn forward_streaming_with_operation_context(
        &self,
        method: Method,
        path: &str,
        mut headers: HeaderMap,
        body: Body,
        context: &AgentOperationContext,
    ) -> ApiResult<Response> {
        for name in [
            "x-veydeck-actor-kind",
            "x-veydeck-actor-user-id",
            "x-veydeck-actor-name",
            "x-veydeck-client-ip",
            "x-veydeck-trace-id",
        ] {
            headers.remove(name);
        }
        headers.insert(
            "x-veydeck-actor-kind",
            header::HeaderValue::from_static("user"),
        );
        if let Ok(value) = header::HeaderValue::from_str(&context.actor_user_id.to_string()) {
            headers.insert("x-veydeck-actor-user-id", value);
        }
        for (name, value) in [
            ("x-veydeck-actor-name", context.actor_name.as_str()),
            ("x-veydeck-client-ip", context.client_ip.as_str()),
            ("x-veydeck-trace-id", context.trace_id.as_str()),
        ] {
            if let Ok(value) = header::HeaderValue::from_str(value) {
                headers.insert(name, value);
            }
        }
        self.forward_streaming(method, path, headers, body).await
    }

    /// 携带可信用户上下文删除领域资源。
    pub async fn delete_domain_with_operation_context<T: DeserializeOwned>(
        &self,
        path: &str,
        context: &AgentOperationContext,
    ) -> ApiResult<T> {
        let response = self
            .execute(apply_operation_context(
                self.authorize(self.client.delete(self.build_uri(path))),
                "user",
                Some(context.actor_user_id),
                &context.actor_name,
                Some(&context.client_ip),
                &context.trace_id,
            ))
            .await?;
        decode_domain_response(path, response).await
    }

    /// 通用请求转发
    pub async fn forward_streaming(
        &self,
        method: Method,
        uri_path: &str,
        headers: HeaderMap,
        body: Body,
    ) -> ApiResult<Response> {
        let url = self.build_uri(uri_path);

        let reqwest_stream = body
            .into_data_stream()
            .map(|chunk| chunk.map_err(std::io::Error::other));

        let reqwest_body = reqwest::Body::wrap_stream(reqwest_stream);

        let mut req_builder = self
            .authorize(self.client.request(method, url))
            .headers(headers)
            .body(reqwest_body);

        if is_file_content_stream(uri_path) {
            req_builder = req_builder.timeout(Duration::from_secs(PROXY_FILE_STREAM_TIMEOUT_SECS));
        } else if is_long_running_request(uri_path) {
            req_builder = req_builder.timeout(long_running_request_timeout(uri_path));
        }

        let result = self.execute(req_builder).await;
        let resp = match result {
            Ok(resp) => resp,
            Err(err) => {
                tracing::debug!(error=%err,"Node request failed");
                return Err(err.into());
            }
        };

        reqwest_response_to_axum(resp).await
    }
}

/// 握手成功条件分别对应 HTTP/1.1 的 101 和 RFC 8441 的 200。
pub enum SocketResponse {
    Local(reqwest_websocket::UpgradeResponse),
    Remote((axum::http::Response<hyper::body::Incoming>, Permit)),
}
impl SocketResponse {
    pub fn accepted(&self) -> bool {
        match self {
            Self::Local(r) => r.status() == StatusCode::SWITCHING_PROTOCOLS,
            Self::Remote((r, _)) => r.status() == StatusCode::OK,
        }
    }
    pub fn into_inner(self) -> reqwest::Response {
        match self {
            Self::Local(r) => r.into_inner(),
            Self::Remote((r, _)) => r
                .map(|b| reqwest::Body::wrap_stream(Body::new(b).into_data_stream()))
                .into(),
        }
    }
    pub async fn into_websocket(self) -> anyhow::Result<BusinessSocket> {
        anyhow::ensure!(self.accepted(), "Agent rejected websocket");
        match self {
            Self::Local(r) => Ok(Box::new(
                r.into_websocket()
                    .await?
                    .sink_map_err(anyhow::Error::from)
                    .map_err(anyhow::Error::from),
            )),
            Self::Remote((r, permit)) => {
                Ok(veydeck_transport::extended_socket(hyper::upgrade::on(r).await?, permit).await)
            }
        }
    }
}
async fn decode_domain_response<T: DeserializeOwned>(
    path: &str,
    response: reqwest::Response,
) -> ApiResult<T> {
    let status = response.status();
    let body = response.text().await.map_err(AgentClientError::from)?;
    decode_domain_body(path, status, &body)
}

/// 解析 Agent 领域响应；失败 envelope 不按成功领域 DTO 反序列化。
fn decode_domain_body<T: DeserializeOwned>(
    path: &str,
    status: StatusCode,
    body: &str,
) -> ApiResult<T> {
    let payload = serde_json::from_str::<ContractApiResponse<Value>>(body).map_err(|error| {
        ApiError::bad_gateway(ErrorCode::AgentRequestFailed, "invalid Agent response")
            .with_detail(format!("{path}: {error}"))
    })?;
    if !status.is_success() || !payload.success {
        let status = axum::http::StatusCode::from_u16(status.as_u16())
            .unwrap_or(axum::http::StatusCode::BAD_GATEWAY);
        let mut error = ApiError::new(
            status,
            payload.error_code.unwrap_or(ErrorCode::AgentRequestFailed),
            payload.message,
        );
        if let Some(message_key) = payload.message_key {
            error = error.with_message_key(message_key);
        }
        return Err(error);
    }

    let data = payload
        .data
        .ok_or_else(|| ApiError::internal("Agent domain response is missing data"))?;
    serde_json::from_value(data).map_err(|error| {
        ApiError::bad_gateway(ErrorCode::AgentRequestFailed, "invalid Agent response")
            .with_detail(format!("{path}: {error}"))
    })
}

fn apply_operation_context(
    request: RequestBuilder,
    actor_kind: &str,
    actor_user_id: Option<i64>,
    actor_name: &str,
    client_ip: Option<&str>,
    trace_id: &str,
) -> RequestBuilder {
    let mut request = request
        .header("x-veydeck-actor-kind", actor_kind)
        .header("x-veydeck-actor-name", actor_name)
        .header("x-veydeck-trace-id", trace_id);
    if let Some(actor_user_id) = actor_user_id {
        request = request.header("x-veydeck-actor-user-id", actor_user_id);
    }
    match client_ip {
        Some(client_ip) => request.header("x-veydeck-client-ip", client_ip),
        None => request,
    }
}

/// 节点归档和解包时间取决于数据量，列表仍使用普通请求超时。
fn is_suite_backup_write(path: &str) -> bool {
    path.ends_with("/agent/docker/suites/backups")
        || (path.contains("/agent/docker/suites/backups/") && path.ends_with("/restore"))
}

/// Docker 安装和离线备份预留半小时及结果返回时间。
fn long_running_request_timeout(path: &str) -> Duration {
    if is_suite_backup_write(path)
        || path
            .split('?')
            .next()
            .is_some_and(|value| value.ends_with("/agent/docker/install"))
    {
        Duration::from_secs(1_810)
    } else {
        Duration::from_secs(PROXY_LONG_RUNNING_REQUEST_TIMEOUT_SECS)
    }
}

fn is_long_running_request(path: &str) -> bool {
    is_suite_backup_write(path)
        || path.contains("/agent/docker/install")
        || path.contains("/agent/docker/suites/install")
        || path.ends_with("/agent/docker/suites/upgrade-https")
        || (path.contains("/agent/docker/suite/") && path.ends_with("/enable-https"))
        || path.contains("/agent/docker/daemon/settings")
        || path.split('?').next().is_some_and(|value| {
            value.ends_with("/agent/docker/containers/actions")
                || value.ends_with("/agent/docker/images/prune")
                || value.ends_with("/agent/docker/containers/prune")
                || value.ends_with("/agent/docker/networks/prune")
                // 手动停止会等待套件从 Agent 领取文件并完成落盘。
                || is_suite_pcap_action(value, "stop")
        })
        || is_suite_progress_stream(path)
}

/// 限定为套件入口下单个实例的抓包操作，避免普通控制请求占用文件通道。
fn is_suite_pcap_action(path: &str, action: &str) -> bool {
    let Some((_, suite)) = path.split_once("/agent/docker/suite/") else {
        return false;
    };
    let Some((project, proxy)) = suite.split_once("/https/proxy/") else {
        return false;
    };
    let Some((entry, instance)) = proxy.split_once("/api/instances/") else {
        return false;
    };
    let Some((id, operation)) = instance.split_once("/pcap/") else {
        return false;
    };
    operation == action
        && [project, entry, id]
            .iter()
            .all(|part| !part.is_empty() && !part.contains('/'))
}

/// 文件上传分块和下载内容都包含客户端传输时间，统一使用文件流超时。
fn is_file_content_stream(path: &str) -> bool {
    path.split('?').next().is_some_and(|value| {
        (value.contains("/agent/files/transfer/")
            && (value.ends_with("/content") || value.ends_with("/chunk")))
            || value.ends_with("/agent/docker/images/load")
            || (value.contains("/agent/docker/suite/")
                && value.contains("/proxy/")
                && value.ends_with("/api/pcaps"))
            || is_suite_pcap_action(value, "download")
    })
}

fn is_suite_progress_stream(path: &str) -> bool {
    path.contains("/agent/docker/suite/")
        && path.contains("/proxy/")
        && path
            .split('?')
            .next()
            .is_some_and(|value| value.ends_with("/progress"))
}

async fn decode_json_response<T: DeserializeOwned>(resp: reqwest::Response) -> anyhow::Result<T> {
    let status = resp.status();
    let body = resp.text().await?;
    decode_json_body(status, &body)
}

fn decode_json_body<T: DeserializeOwned>(status: StatusCode, body: &str) -> anyhow::Result<T> {
    if let Ok(error_response) = serde_json::from_str::<RuntimeErrorResponse>(body)
        && !error_response.success
    {
        let detail = runtime_error_detail(&error_response);
        tracing::debug!(status = status.as_u16(), "Node request rejected");
        return Err(RuntimeApiError {
            status: status.as_u16(),
            error_code: error_response
                .error_code
                .and_then(|value| serde_json::from_value(value).ok()),
            message: error_response.message,
            detail,
        }
        .into());
    }

    if !status.is_success() {
        return Err(anyhow::anyhow!(
            "runtime api error: status={}; body={}",
            status.as_u16(),
            preview_body(body)
        ));
    }

    match serde_json::from_str::<T>(body) {
        Ok(data) => Ok(data),
        Err(err) => {
            let preview = preview_body(body);
            tracing::warn!(status = status.as_u16(), error = %err, "Invalid node response");
            Err(anyhow::anyhow!(
                "error decoding response body: {err}; status={}; body={preview}",
                status.as_u16()
            ))
        }
    }
}

fn runtime_error_detail(response: &RuntimeErrorResponse) -> String {
    if let Some(data) = &response.data {
        return match data {
            Value::String(value) => value.clone(),
            other => other.to_string(),
        };
    }
    if let Some(error_code) = &response.error_code {
        return match error_code {
            Value::String(value) => value.clone(),
            other => other.to_string(),
        };
    }
    "empty error detail".to_string()
}

fn preview_body(body: &str) -> String {
    const MAX_CHARS: usize = 2048;
    let mut preview: String = body.chars().take(MAX_CHARS).collect();
    if body.chars().count() > MAX_CHARS {
        preview.push_str("...[truncated]");
    }
    preview
}

async fn reqwest_response_to_axum(resp: reqwest::Response) -> ApiResult<Response> {
    let status = resp.status();
    let mut headers = resp.headers().clone();
    dedupe_response_headers(&mut headers);

    let stream = resp
        .bytes_stream()
        .map(|chunk| chunk.map_err(std::io::Error::other));

    let body = Body::from_stream(stream);

    let mut axum_resp = Response::builder().status(status).body(body)?;

    *axum_resp.headers_mut() = headers;

    Ok(axum_resp)
}

fn dedupe_response_headers(headers: &mut HeaderMap) {
    dedupe_vary(headers);

    const MERGE_HEADERS: &[header::HeaderName] = &[
        header::ACCEPT,
        header::ACCEPT_ENCODING,
        header::ACCEPT_LANGUAGE,
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        header::ACCESS_CONTROL_ALLOW_METHODS,
    ];

    for name in MERGE_HEADERS {
        if headers.get(name).is_none() {
            continue;
        }
        let values = headers.get_all(name);
        let mut tokens = std::collections::BTreeSet::new();
        for value in values.iter() {
            if let Ok(text) = value.to_str() {
                for token in text.split(',') {
                    let trimmed = token.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    tokens.insert(trimmed.to_string());
                }
            }
        }
        headers.remove(name);
        if !tokens.is_empty()
            && let Ok(value) =
                header::HeaderValue::from_str(&tokens.into_iter().collect::<Vec<_>>().join(", "))
        {
            headers.insert(name, value);
        }
    }
}

fn dedupe_vary(headers: &mut HeaderMap) {
    if headers.get(header::VARY).is_none() {
        return;
    }
    let values = headers.get_all(header::VARY);

    let mut tokens = std::collections::BTreeSet::new();
    let mut has_wildcard = false;
    for value in values.iter() {
        if let Ok(text) = value.to_str() {
            for token in text.split(',') {
                let trimmed = token.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if trimmed == "*" {
                    has_wildcard = true;
                    tokens.clear();
                    break;
                }
                tokens.insert(trimmed.to_string());
            }
        }
        if has_wildcard {
            break;
        }
    }

    headers.remove(header::VARY);
    if has_wildcard {
        headers.insert(header::VARY, header::HeaderValue::from_static("*"));
        return;
    }
    if !tokens.is_empty()
        && let Ok(value) =
            header::HeaderValue::from_str(&tokens.into_iter().collect::<Vec<_>>().join(", "))
    {
        headers.insert(header::VARY, value);
    }
}

#[cfg(test)]
mod tests {
    use super::{
        NodeRuntimeClient, PROXY_LONG_RUNNING_REQUEST_TIMEOUT_SECS, StatusCode,
        apply_operation_context, decode_domain_body, decode_json_body, is_file_content_stream,
        is_long_running_request, long_running_request_timeout,
    };
    use crate::models::node_identities::{NodeIdentityRecord, insert_node_identity};
    use crate::models::node_sessions::{NodeSessionRecord, insert_node_session};
    use crate::models::nodes::{NewNodeRecord, insert_node};
    use crate::test_support::setup_test_db;
    use chrono::{Duration, Utc};
    use serde_json::Value;
    use uuid::Uuid;
    use veydeck_contracts::api::ErrorCode;

    #[test]
    fn system_operation_context_sets_trusted_headers() {
        let request = apply_operation_context(
            reqwest::Client::new().post("http://localhost/test"),
            "system",
            None,
            "image-acquisition",
            None,
            "trace-1",
        )
        .build()
        .unwrap();
        assert_eq!(request.headers()["x-veydeck-actor-kind"], "system");
        assert_eq!(
            request.headers()["x-veydeck-actor-name"],
            "image-acquisition"
        );
        assert_eq!(request.headers()["x-veydeck-trace-id"], "trace-1");
        assert!(!request.headers().contains_key("x-veydeck-client-ip"));
    }

    #[test]
    fn value_response_does_not_hide_runtime_api_error() {
        let result = decode_json_body::<Value>(
            StatusCode::FORBIDDEN,
            r#"{"success":false,"code":403,"message":"access forbidden","errorCode":"AUTH_FORBIDDEN"}"#,
        );
        let error = result.unwrap_err().to_string();
        assert!(error.contains("status=403"));
        assert!(error.contains("AUTH_FORBIDDEN"));
    }

    /// 通用 Runtime 调用保留业务错误码，调用方可分离用户消息与诊断细节。
    #[test]
    fn suite_resource_error_preserves_code_and_public_message() {
        let error = decode_json_body::<Value>(
            StatusCode::CONFLICT,
            r#"{"success":false,"code":409,"message":"Select adoption and install again.","errorCode":"SUITE_RETAINED_DATA_REQUIRES_ADOPTION"}"#,
        ).unwrap_err();
        let typed = error.downcast_ref::<super::RuntimeApiError>().unwrap();
        assert_eq!(
            typed.error_code,
            Some(ErrorCode::SuiteRetainedDataRequiresAdoption)
        );
        assert_eq!(typed.message, "Select adoption and install again.");
        assert!(!typed.message.contains("runtime api error"));
        assert!(error.to_string().contains("status=409"));
    }

    #[test]
    fn domain_error_does_not_deserialize_data_as_success_type() {
        let error = decode_domain_body::<Vec<String>>(
            "/api/v1/agent/disks",
            StatusCode::SERVICE_UNAVAILABLE,
            r#"{"success":false,"code":503,"message":"disk inventory unavailable","messageKey":"api.errors.DISK_INVENTORY_PARTIAL","errorCode":"DISK_INVENTORY_PARTIAL"}"#,
        )
        .unwrap_err();

        assert_eq!(error.status, axum::http::StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(error.code, ErrorCode::DiskInventoryPartial);
        assert_eq!(error.message, "disk inventory unavailable");
        assert_eq!(
            error.message_key.as_deref(),
            Some("api.errors.DISK_INVENTORY_PARTIAL")
        );
    }

    #[test]
    fn domain_success_deserializes_typed_data() {
        let data = decode_domain_body::<Vec<String>>(
            "/api/v1/agent/example",
            StatusCode::OK,
            r#"{"success":true,"code":200,"message":"ok","data":["value"]}"#,
        )
        .unwrap();

        assert_eq!(data, vec!["value"]);
    }

    #[test]
    fn suite_progress_stream_uses_long_timeout() {
        assert!(is_long_running_request(
            "/api/v1/agent/docker/suite/veydeck-host-scanner/https/proxy/main/api/tasks/task_1/progress"
        ));
        assert!(is_long_running_request(
            "/api/v1/agent/docker/suite/veydeck-host-scanner/https/proxy/main/api/tasks/task_1/progress?lastEventId=1"
        ));
        assert!(!is_long_running_request(
            "/api/v1/agent/docker/suite/veydeck-host-scanner/https/proxy/main/api/tasks/task_1"
        ));
    }

    #[test]
    fn docker_install_timeout_allows_agent_to_return_timeout_result() {
        for path in [
            "/api/v1/agent/docker/install",
            "/api/v1/node/node-1/agent/docker/install?source=web",
        ] {
            assert!(is_long_running_request(path));
            assert_eq!(
                long_running_request_timeout(path),
                std::time::Duration::from_secs(1_810)
            );
        }
        assert_eq!(
            long_running_request_timeout("/api/v1/agent/docker/suites/install"),
            std::time::Duration::from_secs(PROXY_LONG_RUNNING_REQUEST_TIMEOUT_SECS)
        );
    }

    #[test]
    fn docker_resource_prune_uses_long_timeout() {
        for resource in ["images", "containers", "networks"] {
            assert!(is_long_running_request(&format!(
                "/api/v1/agent/docker/{resource}/prune"
            )));
            assert!(is_long_running_request(&format!(
                "/api/v1/node/n1/agent/docker/{resource}/prune?source=web"
            )));
        }
        assert!(!is_long_running_request(
            "/api/v1/agent/docker/volumes/prune"
        ));
    }

    #[test]
    fn docker_container_batch_actions_use_long_timeout() {
        assert!(is_long_running_request(
            "/api/v1/agent/docker/containers/actions"
        ));
        assert!(is_long_running_request(
            "/api/v1/node/node-1/agent/docker/containers/actions?source=web"
        ));
        assert!(!is_long_running_request(
            "/api/v1/agent/docker/containers/example/stop"
        ));
    }

    #[test]
    fn file_download_uses_streaming_timeout() {
        assert!(is_file_content_stream(
            "/api/v1/agent/files/transfer/transfer-1/content"
        ));
        assert!(is_file_content_stream(
            "/api/v1/agent/files/transfer/transfer-1/content?download=true"
        ));
        assert!(!is_file_content_stream(
            "/api/v1/agent/files/transfer/transfer-1/detail"
        ));
        assert!(is_file_content_stream("/api/v1/agent/docker/images/load"));
        assert!(is_file_content_stream(
            "/api/v1/node/node-1/agent/docker/images/load"
        ));
        assert!(!is_file_content_stream("/api/v1/agent/docker/images"));
    }

    /// 套件抓包导入也包含文件传输时间，不能沿用普通请求的短超时。
    #[test]
    fn capture_import_uses_streaming_timeout() {
        assert!(is_file_content_stream(
            "/api/v1/agent/docker/suite/veydeck-packet/https/proxy/main/api/pcaps"
        ));
        assert!(!is_file_content_stream(
            "/api/v1/agent/docker/suite/veydeck-packet/https/proxy/main/api/pcaps/capture-1"
        ));
    }

    /// 只有下载走文件通道，停止仅延长落盘等待时间。
    #[test]
    fn suite_capture_transfer_policy() {
        let base = "/api/v1/agent/docker/suite/demo/https/proxy/main/api/instances";
        assert!(is_file_content_stream(&format!(
            "{base}/i1/pcap/download?x=1"
        )));
        assert!(is_long_running_request(&format!("{base}/i1/pcap/stop")));
        assert!(!is_long_running_request(&format!("{base}/i1/pcap/start")));
        for suffix in [
            "i1/pcap/start",
            "i1/pcap/stop",
            "i1/pcap",
            "/pcap/download",
            "i1/sub/pcap/download",
        ] {
            assert!(!is_file_content_stream(&format!("{base}/{suffix}")));
        }
    }

    /// 让响应中途停顿超过普通请求时限，验证代理仍能逐块交付完整文件。
    #[tokio::test]
    async fn slow_pcap_download_outlives_default_request_timeout() {
        check_pcap_stream(2).await;
    }

    /// 通过真实 HTTP 连接检查满额附件的转发和内存占用。
    #[tokio::test]
    #[ignore = "在本机回环接口传输 512 MiB"]
    async fn proxy_streams_512_mib_capture() {
        check_pcap_stream(4096).await;
    }

    /// 固定大小的分块在第二块前停顿，接收端逐块校验，不缓存完整响应。
    async fn check_pcap_stream(count: usize) {
        use axum::{
            Router,
            body::{Body, Bytes},
            routing::post,
        };
        use futures_util::StreamExt;
        use std::{io, time::Duration};
        let path =
            "/api/v1/agent/docker/suite/demo/https/proxy/main/api/instances/i1/pcap/download";
        const CHUNK: usize = 128 * 1024;
        let length = count * CHUNK;
        let app = Router::new().route(
            path,
            post(move || async move {
                let chunks = futures_util::stream::iter(0..count).then(|index| async move {
                    if index == 1 {
                        tokio::time::sleep(Duration::from_millis(150)).await;
                    }
                    Ok::<_, io::Error>(Bytes::from_static(&[42; CHUNK]))
                });
                (
                    [("content-length", length.to_string())],
                    Body::from_stream(chunks),
                )
            }),
        );
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let handle = axum_server::Handle::new();
        let serving = tokio::spawn(
            axum_server::Server::from_tcp(listener)
                .handle(handle.clone())
                .serve(app.into_make_service()),
        );
        let client = NodeRuntimeClient {
            group: None,
            client: reqwest::Client::builder()
                .no_proxy()
                .timeout(Duration::from_millis(50))
                .build()
                .unwrap(),
            base_url: format!("http://{address}"),
            ws_base_url: format!("ws://{address}"),
            command_credential: None,
        };
        let response = client
            .forward_streaming(
                reqwest::Method::POST,
                path,
                axum::http::HeaderMap::new(),
                Body::empty(),
            )
            .await
            .unwrap();
        assert_eq!(response.headers()["content-length"], length.to_string());
        let mut stream = response.into_body().into_data_stream();
        let mut received = 0;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.unwrap();
            assert!(chunk.iter().all(|byte| *byte == 42));
            received += chunk.len();
        }
        assert_eq!(received, length);
        handle.shutdown();
        serving.await.unwrap().unwrap();
    }

    /// 上传分块沿用文件流策略，详情、完成与取消仍使用普通请求策略。
    #[test]
    fn file_upload_chunks_use_streaming_timeout() {
        assert!(is_file_content_stream(
            "/api/v1/agent/files/transfer/transfer-1/chunk"
        ));
        assert!(is_file_content_stream(
            "/api/v1/agent/files/transfer/transfer-1/chunk?trace=upload"
        ));
        for action in ["detail", "complete", "cancel"] {
            assert!(!is_file_content_stream(&format!(
                "/api/v1/agent/files/transfer/transfer-1/{action}"
            )));
        }
    }

    /// 请求体发送超过客户端默认超时后，上传转发仍能取得 Agent 的确认响应。
    #[tokio::test]
    async fn slow_upload_body_outlives_default_request_timeout() {
        use axum::{Router, body::Body, routing::put};
        use std::{io, time::Duration};
        use tokio_stream::wrappers::ReceiverStream;

        let path = "/api/v1/agent/files/transfer/slow-transfer/chunk";
        let app = Router::new().route(path, put(|body: axum::body::Bytes| async move { body }));
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let handle = axum_server::Handle::new();
        let serving = tokio::spawn(
            axum_server::Server::from_tcp(listener)
                .handle(handle.clone())
                .serve(app.into_make_service()),
        );
        let client = NodeRuntimeClient {
            group: None,
            client: reqwest::Client::builder()
                .no_proxy()
                .timeout(Duration::from_millis(50))
                .build()
                .unwrap(),
            base_url: format!("http://{address}"),
            ws_base_url: format!("ws://{address}"),
            command_credential: None,
        };
        let (sender, receiver) =
            tokio::sync::mpsc::channel::<Result<axum::body::Bytes, io::Error>>(2);
        let sending = tokio::spawn(async move {
            sender
                .send(Ok(axum::body::Bytes::from_static(b"first")))
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(150)).await;
            sender
                .send(Ok(axum::body::Bytes::from_static(b"second")))
                .await
                .unwrap();
        });
        let response = client
            .forward_streaming(
                reqwest::Method::PUT,
                path,
                axum::http::HeaderMap::new(),
                Body::from_stream(ReceiverStream::new(receiver)),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), 1024)
            .await
            .unwrap();
        assert_eq!(body.as_ref(), b"firstsecond");
        sending.await.unwrap();
        handle.shutdown();
        serving.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn from_node_route_fails_without_active_session() {
        let pool = setup_test_db().await;
        let node_id = Uuid::new_v4().to_string();
        insert_node(
            &pool,
            &NewNodeRecord {
                node_id: node_id.clone(),
                tenant_id: None,
                name: "n1".to_string(),
                normalized_name: "n1".to_string(),
                group_name: "default".to_string(),
                labels: "[]".to_string(),
                description: None,
                desired_role: None,
                schedulable: true,
                metadata: "{}".to_string(),
            },
        )
        .await
        .unwrap();

        let err = NodeRuntimeClient::from_node_route(&pool, Some(&node_id))
            .await
            .expect_err("missing session should fail");
        assert_eq!(err.code, ErrorCode::AgentNotFound);
    }

    #[tokio::test]
    async fn remote_lease_without_channel_is_unavailable() {
        let pool = setup_test_db().await;
        let node_id = Uuid::new_v4().to_string();
        let now = Utc::now();
        insert_node(
            &pool,
            &NewNodeRecord {
                node_id: node_id.clone(),
                tenant_id: None,
                name: "n2".to_string(),
                normalized_name: "n2".to_string(),
                group_name: "default".to_string(),
                labels: "[]".to_string(),
                description: None,
                desired_role: None,
                schedulable: true,
                metadata: "{}".to_string(),
            },
        )
        .await
        .unwrap();
        insert_node_identity(
            &pool,
            &NodeIdentityRecord {
                identity_id: Uuid::new_v4().to_string(),
                node_id: node_id.clone(),
                agent_id: node_id.clone(),
                certificate_serial_number: None,
                certificate_fingerprint: format!("SHA256:{}", Uuid::new_v4().simple()),
                certificate_status: "active".to_string(),
                public_key_algorithm: "ed25519".to_string(),
                certificate_issued_at: Some(now.to_rfc3339()),
                certificate_expires_at: None,
                rotated_at: None,
                created_at: now.to_rfc3339(),
                updated_at: now.to_rfc3339(),
            },
        )
        .await
        .unwrap();
        let session_id = Uuid::new_v4().to_string();
        insert_node_session(
            &pool,
            &NodeSessionRecord {
                session_id: session_id.clone(),
                node_id: node_id.clone(),
                agent_id: node_id.clone(),
                lease_id: Uuid::new_v4().to_string(),
                server_name: None,
                registered_at: now.to_rfc3339(),
                lease_expires_at: (now + Duration::seconds(60)).to_rfc3339(),
                last_heartbeat_at: Some(now.to_rfc3339()),
                heartbeat_sequence: 1,
                last_seen_at: Some(now.to_rfc3339()),
                status: "active".to_string(),
                close_reason: None,
                closed_at: None,
                created_at: now.to_rfc3339(),
                updated_at: now.to_rfc3339(),
            },
        )
        .await
        .unwrap();
        crate::models::node_sessions::upsert_session_command_access(
            &pool,
            &session_id,
            crate::models::node_sessions::AgentCommandTransport::Reverse,
            "test-command-credential-which-is-long-enough",
        )
        .await
        .unwrap();

        let client = NodeRuntimeClient::from_node_route(&pool, Some(&node_id)).await;
        assert!(client.is_err());
    }
}
