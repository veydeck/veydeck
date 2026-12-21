//! 每个运行时会话拥有自己的反向连接组，主控断开时只结束该组，不停止本机服务。
use crate::RuntimeSessionState;
use axum::Router;
use hyper_util::{
    rt::{TokioExecutor, TokioIo},
    service::TowerToHyperService,
};
use reqwest_websocket::RequestBuilderExt;
use tokio::{sync::mpsc, task::JoinSet};
use veydeck_transport::Channel;

/// 控制连接接收建连请求；附属连接失败不重启会话。
pub(super) async fn run(session: &RuntimeSessionState, app: Router) -> anyhow::Result<()> {
    let (tx, mut rx) = mpsc::channel(4);
    let mut children = JoinSet::new();
    let control = serve(session, app.clone(), Channel::Control, Some(tx));
    tokio::pin!(control);
    loop {
        tokio::select! {
            result=&mut control=>{result?;anyhow::bail!("control tunnel disconnected")},
            Some(kind)=rx.recv()=>{
                let session=session.clone();
                let app=app.clone();
                children.spawn(async move{serve(&session,app,kind,None).await});
            }
            Some(result)=children.join_next()=>if let Ok(Err(error))=result{tracing::warn!(%error,"Auxiliary tunnel closed");}
        }
    }
}

/// 外层 Agent 主动连接，内层作为 HTTP/2 服务端提供原有业务路由。
async fn serve(
    session: &RuntimeSessionState,
    app: Router,
    kind: Channel,
    open: Option<mpsc::Sender<Channel>>,
) -> anyhow::Result<()> {
    let url = format!(
        "{}/api/v1/runtime/tunnel/{}",
        session.veydeck_url.trim_end_matches('/'),
        kind.name()
    );
    let client = veydeck_security::client::tls_client_builder()?
        .http1_only()
        .build()?;
    let socket = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        client
            .get(url)
            .bearer_auth(&session.command_credential)
            .header("x-veydeck-agent", &session.agent_id)
            .header("x-veydeck-session", &session.session_id)
            .upgrade()
            .send()
            .await?
            .into_websocket()
            .await
    })
    .await??;
    let (io, pipe) = tokio::io::duplex(4 * kind.frame_size());
    let (stream, connection, max) = kind.limits();
    let mut builder = hyper::server::conn::http2::Builder::new(TokioExecutor::new());
    builder
        .enable_connect_protocol()
        .max_frame_size(kind.frame_size() as u32)
        .initial_stream_window_size(stream)
        .initial_connection_window_size(connection)
        .max_concurrent_streams(max);
    let server = builder.serve_connection(TokioIo::new(io), TowerToHyperService::new(app));
    veydeck_transport::drive(
        async { Ok(server.await?) },
        veydeck_transport::bridge(kind, socket, pipe, mpsc::channel(1).1, open),
    )
    .await
}

/// 为本机生成独立身份，私钥仅在 Agent 数据库中加密保存。发起请求前原子递增序列号。
pub(super) async fn identity(
    pool: &crate::state::DbPool,
) -> anyhow::Result<(ring::signature::Ed25519KeyPair, i64)> {
    use ring::{rand::SystemRandom, signature::Ed25519KeyPair};
    let mut tx = pool.begin().await?;
    let (stored,sequence):(Option<String>,i64)=sqlx::query_as("UPDATE agent_identity SET register_sequence=register_sequence+1 RETURNING signing_key,register_sequence")
        .fetch_one(&mut *tx).await?;
    let pkcs8 = if let Some(value) = stored {
        crate::crypto::decrypt_bytes(&value)
            .map_err(|_| anyhow::anyhow!("identity key unavailable"))?
    } else {
        let bytes = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())
            .map_err(|_| anyhow::anyhow!("failed to generate identity"))?;
        let encrypted = crate::crypto::encrypt_bytes(bytes.as_ref())
            .map_err(|_| anyhow::anyhow!("failed to store identity"))?;
        sqlx::query("UPDATE agent_identity SET signing_key=?")
            .bind(encrypted)
            .execute(&mut *tx)
            .await?;
        bytes.as_ref().to_vec()
    };
    let key =
        Ed25519KeyPair::from_pkcs8(&pkcs8).map_err(|_| anyhow::anyhow!("invalid identity key"))?;
    tx.commit().await?;
    Ok((key, sequence))
}
