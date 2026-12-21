//! Controller 专用监控流。连接断开或观察端停止续期时释放订阅。
use crate::state::AppState;
use axum::{
    Router,
    extract::{
        State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    response::Response,
    routing::get,
};
use std::{sync::Arc, time::Duration};
use tokio::time::{Instant, timeout};

/// 只读订阅禁止传入任何主机路径或采集参数。
pub fn system_monitoring_router() -> Router<Arc<AppState>> {
    Router::new().route("/ws", get(subscribe).connect(subscribe))
}

/// 握手成功后才启动采样。
async fn subscribe(State(state): State<Arc<AppState>>, ws: WebSocketUpgrade) -> Response {
    ws.max_message_size(128)
        .max_frame_size(128)
        .on_upgrade(move |socket| stream(socket, state))
}

/// 通过协议层 Ping 检测没有正常关闭的连接，阻塞写入也受限时保护。
async fn stream(mut socket: WebSocket, state: Arc<AppState>) {
    let mut feed = state.system_monitoring.subscribe().await;
    let mut heartbeat = tokio::time::interval(Duration::from_secs(5));
    let mut last_pong = Instant::now();
    loop {
        let frame = tokio::select! {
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
            changed = feed.changed() => {
                if changed.is_err() { break; }
                let Some(text) = feed.borrow_and_update().clone() else { continue };
                Message::Text(text.into())
            }
        };
        if !matches!(
            timeout(Duration::from_secs(5), socket.send(frame)).await,
            Ok(Ok(()))
        ) {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::{SinkExt, StreamExt};
    use reqwest_websocket::{Message as ClientMessage, RequestBuilderExt};
    use veydeck_contracts::monitoring::MonitorSnapshot;

    /// 用真实回环连接验证握手、第一帧和差分帧，不需要运行中的 Veydeck 实例。
    #[tokio::test]
    async fn websocket_streams_fresh_snapshots_without_storage() {
        let state = Arc::new(crate::test_support::setup_test_state().await);
        let tables: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM sqlite_master WHERE type='table' AND name GLOB 'system_monitoring_*'",
        )
            .fetch_one(&state.metadata_db).await.unwrap();
        assert_eq!(tables, 0);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}/ws", listener.local_addr().unwrap());
        let app = system_monitoring_router().with_state(state);
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let stream = reqwest::Client::builder().no_proxy().build().unwrap();
        let mut socket = stream
            .get(url)
            .upgrade()
            .send()
            .await
            .unwrap()
            .into_websocket()
            .await
            .unwrap();
        let mut frames = Vec::new();
        timeout(Duration::from_secs(8), async {
            while frames.len() < 2 {
                match socket.next().await.unwrap().unwrap() {
                    ClientMessage::Text(text) => {
                        frames.push(serde_json::from_str::<MonitorSnapshot>(&text).unwrap())
                    }
                    ClientMessage::Ping(data) => {
                        socket.send(ClientMessage::Pong(data)).await.unwrap()
                    }
                    _ => panic!("unexpected monitoring message"),
                }
            }
        })
        .await
        .unwrap();
        assert!(frames[0].cpu.cpu_percent.is_none());
        assert!(frames[0].disks.iter().all(|d| d.iops.is_none()));
        assert!(frames[1].sampled_at > frames[0].sampled_at);
        socket
            .close(reqwest_websocket::CloseCode::Normal, None)
            .await
            .unwrap();
        server.abort();
    }
}
