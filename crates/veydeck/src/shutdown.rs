//! 主控停机时结束长期订阅，让有限的业务请求继续完成。

use axum::{Router, body::Body, extract::State, http::header, middleware, response::Response};
use futures_util::StreamExt;
use tokio_util::sync::CancellationToken;

/// 在响应出口统一处理主控自身和经节点、套件代理转发的 SSE。
pub(super) fn cancel_event_streams_on_shutdown(app: Router, shutdown: CancellationToken) -> Router {
    app.layer(middleware::map_response_with_state(
        shutdown,
        cancel_event_stream,
    ))
}

/// 只结束事件订阅，保留下载等普通流式响应的完整性。
async fn cancel_event_stream(
    State(shutdown): State<CancellationToken>,
    response: Response,
) -> Response {
    let headers = response.headers();
    let is_sse = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("text/event-stream"));
    if !is_sse || headers.contains_key(header::CONTENT_DISPOSITION) {
        return response;
    }
    response.map(|body| {
        Body::from_stream(
            body.into_data_stream()
                .take_until(shutdown.cancelled_owned()),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        extract::WebSocketUpgrade,
        response::{IntoResponse, Sse, sse::Event},
        routing::get,
    };
    use futures_util::stream;
    use reqwest_websocket::RequestBuilderExt;
    use std::{convert::Infallible, time::Duration};
    use tokio::time::timeout;

    /// 模拟无消息时一直等待的通知订阅，首帧用于确认客户端已经开始消费。
    async fn events() -> impl IntoResponse {
        Sse::new(
            stream::once(async { Ok::<_, Infallible>(Event::default().data("ready")) })
                .chain(stream::pending()),
        )
    }

    /// 同时保留 HTTP/1、HTTP/2 订阅和升级后的 WebSocket，验证停机不依赖客户端断开。
    #[tokio::test]
    async fn shutdown_drains_subscriptions_without_waiting_for_clients() {
        let shutdown = CancellationToken::new();
        let app = Router::new().route("/events", get(events)).route(
            "/ws",
            get(|ws: WebSocketUpgrade| async {
                ws.on_upgrade(|mut socket| async move {
                    let _ = socket.recv().await;
                })
            }),
        );
        let app = cancel_event_streams_on_shutdown(app, shutdown.clone());
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = axum_server::Handle::new();
        let mut server = tokio::spawn(
            axum_server::from_tcp(listener)
                .handle(handle.clone())
                .serve(app.into_make_service()),
        );
        let mut streams = Vec::new();
        for builder in [
            reqwest::Client::builder().http1_only(),
            reqwest::Client::builder().http2_prior_knowledge(),
        ] {
            let client = builder.no_proxy().build().unwrap();
            let mut response = client
                .get(format!("http://{addr}/events"))
                .send()
                .await
                .unwrap();
            assert!(response.chunk().await.unwrap().is_some());
            streams.push((client, response));
        }
        let _socket = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(format!("http://{addr}/ws"))
            .upgrade()
            .send()
            .await
            .unwrap()
            .into_websocket()
            .await
            .unwrap();
        handle.graceful_shutdown(Some(crate::GRACEFUL_SHUTDOWN_TIMEOUT));
        // 仅触发 axum-server 的优雅停机时，未结束的 SSE 仍会阻塞退出。
        assert!(
            timeout(Duration::from_millis(100), &mut server)
                .await
                .is_err()
        );
        shutdown.cancel();
        timeout(Duration::from_secs(2), async {
            for (_, response) in streams {
                // HTTP/2 允许在结束时发送空 DATA 帧，只检查剩余业务数据。
                assert!(response.bytes().await.unwrap().is_empty());
            }
            server.await.unwrap().unwrap();
        })
        .await
        .expect("subscriptions delayed shutdown");
    }

    /// 已取消的停机令牌也应处理迟到的代理响应，同时允许普通下载继续完成。
    #[tokio::test]
    async fn shutdown_only_ends_event_streams() {
        let shutdown = CancellationToken::new();
        shutdown.cancel();
        for (mime, attachment, expected) in [
            ("Text/Event-Stream; charset=utf-8", false, ""),
            ("application/octet-stream", false, "payload"),
            ("text/event-stream", true, "payload"),
        ] {
            let mut builder = Response::builder().header(header::CONTENT_TYPE, mime);
            if attachment {
                builder = builder.header(header::CONTENT_DISPOSITION, "attachment");
            }
            let response = builder.body(Body::from("payload")).unwrap();
            let response = cancel_event_stream(State(shutdown.clone()), response).await;
            assert_eq!(
                axum::body::to_bytes(response.into_body(), 64)
                    .await
                    .unwrap(),
                expected
            );
        }
    }
}
