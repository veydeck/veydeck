//! 套件工作负载流量取证服务：基于 Linux AF_PACKET 原始套接字捕获端口流量并生成 PCAP。

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};

use anyhow::Context;
use tokio::fs::File;
use tokio::io::{AsyncSeekExt, AsyncWriteExt};
use tokio::sync::{Mutex, mpsc, oneshot};
use tokio::task::{JoinHandle, JoinSet};

pub const PCAP_DEFAULT_DURATION_SECS: u64 = 300;
const PCAP_MAX_BYTES: u64 = 512 * 1024 * 1024;
const PCAP_QUEUE_FRAMES: usize = 1000;
pub const PCAP_BUFFER_BYTES: usize = 128 * 1024;

/// 开放与套件一致的七档时长，最长半小时。
pub fn valid_pcap_duration(seconds: u64) -> bool {
    matches!(seconds, 30 | 60 | 180 | 300 | 600 | 900 | 1800)
}

/// 待领取的匿名文件只保留句柄，领取、超时或清理后由系统释放。
#[derive(Debug)]
pub struct PcapOutput {
    pub file: File,
    pub len: u64,
    pub size_limited: bool,
}

const PCAP_COMPLETED_RETENTION_SECS: u64 = 300;

#[cfg(target_os = "linux")]
struct InterfaceListener {
    interface: String,
    async_fd: tokio::io::unix::AsyncFd<std::os::fd::OwnedFd>,
}

#[derive(Debug, Clone)]
struct RawPacketFrame {
    timestamp_sec: u32,
    timestamp_usec: u32,
    payload: Vec<u8>,
}

struct PcapSlot {
    suite_instance_id: Option<String>,
    workload_id: Option<String>,
    pcap_writer_tx: mpsc::Sender<RawPacketFrame>,
    cancel_tx: Option<oneshot::Sender<()>>,
    done_rx: oneshot::Receiver<anyhow::Result<PcapOutput>>,
    watchdog_cancel_tx: Option<oneshot::Sender<()>>,
}

/// 抓包端点使用的传输协议。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CaptureTransport {
    Tcp,
    Udp,
}

/// 由工作负载所有权校验后传入抓包服务的命名端点。
#[derive(Debug, Clone)]
pub struct CaptureEndpoint {
    pub endpoint_id: String,
    pub host_port: u16,
    pub transport: CaptureTransport,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct PortKey {
    transport: CaptureTransport,
    port: u16,
}

/// Agent 内部共享的原生抓包分发中心。
#[derive(Clone)]
pub struct PcapMuxHub {
    active_slots: Arc<Mutex<HashMap<String, PcapSlot>>>,
    port_index: Arc<Mutex<HashMap<PortKey, String>>>,
    global_listener_handle: Arc<Mutex<Option<JoinHandle<()>>>>,
}

static GLOBAL_PCAP_HUB: OnceLock<PcapMuxHub> = OnceLock::new();

impl PcapMuxHub {
    /// 返回进程内全局抓包分发中心。
    pub fn global() -> &'static Self {
        GLOBAL_PCAP_HUB.get_or_init(Self::new)
    }

    fn new() -> Self {
        Self {
            active_slots: Arc::new(Mutex::new(HashMap::new())),
            port_index: Arc::new(Mutex::new(HashMap::new())),
            global_listener_handle: Arc::new(Mutex::new(None)),
        }
    }

    /// 启动指定宿主机端口的抓包任务。
    pub async fn start_capture(&self, capture_id: String, port: u16) -> anyhow::Result<()> {
        self.start_capture_for_workload(
            capture_id,
            vec![CaptureEndpoint {
                endpoint_id: "tcp".to_string(),
                host_port: port,
                transport: CaptureTransport::Tcp,
            }],
            None,
            None,
            PCAP_DEFAULT_DURATION_SECS,
        )
        .await
    }

    /// 启动指定工作负载宿主机端口的抓包任务。
    pub async fn start_capture_for_workload(
        &self,
        capture_id: String,
        endpoints: Vec<CaptureEndpoint>,
        suite_instance_id: Option<String>,
        workload_id: Option<String>,
        duration_seconds: u64,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            valid_pcap_duration(duration_seconds),
            "invalid capture duration"
        );
        if endpoints.is_empty() {
            anyhow::bail!("at least one capture endpoint is required");
        }
        let endpoint_keys = endpoints
            .iter()
            .map(|endpoint| PortKey {
                transport: endpoint.transport,
                port: endpoint.host_port,
            })
            .collect::<HashSet<_>>();
        if endpoint_keys.len() != endpoints.len() {
            anyhow::bail!("capture endpoints contain duplicate transport/port bindings");
        }
        let mut port_index = self.port_index.lock().await;
        if let Some(key) = endpoint_keys
            .iter()
            .find(|key| port_index.contains_key(key))
        {
            anyhow::bail!(
                "capture already active on {}/{}",
                key.port,
                transport_name(key.transport)
            );
        }

