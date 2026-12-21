//! 反向命令通道以会话为边界。只有经过认证和业务探测的连接才参与路由。
use crate::{
    models::node_sessions::{AgentCommandTransport, resolve_active_command_access},
    state::AppState,
    types::{AgentClientError, ApiError, ApiResult},
};
use axum::{
    extract::{Path, State, WebSocketUpgrade, ws::WebSocket},
    http::{HeaderMap, Request},
    response::{IntoResponse, Response},
};
use hyper::client::conn::http2::{Builder, SendRequest};
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex},
    time::Duration,
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, watch};
use veydeck_contracts::api::ErrorCode;
use veydeck_transport::Channel;

type Sender = SendRequest<reqwest::Body>;
/// 主控每个有效会话只有一个连接组，旧组的清理不会覆盖新代次。
static GROUPS: LazyLock<Mutex<HashMap<String, Arc<Group>>>> = LazyLock::new(Default::default);

/// 按通道独立限制整个主控的在途请求，避免大文件耗尽控制容量。
static GLOBAL: LazyLock<[Arc<Semaphore>; 3]> =
    LazyLock::new(|| [512, 256, 32].map(|n| Arc::new(Semaphore::new(n))));
/// 两层许可随响应体或升级后的套接字释放。
pub type Permit = (OwnedSemaphorePermit, OwnedSemaphorePermit);

/// 连接组归属于一个已完成健康探测的会话。
#[derive(Debug)]
pub struct Group {
    control: Sender,
    capacity: [Arc<Semaphore>; 3],
    open: mpsc::Sender<Channel>,
    interactive: Slot,
    bulk: Slot,
}
#[derive(Debug, Default)]
struct Slot {
    current: watch::Sender<Option<Sender>>,
    opening: tokio::sync::Mutex<()>,
}
impl Group {
    /// 本节点和全局容量都足够时才下发请求。
    pub async fn acquire(&self, kind: Channel) -> Result<Permit, AgentClientError> {
        let index = kind as usize;
        let local = self.capacity[index]
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| AgentClientError::Refused)?;
        let global = GLOBAL[index]
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| AgentClientError::Refused)?;
        Ok((local, global))
    }
    /// 获取附属连接的建连锁和当前发送器。
    fn slot(&self, kind: Channel) -> &Slot {
        match kind {
            Channel::Interactive => &self.interactive,
            Channel::Bulk => &self.bulk,
            Channel::Control => unreachable!(),
        }
    }
    /// 合并同类并发请求。等待上限包含排队时间。
    pub async fn channel(&self, kind: Channel) -> Result<Sender, AgentClientError> {
        if self.control.is_closed() {
            return Err(AgentClientError::Refused);
        }
        if kind == Channel::Control {
            return Ok(self.control.clone());
        }
        let slot = self.slot(kind);
        tokio::time::timeout(Duration::from_secs(8), async {
            let _guard = slot.opening.lock().await;
            let mut rx = slot.current.subscribe();
            if let Some(tx) = rx.borrow_and_update().as_ref().filter(|s| !s.is_closed()) {
                return Ok(tx.clone());
            }
            self.open
                .send(kind)
                .await
                .map_err(|_| AgentClientError::Refused)?;
            loop {
                rx.changed().await.map_err(|_| AgentClientError::Refused)?;
                if let Some(tx) = rx.borrow_and_update().as_ref().filter(|s| !s.is_closed()) {
                    return Ok(tx.clone());
                }
            }
        })
        .await
        .map_err(|_| AgentClientError::Timeout)?
    }
}

/// 仅返回本次租约对应的连接。
pub fn lookup(id: &str) -> Option<Arc<Group>> {
    GROUPS
        .lock()
        .unwrap()
        .get(id)
        .filter(|g| !g.control.is_closed())
        .cloned()
}

/// 在 Upgrade 之前校验命令凭据，绝不从 URI 接受凭据。
pub async fn connect(
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> ApiResult<Response> {
    let denied = || ApiError::forbidden(ErrorCode::AuthForbidden, "invalid tunnel authorization");
    let kind = Channel::parse(&name).ok_or_else(denied)?;
    let field = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .ok_or_else(denied)
    };
    let agent = field("x-veydeck-agent")?.to_owned();
    let session = field("x-veydeck-session")?.to_owned();
    let access = resolve_active_command_access(&state.metadata_db, &agent)
        .await
        .map_err(|_| denied())?
        .ok_or_else(denied)?;
    if access.transport != AgentCommandTransport::Reverse
        || access.session.session_id != session
        || access.session.agent_id != agent
        || field("authorization")?.strip_prefix("Bearer ") != Some(&access.credential)
    {
        return Err(denied());
    }
    Ok(ws
        .max_message_size(kind.frame_size())
        .max_frame_size(kind.frame_size())
        .on_upgrade(move |socket| async move {
            if let Err(error) = run(socket, kind, session, state, agent).await {
                tracing::warn!(?kind,%error,"Reverse channel ended");
            }
        })
        .into_response())
}

