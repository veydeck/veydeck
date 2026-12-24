//! 将外层 WebSocket 二进制帧适配为 HTTP/2 字节流，文本帧仅用于请求附属连接。
use axum::extract::ws::Message as ServerFrame;
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use reqwest_websocket::Message as ClientFrame;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, DuplexStream},
    sync::mpsc,
};

/// 不同流量使用独立 TCP 连接，避免下载阻塞终端回显。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Channel {
    Control,
    Interactive,
    Bulk,
}

impl Channel {
    /// 两端共享同一组通道名称和窗口配置。
    pub fn name(self) -> &'static str {
        match self {
            Self::Control => "control",
            Self::Interactive => "interactive",
            Self::Bulk => "bulk",
        }
    }
    /// 严格匹配已知的通道类型。
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "control" => Some(Self::Control),
            "interactive" => Some(Self::Interactive),
            "bulk" => Some(Self::Bulk),
            _ => None,
        }
    }
    /// 大文件合并为较大的二进制帧，减少掩码、调度和 TLS 写入次数。
    pub fn frame_size(self) -> usize {
        match self {
            Self::Bulk => 128 * 1024,
            _ => 64 * 1024,
        }
    }

    /// 单流窗口、连接窗口与并发上限。
    pub fn limits(self) -> (u32, u32, u32) {
        match self {
            Self::Control => (1 << 20, 4 << 20, 64),
            Self::Interactive => (512 << 10, 4 << 20, 32),
            Self::Bulk => (8 << 20, 16 << 20, 6),
        }
    }
}

/// 允许 TLS 和 HTTP/2 在不同运行时线程上推进。外层任务取消时同时中止桥接。
pub async fn drive(
    connection: impl std::future::Future<Output = anyhow::Result<()>>,
    bridge: impl std::future::Future<Output = anyhow::Result<()>> + Send + 'static,
) -> anyhow::Result<()> {
    let mut tasks = tokio::task::JoinSet::new();
    tasks.spawn(bridge);
    tokio::select! {
        result=connection=>result,
        Some(result)=tasks.join_next()=>result?,
    }
}

/// 双向独立推进，慢消费者只能占用有界管道；任意方向失败时丢弃整个连接。
pub async fn bridge<S, F, E>(
    kind: Channel,
    socket: S,
    io: DuplexStream,
    mut requests: mpsc::Receiver<Channel>,
    open: Option<mpsc::Sender<Channel>>,
) -> anyhow::Result<()>
where
    S: Stream<Item = Result<F, E>> + Sink<F, Error = E> + Unpin,
    F: Frame,
    E: std::error::Error + Send + Sync + 'static,
{
    let (mut tx, mut rx) = socket.split();
    let (mut read, mut write) = tokio::io::split(io);
    let inbound = async {
        while let Some(frame) = rx.next().await {
            match frame?.decode() {
                ClientFrame::Binary(data) => write.write_all(&data).await?,
                ClientFrame::Text(s) => {
                    let channel = Channel::parse(&s)
                        .filter(|c| *c != Channel::Control)
                        .ok_or_else(|| anyhow::anyhow!("invalid channel"))?;
                    open.as_ref()
                        .ok_or_else(|| anyhow::anyhow!("unexpected channel request"))?
                        .try_send(channel)?;
                }
                ClientFrame::Close { .. } => break,
                _ => {}
            }
        }
        Ok(())
    };
    let outbound = async {
        let mut buf = Vec::with_capacity(kind.frame_size());
        loop {
            let msg = tokio::select! {
                Some(channel)=requests.recv()=>F::text(channel.name()),
                n=read.read_buf(&mut buf)=>{
                    if n?==0 {break}
                    F::binary(std::mem::replace(&mut buf,Vec::with_capacity(kind.frame_size())))
                }
            };
            tx.send(msg).await?;
        }
        Ok(())
    };
    tokio::select! {result=inbound=>result,result=outbound=>result}
}