        let (pcap_tx, pcap_rx) = mpsc::channel::<RawPacketFrame>(PCAP_QUEUE_FRAMES);
        let (cancel_tx, cancel_rx) = oneshot::channel::<()>();
        let (done_tx, done_rx) = oneshot::channel::<anyhow::Result<PcapOutput>>();
        let (watchdog_cancel_tx, watchdog_cancel_rx) = oneshot::channel();
        let writer = pcap_tx.clone();
        self.active_slots.lock().await.insert(
            capture_id.clone(),
            PcapSlot {
                suite_instance_id,
                workload_id,
                pcap_writer_tx: pcap_tx,
                cancel_tx: Some(cancel_tx),
                done_rx,
                watchdog_cancel_tx: Some(watchdog_cancel_tx),
            },
        );
        for key in &endpoint_keys {
            port_index.insert(*key, capture_id.clone());
        }
        drop(port_index);

        tokio::spawn(async move {
            let result = run_pcap_writer(pcap_rx, cancel_rx, PCAP_MAX_BYTES).await;
            let _ = done_tx.send(result);
        });
        let watched_id = capture_id.clone();
        let hub = self.clone();
        tokio::spawn(async move {
            // 写入器达到大小上限时立即释放端点，保留领取窗口。
            tokio::select! {
                _ = tokio::time::sleep(std::time::Duration::from_secs(duration_seconds)) => {}
                _ = writer.closed() => {}
                _ = watchdog_cancel_rx => return,
            }
            hub.complete_capture(&watched_id).await;
        });