/// 先对候选连接发送健康请求，再原子发布。连接和桥接任务由同一 future 持有。
async fn run(
    socket: WebSocket,
    kind: Channel,
    id: String,
    state: Arc<AppState>,
    agent: String,
) -> anyhow::Result<()> {
    let (io, pipe) = tokio::io::duplex(4 * kind.frame_size());
    let (open, requests) = mpsc::channel(4);
    let (stream, connection, _) = kind.limits();
    let driver = async {
        let (mut tx, conn) = Builder::new(TokioExecutor::new())
            .timer(TokioTimer::new())
            .keep_alive_interval(Duration::from_secs(10))
            .keep_alive_timeout(Duration::from_secs(10))
            .keep_alive_while_idle(true)
            .max_frame_size(kind.frame_size() as u32)
            .initial_stream_window_size(stream)
            .initial_connection_window_size(connection)
            .handshake::<_, reqwest::Body>(TokioIo::new(io))
            .await?;
        tokio::pin!(conn);
        let probe = tx.send_request(
            Request::get("https://agent/api/v1/agent/runtime/health")
                .body(reqwest::Body::default())?,
        );
        tokio::select! {
            result=&mut conn=>return Ok(result?),
            result=tokio::time::timeout(Duration::from_secs(5),probe)=>anyhow::ensure!(result??.status().is_success(),"health probe failed"),
        }
        anyhow::ensure!(
            conn.is_extended_connect_protocol_enabled(),
            "Extended CONNECT unavailable"
        );
        let group = if kind == Channel::Control {
            let group = Arc::new(Group {
                control: tx,
                capacity: [Channel::Control, Channel::Interactive, Channel::Bulk]
                    .map(|c| Arc::new(Semaphore::new(c.limits().2 as usize))),
                open,
                interactive: Slot::default(),
                bulk: Slot::default(),
            });
            GROUPS.lock().unwrap().insert(id.clone(), group.clone());
            let state = state.clone();
            tokio::spawn(async move {
                if let Err(error) =
                    crate::services::task_sync::reconcile_agent_tasks(&state, &agent).await
                {
                    tracing::warn!(%error,%agent,"Failed to reconcile scheduled tasks");
                }
            });
            group
        } else {
            let group = lookup(&id).ok_or_else(|| anyhow::anyhow!("no control channel"))?;
            group.slot(kind).current.send_replace(Some(tx));
            group
        };
        let _registration = Registration(&id, kind, &group);
        let idle_limit = match kind {
            Channel::Control => None,
            Channel::Interactive => Some(300),
            Channel::Bulk => Some(120),
        };
        let mut last_busy = tokio::time::Instant::now();
        let mut check = tokio::time::interval(Duration::from_secs(3));
        loop {
            tokio::select! {
                result=&mut conn=>return Ok(result?),
                _=check.tick()=>{
                    if let Some(seconds)=idle_limit {
                        if group.capacity[kind as usize].available_permits()!=kind.limits().2 as usize{last_busy=tokio::time::Instant::now();}
                        else if last_busy.elapsed()>=Duration::from_secs(seconds){return Ok(())}
                    }
                    if !lookup(&id).is_some_and(|current|Arc::ptr_eq(&current,&group)){return Ok(())}
                    if kind==Channel::Control && !crate::models::node_sessions::get_session_by_id(&state.metadata_db,&id).await?.as_ref().is_some_and(crate::models::node_sessions::has_live_lease){return Ok(())}
                }
            }
        }
    };
    veydeck_transport::drive(
        driver,
        veydeck_transport::bridge(kind, socket, pipe, requests, None),
    )
    .await
}

/// 包括桥接 future 被取消在内的所有退出路径都要清理连接。
struct Registration<'a>(&'a str, Channel, &'a Arc<Group>);
impl Drop for Registration<'_> {
    fn drop(&mut self) {
        if self.1 == Channel::Control {
            let mut groups = GROUPS.lock().unwrap();
            if groups.get(self.0).is_some_and(|g| Arc::ptr_eq(g, self.2)) {
                groups.remove(self.0);
            }
        }
    }
}
