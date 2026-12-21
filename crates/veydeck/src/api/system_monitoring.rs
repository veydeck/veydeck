//! 单节点只读监控网关。使用管理员会话与目标节点的运行时凭据。
use crate::{
    api::auth::AuthenticatedAdmin, models::node_runtime_client::NodeRuntimeClient, state::AppState,
    types::ApiResult,
};
use axum::{
    Router,
    extract::{
        Path, State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    response::Response,
    routing::get,
};
use futures_util::{SinkExt, StreamExt};
use reqwest_websocket::{Message as AgentMessage, RequestBuilderExt};
use std::{sync::Arc, time::Duration};
use tokio::time::{Instant, timeout};

/// 固定上游路径，客户端只能选择获准访问的节点。
pub fn system_monitoring_router() -> Router<Arc<AppState>> {
    Router::new().route("/{node_id}/system-monitoring/ws", get(subscribe))
}

/// 在完成节点校验后升级浏览器连接。
async fn subscribe(
    State(state): State<Arc<AppState>>,
    Path(node_id): Path<String>,
    _admin: AuthenticatedAdmin,
    ws: WebSocketUpgrade,
) -> ApiResult<Response> {
    let client = NodeRuntimeClient::from_node_route(&state.metadata_db, Some(&node_id)).await?;
    Ok(ws
        .max_message_size(128)
        .max_frame_size(128)
        .on_upgrade(move |socket| relay(socket, client)))
}

/// 仅转发 Agent 快照，分别检测两段链路的存活状态；任何一端退出都释放另一端。
async fn relay(mut socket: WebSocket, client: NodeRuntimeClient) {
    let url = client.build_ws_uri("/api/v1/agent/system-monitoring/ws");
    let connect = async {
        let response = client
            .authorize_request(client.client.get(url))
            .upgrade()
            .send()
            .await
            .ok()?;
        response.into_websocket().await.ok()
    };
    let Ok(Some(mut upstream)) = timeout(Duration::from_secs(8), connect).await else {
        tracing::warn!("Failed to open monitoring stream");
        return;
    };
    let mut last_pong = Instant::now();
    let mut heartbeat = tokio::time::interval(Duration::from_secs(5));
    loop {
        let outgoing = tokio::select! {
            incoming = socket.recv() => match incoming {
                Some(Ok(Message::Pong(_))) => {
                    last_pong = Instant::now();
                    continue;
                }
                Some(Ok(Message::Ping(_))) => continue,
                _ => break,
            },
            _ = heartbeat.tick() => {
                if last_pong.elapsed() >= Duration::from_secs(15) {
                    break;
                }
                Message::Ping(Default::default())
            },
            frame = upstream.next() => match frame {
                Some(Ok(AgentMessage::Text(text))) => Message::Text(text.into()),
                Some(Ok(AgentMessage::Ping(bytes))) => {
                    let reply = upstream.send(AgentMessage::Pong(bytes));
                    if !matches!(timeout(Duration::from_secs(5), reply).await, Ok(Ok(()))) {
                        break;
                    }
                    continue;
                },
                Some(Ok(AgentMessage::Pong(_))) => continue,
                _ => break,
            },
        };
        if !matches!(
            timeout(Duration::from_secs(5), socket.send(outgoing)).await,
            Ok(Ok(()))
        ) {
            break;
        }
    }
}