        if let Err(err) = self.ensure_global_listener().await {
            if let Some(slot) = self.active_slots.lock().await.remove(&capture_id) {
                if let Some(cancel_tx) = slot.cancel_tx {
                    let _ = cancel_tx.send(());
                }
                if let Some(watchdog_cancel_tx) = slot.watchdog_cancel_tx {
                    let _ = watchdog_cancel_tx.send(());
                }
            }
            self.port_index
                .lock()
                .await
                .retain(|_, current_capture_id| current_capture_id != &capture_id);
            return Err(err);
        }
        Ok(())
    }

    /// 停止指定抓包任务并返回可流式读取的 PCAP 文件。
    pub async fn stop_capture(&self, capture_id: &str) -> anyhow::Result<PcapOutput> {
        let Some(mut slot) = self.active_slots.lock().await.remove(capture_id) else {
            anyhow::bail!("pcap capture not found: {capture_id}");
        };
        self.release_capture_ports(capture_id).await;
        if let Some(cancel_tx) = slot.cancel_tx.take() {
            let _ = cancel_tx.send(());
        }
        if let Some(watchdog_cancel_tx) = slot.watchdog_cancel_tx {
            let _ = watchdog_cancel_tx.send(());
        }

        slot.done_rx
            .await
            .context("pcap writer stopped before returning capture data")?
    }

    /// 已完成但尚未领取的文件不应让监听器继续运行。
    async fn release_capture_ports(&self, capture_id: &str) {
        let mut index = self.port_index.lock().await;
        index.retain(|_, current| current != capture_id);
        if index.is_empty()
            && let Some(handle) = self.global_listener_handle.lock().await.take()
        {
            handle.abort();
            tracing::debug!("Pcap raw socket listener stopped because no captures remain");
        }
    }

    /// 仅报告调用者自己的会话是否结束，不暴露其他工作负载的状态。
    pub async fn capture_completed_owned(
        &self,
        capture_id: &str,
        suite_instance_id: &str,
        workload_id: &str,
    ) -> Option<bool> {
        let slots = self.active_slots.lock().await;
        let slot = slots.get(capture_id)?;
        (slot.suite_instance_id.as_deref() == Some(suite_instance_id)
            && slot.workload_id.as_deref() == Some(workload_id))
        .then_some(slot.cancel_tx.is_none())
    }

    /// 到达时间或大小上限后停止写入，保留独立的五分钟领取窗口。
    async fn complete_capture(&self, capture_id: &str) {
        let mut slots = self.active_slots.lock().await;
        let Some(slot) = slots.get_mut(capture_id) else {
            return;
        };
        if let Some(cancel_tx) = slot.cancel_tx.take() {
            let _ = cancel_tx.send(());
        }
        slot.watchdog_cancel_tx = None;
        drop(slots);

        self.release_capture_ports(capture_id).await;
        let capture_id = capture_id.to_string();
        let hub = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(
                PCAP_COMPLETED_RETENTION_SECS,
            ))
            .await;
            hub.discard_completed_capture(&capture_id).await;
        });
    }

    async fn discard_completed_capture(&self, capture_id: &str) {
        let mut slots = self.active_slots.lock().await;
        let is_completed = slots
            .get(capture_id)
            .is_some_and(|slot| slot.cancel_tx.is_none());
        let slot = is_completed.then(|| slots.remove(capture_id)).flatten();
        drop(slots);
        if let Some(slot) = slot {
            let _ = slot.done_rx.await;
            tracing::warn!(capture_id, "Discarded unclaimed completed pcap capture");
        }
    }

    /// 仅在抓包任务属于指定套件实例和工作负载时停止并返回数据。
    pub async fn stop_capture_owned(
        &self,
        capture_id: &str,
        suite_instance_id: &str,
        workload_id: &str,
    ) -> anyhow::Result<PcapOutput> {
        {
            let slots = self.active_slots.lock().await;
            let Some(slot) = slots.get(capture_id) else {
                anyhow::bail!("pcap capture not found: {capture_id}");
            };
            if slot.suite_instance_id.as_deref() != Some(suite_instance_id)
                || slot.workload_id.as_deref() != Some(workload_id)
            {
                anyhow::bail!("pcap capture does not belong to suite workload");
            }
        }
        self.stop_capture(capture_id).await
    }

    /// 停止指定套件实例下的所有抓包任务，返回已停止的抓包 ID。
    pub async fn stop_captures_for_suite_instance(&self, suite_instance_id: &str) -> Vec<String> {
        let captures = {
            let slots = self.active_slots.lock().await;
            slots
                .iter()
                .filter(|(_, slot)| slot.suite_instance_id.as_deref() == Some(suite_instance_id))
                .map(|(capture_id, _)| capture_id.clone())
                .collect::<Vec<_>>()
        };

        let mut stopped = Vec::new();
        for capture_id in captures {
            match self.stop_capture(&capture_id).await {
                Ok(_) => {
                    tracing::info!(
                        capture_id = %capture_id,
                        "Stopped suite workload pcap capture during cleanup"
                    );
                    stopped.push(capture_id);
                }
                Err(err) => {
                    tracing::warn!(
                        capture_id = %capture_id,
                        error = %err,
                        "Failed to stop suite workload pcap capture during cleanup"
                    )
                }
            }
        }
        stopped
    }

    /// 停止并丢弃指定套件工作负载下的全部抓包任务。
    pub async fn stop_captures_for_workload(
        &self,
        suite_instance_id: &str,
        workload_id: &str,
    ) -> Vec<String> {
        let captures = {
            let slots = self.active_slots.lock().await;
            slots
                .iter()
                .filter(|(_, slot)| {
                    slot.suite_instance_id.as_deref() == Some(suite_instance_id)
                        && slot.workload_id.as_deref() == Some(workload_id)
                })
                .map(|(capture_id, _)| capture_id.clone())
                .collect::<Vec<_>>()
        };

        let mut stopped = Vec::new();
        for capture_id in captures {
            match self.stop_capture(&capture_id).await {
                Ok(_) => {
                    tracing::info!(
                        capture_id = %capture_id,
                        "Stopped suite workload pcap capture during workload cleanup"
                    );
                    stopped.push(capture_id);
                }
                Err(err) => {
                    tracing::warn!(
                        capture_id = %capture_id,
                        error = %err,
                        "Suite workload pcap payload was unavailable during workload cleanup"
                    );
                    stopped.push(capture_id);
                }
            }
        }
        stopped
    }

    async fn ensure_global_listener(&self) -> anyhow::Result<()> {
        let mut handle_lock = self.global_listener_handle.lock().await;
        if handle_lock.is_some() {
            return Ok(());
        }
        let active_slots = self.active_slots.clone();
        let port_index = self.port_index.clone();
        let listeners = prepare_interface_listeners().await?;
        let handle = tokio::spawn(async move {
            if let Err(err) =
                run_global_raw_socket_listener(active_slots, port_index, listeners).await
            {
                tracing::error!(error = %err, "Pcap raw socket listener failed");
            }
        });
        *handle_lock = Some(handle);
        Ok(())
    }
}