/// 两端 WebSocket 实现各自处理控制帧与掩码。
pub trait Frame {
    fn decode(self) -> ClientFrame;
    fn binary(data: Vec<u8>) -> Self;
    fn text(name: &'static str) -> Self;
}
impl Frame for ClientFrame {
    fn decode(self) -> ClientFrame {
        self
    }
    fn binary(data: Vec<u8>) -> Self {
        Self::Binary(data.into())
    }
    fn text(name: &'static str) -> Self {
        Self::Text(name.into())
    }
}
impl Frame for ServerFrame {
    fn decode(self) -> ClientFrame {
        match self {
            Self::Binary(b) => ClientFrame::Binary(b),
            Self::Text(t) => ClientFrame::Text(t.to_string()),
            Self::Close(_) => ClientFrame::Close {
                code: reqwest_websocket::CloseCode::Normal,
                reason: String::new(),
            },
            _ => ClientFrame::Pong(Default::default()),
        }
    }
    fn binary(data: Vec<u8>) -> Self {
        Self::Binary(data.into())
    }
    fn text(name: &'static str) -> Self {
        Self::Text(name.into())
    }
}

/// 上游结束后立即释放浏览器读取端。浏览器先退出时留出时间接收最终审计事件。
pub async fn relay(
    outbound: impl std::future::Future<Output = ()>,
    inbound: impl std::future::Future<Output = ()>,
) {
    tokio::pin!(inbound);
    tokio::select! {
        ()=outbound=>{let _=tokio::time::timeout(std::time::Duration::from_secs(5),inbound).await;}
        ()=&mut inbound=>{}
    }
}

/// 统一 UDS Upgrade 与反向 Extended CONNECT 的消息接口。
pub trait Socket:
    Stream<Item = anyhow::Result<ClientFrame>> + Sink<ClientFrame, Error = anyhow::Error> + Unpin + Send
{
}
impl<T> Socket for T where
    T: Stream<Item = anyhow::Result<ClientFrame>>
        + Sink<ClientFrame, Error = anyhow::Error>
        + Unpin
        + Send
{
}
pub type BusinessSocket = Box<dyn Socket>;

/// 使用已经协商完成的 HTTP/2 流，不重复执行 HTTP/1.1 握手。
pub async fn extended_socket(
    io: hyper::upgrade::Upgraded,
    permit: impl Send + Unpin + 'static,
) -> BusinessSocket {
    use tokio_tungstenite::{
        WebSocketStream,
        tungstenite::{
            Message as M,
            protocol::{CloseFrame, Role},
        },
    };
    let ws = WebSocketStream::from_raw_socket(hyper_util::rt::TokioIo::new(io), Role::Client, None)
        .await;
    let ws = ws.sink_map_err(anyhow::Error::from).with(|msg| {
        std::future::ready(Ok::<_, anyhow::Error>(match msg {
            ClientFrame::Text(s) => M::Text(s.into()),
            ClientFrame::Binary(b) => M::Binary(b),
            ClientFrame::Ping(b) => M::Ping(b),
            ClientFrame::Pong(b) => M::Pong(b),
            ClientFrame::Close { code, reason } => M::Close(Some(CloseFrame {
                code: u16::from(code).into(),
                reason: reason.into(),
            })),
        }))
    });
    Box::new(ws.map(move |msg| {
        let _keep = &permit;
        Ok(match msg? {
            M::Text(s) => ClientFrame::Text(s.to_string()),
            M::Binary(b) => ClientFrame::Binary(b),
            M::Ping(b) => ClientFrame::Ping(b),
            M::Pong(b) => ClientFrame::Pong(b),
            M::Close(frame) => ClientFrame::Close {
                code: frame
                    .as_ref()
                    .map_or(reqwest_websocket::CloseCode::Normal, |f| {
                        u16::from(f.code).into()
                    }),
                reason: frame.map(|f| f.reason.to_string()).unwrap_or_default(),
            },
            M::Frame(_) => anyhow::bail!("unexpected raw frame"),
        })
    }))
}

/// 注册签名与本次命令凭据、节点标识和持久化序列号绑定，重放旧请求不能接管新会话。
pub fn registration_statement(
    agent: &str,
    sequence: i64,
    credential: &str,
    platform: &str,
) -> Vec<u8> {
    format!("veydeck-register-v2\n{agent}\n{sequence}\n{credential}\n{platform}").into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::{Duration, timeout};

    /// 类别必须严格匹配，未知请求不能降级到控制连接。
    #[test]
    fn channel_names_and_limits_are_distinct() {
        for (kind, limit) in [
            (Channel::Control, 64),
            (Channel::Interactive, 32),
            (Channel::Bulk, 6),
        ] {
            assert_eq!(Channel::parse(kind.name()), Some(kind));
            let (stream, connection, count) = kind.limits();
            assert_eq!(count, limit);
            assert!(stream <= connection);
        }
        assert_eq!(Channel::parse("unknown"), None);
    }

    /// HTTP/2 连接结束后，不能继续持有旧套接字和建连队列。
    #[tokio::test]
    async fn closing_connection_releases_bridge() {
        let (tx, mut rx) = mpsc::channel::<Channel>(1);
        let bridge = async move {
            let _owner = tx;
            std::future::pending().await
        };
        drive(async { Ok(()) }, bridge).await.unwrap();
        assert_eq!(
            timeout(Duration::from_secs(1), rx.recv()).await.unwrap(),
            None
        );
    }

    /// 即使浏览器没有主动关闭，脚本退出后也要释放会话与在途许可。
    #[tokio::test]
    async fn upstream_close_releases_pending_browser() {
        let (tx, mut rx) = mpsc::channel::<Channel>(1);
        let pending = async move {
            let _sender = tx;
            std::future::pending().await
        };
        timeout(Duration::from_secs(1), relay(pending, async {}))
            .await
            .unwrap();
        assert_eq!(rx.recv().await, None);
    }

    /// 桥接错误需要回传给会话管理器，触发下一次连接。
    #[tokio::test]
    async fn bridge_failure_interrupts_idle_http2() {
        let result = timeout(
            Duration::from_secs(1),
            drive(std::future::pending(), async {
                anyhow::bail!("disconnected")
            }),
        )
        .await
        .unwrap();
        assert_eq!(result.unwrap_err().to_string(), "disconnected");
    }
}