/// 先检查整条记录能否写入，避免在 PCAP 记录中途截断。
async fn run_pcap_writer(
    mut pcap_rx: mpsc::Receiver<RawPacketFrame>,
    mut cancel_rx: oneshot::Receiver<()>,
    max_bytes: u64,
) -> anyhow::Result<PcapOutput> {
    let raw = tokio::task::spawn_blocking(tempfile::tempfile).await??;
    let mut file = tokio::io::BufWriter::with_capacity(PCAP_BUFFER_BYTES, File::from_std(raw));
    let header = pcap_global_header();
    let mut written = header.len() as u64;
    file.write_all(&header).await?;
    let size_limited = loop {
        tokio::select! {
            biased;
            _ = &mut cancel_rx => break false,
            frame = pcap_rx.recv() => {
                let Some(frame) = frame else { break false };
                let record_bytes = 16 + frame.payload.len() as u64;
                if written + record_bytes > max_bytes {
                    break true;
                }
                let len = frame.payload.len() as u32;
                file.write_all(&frame.timestamp_sec.to_ne_bytes()).await?;
                file.write_all(&frame.timestamp_usec.to_ne_bytes()).await?;
                file.write_all(&len.to_ne_bytes()).await?;
                file.write_all(&len.to_ne_bytes()).await?;
                file.write_all(&frame.payload).await?;
                written += record_bytes;
                if written == max_bytes {
                    break true;
                }
            }
        }
    };
    drop(pcap_rx);
    file.flush().await?;
    let mut file = file.into_inner();
    file.rewind().await?;
    Ok(PcapOutput {
        file,
        len: written,
        size_limited,
    })
}

fn pcap_global_header() -> [u8; 24] {
    let mut header = [0u8; 24];
    header[0..4].copy_from_slice(&0xa1b2c3d4u32.to_ne_bytes());
    header[4..6].copy_from_slice(&2u16.to_ne_bytes());
    header[6..8].copy_from_slice(&4u16.to_ne_bytes());
    header[8..12].copy_from_slice(&0i32.to_ne_bytes());
    header[12..16].copy_from_slice(&0u32.to_ne_bytes());
    header[16..20].copy_from_slice(&65535u32.to_ne_bytes());
    header[20..24].copy_from_slice(&101u32.to_ne_bytes());
    header
}

fn parse_ip_and_ports(packet: &[u8]) -> Option<(CaptureTransport, u16, u16, usize)> {
    if packet.len() < 20 {
        return None;
    }

    let mut ip_start = None;
    if packet.len() >= 34 {
        let ether_type = u16::from_be_bytes([packet[12], packet[13]]);
        let version = packet[14] >> 4;
        if matches!(ether_type, 0x0800 | 0x86dd) && matches!(version, 4 | 6) {
            ip_start = Some(14);
        }
    }

    if ip_start.is_none() && packet.len() >= 36 {
        let proto = u16::from_be_bytes([packet[14], packet[15]]);
        let version = packet[16] >> 4;
        if matches!(proto, 0x0800 | 0x86dd) && matches!(version, 4 | 6) {
            ip_start = Some(16);
        }
    }

    let offset = ip_start?;
    let ip_packet = &packet[offset..];
    let (transport, transport_offset) = match ip_packet.first().map(|value| value >> 4)? {
        4 => {
            if ip_packet.len() < 20 {
                return None;
            }
            let fragment = u16::from_be_bytes([ip_packet[6], ip_packet[7]]) & 0x1fff;
            if fragment != 0 {
                return None;
            }
            let transport = ip_transport(ip_packet[9])?;
            let ihl = (ip_packet[0] & 0x0f) as usize * 4;
            (transport, ihl)
        }
        6 => {
            if ip_packet.len() < 40 {
                return None;
            }
            (ip_transport(ip_packet[6])?, 40)
        }
        _ => return None,
    };
    if ip_packet.len() < transport_offset + 4 {
        return None;
    }
    let segment = &ip_packet[transport_offset..];
    let src_port = u16::from_be_bytes([segment[0], segment[1]]);
    let dst_port = u16::from_be_bytes([segment[2], segment[3]]);
    Some((transport, src_port, dst_port, offset))
}

fn ip_transport(protocol: u8) -> Option<CaptureTransport> {
    match protocol {
        6 => Some(CaptureTransport::Tcp),
        17 => Some(CaptureTransport::Udp),
        _ => None,
    }
}

fn transport_name(transport: CaptureTransport) -> &'static str {
    match transport {
        CaptureTransport::Tcp => "tcp",
        CaptureTransport::Udp => "udp",
    }
}

async fn run_global_raw_socket_listener(
    active_slots: Arc<Mutex<HashMap<String, PcapSlot>>>,
    port_index: Arc<Mutex<HashMap<PortKey, String>>>,
    listeners: Vec<InterfaceListener>,
) -> anyhow::Result<()> {
    #[cfg(target_os = "linux")]
    {
        let interfaces = listeners
            .iter()
            .map(|listener| listener.interface.clone())
            .collect::<Vec<_>>();
        tracing::debug!(count = interfaces.len(), "Capture interfaces selected");

        let mut join_set = JoinSet::new();
        for listener in listeners {
            let active_slots = active_slots.clone();
            let port_index = port_index.clone();
            join_set.spawn(async move {
                run_interface_raw_socket_listener(listener, active_slots, port_index).await
            });
        }

        while let Some(result) = join_set.join_next().await {
            match result {
                Ok(Ok(())) => {}
                Ok(Err(err)) => tracing::error!(error = %err, "Pcap interface listener failed"),
                Err(err) => tracing::error!(error = %err, "Pcap interface listener task failed"),
            }
        }
        Ok(())
    }

    #[cfg(not(target_os = "linux"))]
    {
        let _ = active_slots;
        let _ = port_index;
        let _ = listeners;
        anyhow::bail!("pcap capture is only supported on Linux");
    }
}

#[cfg(target_os = "linux")]
async fn prepare_interface_listeners() -> anyhow::Result<Vec<InterfaceListener>> {
    let interfaces = capture_interfaces().await?;
    if interfaces.is_empty() {
        anyhow::bail!("no host network interface is eligible for pcap capture");
    }

    let mut listeners = Vec::new();
    let mut failures = Vec::new();
    for interface in interfaces {
        match open_interface_raw_socket(&interface) {
            Ok(async_fd) => listeners.push(InterfaceListener {
                interface,
                async_fd,
            }),
            Err(err) => failures.push(format!("{interface}: {err:#}")),
        }
    }

    if listeners.is_empty() {
        anyhow::bail!(
            "failed to bind pcap raw socket to host interfaces: {}",
            failures.join("; ")
        );
    }
    if !failures.is_empty() {
        tracing::warn!(count = failures.len(), "Capture interfaces skipped");
    }
    Ok(listeners)
}

#[cfg(not(target_os = "linux"))]
async fn prepare_interface_listeners() -> anyhow::Result<Vec<()>> {
    anyhow::bail!("pcap capture is only supported on Linux");
}

#[cfg(target_os = "linux")]
async fn capture_interfaces() -> anyhow::Result<Vec<String>> {
    let mut entries = tokio::fs::read_dir("/sys/class/net")
        .await
        .context("failed to read network interfaces")?;
    let mut interfaces = Vec::new();
    while let Some(entry) = entries.next_entry().await? {
        let name = entry.file_name().to_string_lossy().to_string();
        if is_excluded_capture_interface(&name) {
            continue;
        }
        let operstate = tokio::fs::read_to_string(format!("/sys/class/net/{name}/operstate"))
            .await
            .unwrap_or_default();
        if !matches!(operstate.trim(), "up" | "unknown") {
            continue;
        }
        interfaces.push(name);
    }
    interfaces.sort();
    Ok(interfaces)
}

#[cfg(target_os = "linux")]
fn is_excluded_capture_interface(name: &str) -> bool {
    name == "lo"
        || name.starts_with("docker")
        || name.starts_with("br-")
        || name.starts_with("veth")
        || name.starts_with("cni")
        || name.starts_with("flannel")
        || name.starts_with("virbr")
        || name.starts_with("kube")
        || name.starts_with("tun")
        || name.starts_with("tap")
}

#[cfg(target_os = "linux")]
fn open_interface_raw_socket(
    interface: &str,
) -> anyhow::Result<tokio::io::unix::AsyncFd<std::os::fd::OwnedFd>> {
    use std::ffi::CString;
    use std::mem;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

    let raw_fd = unsafe {
        libc::socket(
            libc::PF_PACKET,
            libc::SOCK_RAW,
            (libc::ETH_P_ALL as u16).to_be() as i32,
        )
    };
    if raw_fd < 0 {
        return Err(std::io::Error::last_os_error()).context(
            "failed to open PF_PACKET socket; agent requires cap_net_raw or root for pcap",
        );
    }
    let fd = unsafe { OwnedFd::from_raw_fd(raw_fd) };

    let interface_c = CString::new(interface).context("invalid interface name")?;
    let if_index = unsafe { libc::if_nametoindex(interface_c.as_ptr()) };
    if if_index == 0 {
        return Err(std::io::Error::last_os_error())
            .with_context(|| format!("failed to resolve interface index for {interface}"));
    }

    let mut addr: libc::sockaddr_ll = unsafe { mem::zeroed() };
    addr.sll_family = libc::AF_PACKET as libc::c_ushort;
    addr.sll_protocol = (libc::ETH_P_ALL as u16).to_be();
    addr.sll_ifindex = if_index as i32;
    let bind_result = unsafe {
        libc::bind(
            fd.as_raw_fd(),
            &addr as *const libc::sockaddr_ll as *const libc::sockaddr,
            mem::size_of::<libc::sockaddr_ll>() as libc::socklen_t,
        )
    };
    if bind_result < 0 {
        return Err(std::io::Error::last_os_error())
            .with_context(|| format!("failed to bind raw socket to {interface}"));
    }

    let flags = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETFL) };
    if flags >= 0 {
        let _ = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) };
    }

    tokio::io::unix::AsyncFd::new(fd).context("failed to register raw socket with tokio")
}

#[cfg(target_os = "linux")]
async fn run_interface_raw_socket_listener(
    listener: InterfaceListener,
    active_slots: Arc<Mutex<HashMap<String, PcapSlot>>>,
    port_index: Arc<Mutex<HashMap<PortKey, String>>>,
) -> anyhow::Result<()> {
    use std::os::fd::AsRawFd;

    let InterfaceListener {
        interface,
        async_fd,
    } = listener;
    let mut buf = vec![0u8; 65535];

    loop {
        let mut guard = async_fd.readable().await?;
        match guard.try_io(|inner| {
            let result = unsafe {
                libc::recv(
                    inner.as_raw_fd(),
                    buf.as_mut_ptr() as *mut libc::c_void,
                    buf.len(),
                    0,
                )
            };
            if result < 0 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(result as usize)
            }
        }) {
            Ok(Ok(bytes_read)) => {
                if let Some((transport, src_port, dst_port, ip_offset)) =
                    parse_ip_and_ports(&buf[..bytes_read])
                {
                    let capture_id = {
                        let port_index = port_index.lock().await;
                        port_index
                            .get(&PortKey {
                                transport,
                                port: src_port,
                            })
                            .or_else(|| {
                                port_index.get(&PortKey {
                                    transport,
                                    port: dst_port,
                                })
                            })
                            .cloned()
                    };
                    if let Some(capture_id) = capture_id {
                        let now = chrono::Utc::now();
                        let frame = RawPacketFrame {
                            timestamp_sec: now.timestamp() as u32,
                            timestamp_usec: now.timestamp_subsec_micros(),
                            payload: buf[ip_offset..bytes_read].to_vec(),
                        };
                        let slots = active_slots.lock().await;
                        if let Some(slot) = slots.get(&capture_id) {
                            let _ = slot.pcap_writer_tx.try_send(frame);
                        }
                    }
                }
            }
            Ok(Err(err)) if err.kind() == std::io::ErrorKind::WouldBlock => {}
            Ok(Err(err)) => {
                return Err(err).with_context(|| format!("failed to read from {interface}"));
            }
            Err(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CaptureTransport, PcapMuxHub, PcapSlot, PortKey, RawPacketFrame, parse_ip_and_ports,
    };
    use tokio::sync::{mpsc, oneshot};

    /// 创建没有流量的已完成会话，不依赖系统抓包权限。
    async fn empty_capture() -> super::PcapOutput {
        let (_, rx) = mpsc::channel(1);
        let (_, cancel) = oneshot::channel();
        super::run_pcap_writer(rx, cancel, super::PCAP_MAX_BYTES)
            .await
            .unwrap()
    }

    /// 验证文件头、记录头、完整帧的边界及提前关闭接收队列。
    #[tokio::test]
    async fn writer_limits_complete_records() {
        use tokio::io::AsyncReadExt;
        for (limit, expected, limited) in [
            (43, 24, true),
            (44, 44, true),
            (63, 44, true),
            (64, 64, true),
            (65, 64, false),
        ] {
            let (tx, rx) = mpsc::channel(2);
            let (_cancel, cancel) = oneshot::channel();
            for _ in 0..2 {
                tx.send(RawPacketFrame {
                    timestamp_sec: 1,
                    timestamp_usec: 0,
                    payload: vec![42; 4],
                })
                .await
                .unwrap();
            }
            drop(tx);
            let mut out = super::run_pcap_writer(rx, cancel, limit).await.unwrap();
            let mut bytes = Vec::new();
            out.file.read_to_end(&mut bytes).await.unwrap();
            assert_eq!(bytes.len() as u64, out.len);
            assert_eq!(out.len, expected);
            assert_eq!(out.size_limited, limited);
            assert_eq!(&bytes[..24], &super::pcap_global_header());
        }
    }

    /// 用固定长度的合成记录写满真实上限，仅在显式执行大文件测试时占用磁盘。
    #[tokio::test]
    #[ignore = "需要 512 MiB 临时磁盘空间"]
    async fn writer_stops_at_512_mib() {
        let (tx, rx) = mpsc::channel(super::PCAP_QUEUE_FRAMES);
        let (_cancel, cancel) = oneshot::channel();
        let writer = tokio::spawn(super::run_pcap_writer(rx, cancel, super::PCAP_MAX_BYTES));
        // 最后一条记录为全局文件头让出 24 字节，恰好写满 512 MiB。
        for index in 0..8192 {
            let len = if index == 8191 {
                65536 - 16 - 24
            } else {
                65536 - 16
            };
            tx.send(RawPacketFrame {
                timestamp_sec: 1,
                timestamp_usec: 0,
                payload: vec![42; len],
            })
            .await
            .unwrap();
        }
        drop(tx);
        let output = writer.await.unwrap().unwrap();
        assert!(output.size_limited);
        assert_eq!(output.len, 536_870_912);
        assert_eq!(output.file.metadata().await.unwrap().len(), output.len);
    }

    async fn insert_completed_capture(
        hub: &PcapMuxHub,
        capture_id: &str,
        suite_instance_id: &str,
        workload_id: &str,
    ) {
        let (writer_tx, _writer_rx) = mpsc::channel::<RawPacketFrame>(1);
        let (done_tx, done_rx) = oneshot::channel();
        done_tx.send(Ok(empty_capture().await)).unwrap();
        hub.active_slots.lock().await.insert(
            capture_id.to_string(),
            PcapSlot {
                suite_instance_id: Some(suite_instance_id.to_string()),
                workload_id: Some(workload_id.to_string()),
                pcap_writer_tx: writer_tx,
                cancel_tx: None,
                done_rx,
                watchdog_cancel_tx: None,
            },
        );
    }

    fn ethernet_ipv4(protocol: u8, source: u16, destination: u16) -> Vec<u8> {
        let mut packet = vec![0_u8; 14 + 20 + 8];
        packet[12..14].copy_from_slice(&0x0800_u16.to_be_bytes());
        packet[14] = 0x45;
        packet[23] = protocol;
        packet[34..36].copy_from_slice(&source.to_be_bytes());
        packet[36..38].copy_from_slice(&destination.to_be_bytes());
        packet
    }

    fn ethernet_ipv6(protocol: u8, source: u16, destination: u16) -> Vec<u8> {
        let mut packet = vec![0_u8; 14 + 40 + 8];
        packet[12..14].copy_from_slice(&0x86dd_u16.to_be_bytes());
        packet[14] = 0x60;
        packet[20] = protocol;
        packet[54..56].copy_from_slice(&source.to_be_bytes());
        packet[56..58].copy_from_slice(&destination.to_be_bytes());
        packet
    }

    #[test]
    fn parses_ipv4_tcp_and_udp_bindings() {
        assert_eq!(
            parse_ip_and_ports(&ethernet_ipv4(6, 50_000, 8080)),
            Some((CaptureTransport::Tcp, 50_000, 8080, 14))
        );
        assert_eq!(
            parse_ip_and_ports(&ethernet_ipv4(17, 53, 40_000)),
            Some((CaptureTransport::Udp, 53, 40_000, 14))
        );
    }

    #[test]
    fn parses_ipv6_tcp_and_udp_bindings() {
        assert_eq!(
            parse_ip_and_ports(&ethernet_ipv6(6, 50_001, 445)),
            Some((CaptureTransport::Tcp, 50_001, 445, 14))
        );
        assert_eq!(
            parse_ip_and_ports(&ethernet_ipv6(17, 53, 50_002)),
            Some((CaptureTransport::Udp, 53, 50_002, 14))
        );
    }

    #[test]
    fn rejects_non_initial_ipv4_fragments_and_unknown_protocols() {
        let mut fragment = ethernet_ipv4(6, 1234, 8080);
        fragment[20..22].copy_from_slice(&1_u16.to_be_bytes());
        assert_eq!(parse_ip_and_ports(&fragment), None);
        assert_eq!(parse_ip_and_ports(&ethernet_ipv4(1, 0, 0)), None);
    }

    /// 使用虚拟时钟验证三十分钟时限与五分钟领取期分别计时，不打开真实抓包设备。
    #[tokio::test(start_paused = true)]
    async fn capture_watchdog_uses_selected_duration_and_separate_retention() {
        use tokio::time::{Duration, advance};
        let hub = PcapMuxHub::new();
        *hub.global_listener_handle.lock().await = Some(tokio::spawn(std::future::pending::<()>()));
        hub.start_capture_for_workload(
            "test".into(),
            vec![super::CaptureEndpoint {
                endpoint_id: "main".into(),
                host_port: 8080,
                transport: CaptureTransport::Tcp,
            }],
            Some("suite".into()),
            Some("workload".into()),
            1800,
        )
        .await
        .unwrap();
        tokio::task::yield_now().await;
        for (elapsed, expected) in [
            (300, Some(false)),
            (1499, Some(false)),
            (1, Some(true)),
            (299, Some(true)),
            (1, None),
        ] {
            advance(Duration::from_secs(elapsed)).await;
            tokio::task::yield_now().await;
            assert_eq!(
                hub.capture_completed_owned("test", "suite", "workload")
                    .await,
                expected
            );
        }
        assert!(hub.port_index.lock().await.is_empty());
        assert!(hub.global_listener_handle.lock().await.is_none());
    }

    #[tokio::test]
    async fn timed_out_capture_remains_available_to_finish() {
        let hub = PcapMuxHub::new();
        let (writer_tx, _writer_rx) = mpsc::channel::<RawPacketFrame>(1);
        let (cancel_tx, cancel_rx) = oneshot::channel();
        let (done_tx, done_rx) = oneshot::channel();
        let (watchdog_cancel_tx, _watchdog_cancel_rx) = oneshot::channel();
        done_tx.send(Ok(empty_capture().await)).unwrap();

        hub.active_slots.lock().await.insert(
            "capture-1".to_string(),
            PcapSlot {
                suite_instance_id: Some("suite-1".to_string()),
                workload_id: Some("workload-1".to_string()),
                pcap_writer_tx: writer_tx,
                cancel_tx: Some(cancel_tx),
                done_rx,
                watchdog_cancel_tx: Some(watchdog_cancel_tx),
            },
        );
        hub.port_index.lock().await.insert(
            PortKey {
                transport: CaptureTransport::Tcp,
                port: 445,
            },
            "capture-1".to_string(),
        );

        assert_eq!(
            hub.capture_completed_owned("capture-1", "suite-1", "workload-1")
                .await,
            Some(false)
        );
        assert_eq!(
            hub.capture_completed_owned("capture-1", "suite-2", "workload-1")
                .await,
            None
        );
        hub.complete_capture("capture-1").await;
        assert_eq!(
            hub.capture_completed_owned("capture-1", "suite-1", "workload-1")
                .await,
            Some(true)
        );

        assert!(cancel_rx.await.is_ok());
        assert!(hub.port_index.lock().await.is_empty());
        let bytes = hub
            .stop_capture_owned("capture-1", "suite-1", "workload-1")
            .await
            .unwrap();
        assert_eq!(bytes.len, 24);
    }

    #[tokio::test]
    async fn workload_cleanup_only_discards_owned_captures() {
        let hub = PcapMuxHub::new();
        insert_completed_capture(&hub, "capture-1", "suite-1", "workload-1").await;
        insert_completed_capture(&hub, "capture-2", "suite-1", "workload-2").await;
        insert_completed_capture(&hub, "capture-3", "suite-2", "workload-1").await;

        let stopped = hub
            .stop_captures_for_workload("suite-1", "workload-1")
            .await;

        assert_eq!(stopped, vec!["capture-1"]);
        let slots = hub.active_slots.lock().await;
        assert!(!slots.contains_key("capture-1"));
        assert!(slots.contains_key("capture-2"));
        assert!(slots.contains_key("capture-3"));
    }

    #[tokio::test]
    async fn writer_failure_still_releases_the_last_global_listener() {
        let hub = PcapMuxHub::new();
        let (writer_tx, _writer_rx) = mpsc::channel::<RawPacketFrame>(1);
        let (done_tx, done_rx) = oneshot::channel();
        done_tx.send(Err(anyhow::anyhow!("writer failed"))).unwrap();
        hub.active_slots.lock().await.insert(
            "capture-1".to_string(),
            PcapSlot {
                suite_instance_id: Some("suite-1".to_string()),
                workload_id: Some("workload-1".to_string()),
                pcap_writer_tx: writer_tx,
                cancel_tx: None,
                done_rx,
                watchdog_cancel_tx: None,
            },
        );
        *hub.global_listener_handle.lock().await = Some(tokio::spawn(std::future::pending::<()>()));

        let error = hub.stop_capture("capture-1").await.unwrap_err();

        assert!(error.to_string().contains("writer failed"));
        assert!(hub.global_listener_handle.lock().await.is_none());
    }
}
