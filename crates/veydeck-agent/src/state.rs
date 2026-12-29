//! 应用状态：共享依赖（数据库、Docker 客户端等）聚合。

use crate::services::controller_runtime::ControllerRuntime;
use crate::services::process_manager::ProcessManagerRuntime;
use crate::services::system_monitoring::SystemMonitoringRuntime;
use crate::services::websocket;
use crate::types::{ApiError, ApiResult};
use bollard::Docker;
use std::path::Path;
use std::sync::Arc;
use tokio::sync::RwLock;
pub use veydeck_contracts::DbPool;
use veydeck_contracts::types::DockerServiceStatus;

/// `agent` 服务的共享状态，通过 `axum::extract::State` 在所有 `handler` 之间共享。
///
/// `AppState` 实例在服务启动时创建，并使用 `Arc` 进行包裹，以实现在多线程环境下的安全共享。
///
/// # 字段
/// - `server_name`: 服务器的名称，用于日志和标识。
/// - `docker`: 一个可选的 `bollard::Docker` 客户端实例，用于与本地 Docker 守护进程交互。
/// - `metadata_db`: `agent` 服务自身的数据库连接池，用于存储其内部数据（如日志）。
/// - `websocket_sender`: 一个 `tokio::sync::broadcast::Sender`，用于向所有连接的
///   WebSocket 客户端广播通用事件。虽然目前日志订阅已改为独立任务，但此广播通道
///   仍可用于未来的全局通知功能。
pub struct AppState {
    pub server_name: String,
    pub docker: RwLock<Option<Arc<Docker>>>,
    pub docker_status: RwLock<DockerServiceStatus>,
    pub system_monitoring: Arc<SystemMonitoringRuntime>,
    pub process_manager: Arc<ProcessManagerRuntime>,
    pub controller_runtime: Arc<ControllerRuntime>,
    pub metadata_db: DbPool,
    pub websocket_sender: tokio::sync::broadcast::Sender<websocket::WebsocketEvent>,
    pub running_task_ids: tokio::sync::Mutex<std::collections::HashSet<i64>>,
}

impl AppState {
    /// 探测 Docker 守护进程并返回可用客户端与服务状态。
    pub async fn init_docker_state() -> (Option<Arc<Docker>>, DockerServiceStatus) {
        let result = Self::probe_docker().await;
        Self::log_docker_status(None, &result.1);
        result
    }

    /// 只记录实际状态变化，重复探测同一不可用服务时不刷屏。
    fn log_docker_status(previous: Option<&DockerServiceStatus>, status: &DockerServiceStatus) {
        if previous == Some(status) {
            return;
        }
        match status {
            DockerServiceStatus::Available if previous.is_some() => {
                tracing::info!("Docker connection restored")
            }
            DockerServiceStatus::NotInstalled if previous.is_none() => {}
            DockerServiceStatus::NotInstalled => {
                tracing::warn!("Docker unavailable: not installed")
            }
            DockerServiceStatus::PermissionDenied => {
                tracing::warn!("Docker unavailable: permission denied")
            }
            DockerServiceStatus::NotRunning => tracing::warn!("Docker daemon is not running"),
            DockerServiceStatus::Masked => tracing::warn!("Docker service is masked"),
            DockerServiceStatus::Unknown => tracing::warn!("Docker probe failed"),
            DockerServiceStatus::Available => {}
        }
    }

    /// 探测函数不单独告警，由持有前次状态的调用方决定是否需要记录。
    async fn probe_docker() -> (Option<Arc<Docker>>, DockerServiceStatus) {
        let socket_path = Path::new("/var/run/docker.sock");
        // 停止服务后 socket 仍可能由 systemd 监听。先查看服务状态，避免一次只读探测将它拉起。
        if let Some(status) = docker_unit_status().await {
            return (None, status);
        }
        match socket_path.try_exists() {
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                return (None, DockerServiceStatus::PermissionDenied);
            }
            Err(_) => return (None, DockerServiceStatus::Unknown),
            Ok(false) => {
                // 客户端可独立安装，只有 dockerd 才能说明节点上存在可启动的引擎。
                let installed = [
                    "/usr/bin/dockerd",
                    "/usr/local/bin/dockerd",
                    "/usr/sbin/dockerd",
                    "/bin/dockerd",
                ]
                .iter()
                .any(|file| Path::new(file).exists());
                return (
                    None,
                    if installed {
                        DockerServiceStatus::NotRunning
                    } else {
                        DockerServiceStatus::NotInstalled
                    },
                );
            }
            Ok(true) => {}
        }
        // Bollard 0.22 默认使用 API 1.57，协商后会在请求路径中携带版本号。
        // 必须先协商版本，确保 Docker 26、28 及较早的 29.x 使用其支持的 API。
        let probe = async {
            let client = Docker::connect_with_socket_defaults()?
                .negotiate_version()
                .await?;
            client.info().await?;
            Ok::<_, bollard::errors::Error>(client)
        };
        // 服务无响应时及时返回未知状态，避免节点预检和业务目录读取长时间阻塞。
        match tokio::time::timeout(std::time::Duration::from_secs(5), probe).await {
            Ok(Ok(client)) => (Some(Arc::new(client)), DockerServiceStatus::Available),
            Ok(Err(err)) => (
                None,
                classify_docker_error(socket_path, &err.to_string()).await,
            ),
            Err(_) => (None, DockerServiceStatus::Unknown),
        }
    }

    /// 重新探测 Docker 并刷新共享状态中的客户端与状态标记。
    pub async fn refresh_docker_state(&self) -> DockerServiceStatus {
        let (client, status) = Self::probe_docker().await;
        let mut docker_guard = self.docker.write().await;
        *docker_guard = client;
        let mut status_guard = self.docker_status.write().await;
        Self::log_docker_status(Some(&status_guard), &status);
        *status_guard = status.clone();
        status
    }

    /// 获取可用的 Docker 客户端，不可用时返回业务错误。
    pub async fn docker_client(&self) -> ApiResult<Arc<Docker>> {
        if let Some(client) = self.docker.read().await.clone() {
            return Ok(client);
        }
        let status = self.refresh_docker_state().await;
        if status == DockerServiceStatus::Available
            && let Some(client) = self.docker.read().await.clone()
        {
            return Ok(client);
        }
        Err(ApiError::BadRequest(
            "Docker daemon unavailable".to_string(),
        ))
    }

    /// 刷新状态并判断 Docker 是否可用。
    pub async fn docker_available(&self) -> bool {
        self.refresh_docker_state().await == DockerServiceStatus::Available
    }

    /// 刷新并返回当前 Docker 服务状态。
    pub async fn docker_status(&self) -> DockerServiceStatus {
        self.refresh_docker_state().await
    }
}

/// 在 systemd 明确报告服务停止、切换状态或被屏蔽时短路，其他环境由 Docker API 判断。
async fn docker_unit_status() -> Option<DockerServiceStatus> {
    if !Path::new("/run/systemd/system").exists() {
        return None;
    }
    let output = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        tokio::process::Command::new("/usr/bin/systemctl")
            .args([
                "show",
                "docker.service",
                "--property=LoadState,ActiveState,UnitFileState",
            ])
            .kill_on_drop(true)
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    classify_docker_unit(&String::from_utf8_lossy(&output.stdout))
}

/// 开机自启策略与运行状态独立。运行中的服务仍须通过 API 探测，不能仅凭 enabled 放行。
fn classify_docker_unit(properties: &str) -> Option<DockerServiceStatus> {
    if properties.lines().any(|line| {
        matches!(
            line,
            "LoadState=masked" | "UnitFileState=masked" | "UnitFileState=masked-runtime"
        )
    }) {
        return Some(DockerServiceStatus::Masked);
    }
    if properties.lines().any(|line| line == "LoadState=loaded") {
        return properties.lines().find_map(|line| match line {
            "ActiveState=inactive" | "ActiveState=failed" => Some(DockerServiceStatus::NotRunning),
            "ActiveState=activating" | "ActiveState=deactivating" => {
                Some(DockerServiceStatus::Unknown)
            }
            _ => None,
        });
    }
    None
}

/// Docker 停止后可能留下套接字，HTTP 客户端的通用错误会隐藏系统错误码。
async fn classify_docker_error(path: &Path, message: &str) -> DockerServiceStatus {
    let status = map_docker_error(message);
    if status != DockerServiceStatus::Unknown {
        return status;
    }
    match tokio::time::timeout(
        std::time::Duration::from_secs(1),
        tokio::net::UnixStream::connect(path),
    )
    .await
    {
        Ok(Err(err)) => match err.kind() {
            std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::NotFound => {
                DockerServiceStatus::NotRunning
            }
            std::io::ErrorKind::PermissionDenied => DockerServiceStatus::PermissionDenied,
            _ => status,
        },
        _ => status,
    }
}

/// 识别客户端已明确报告的失败原因。
fn map_docker_error(message: &str) -> DockerServiceStatus {
    let lower = message.to_lowercase();
    if lower.contains("permission denied") || lower.contains("os error 13") {
        return DockerServiceStatus::PermissionDenied;
    }
    if lower.contains("connection refused") || lower.contains("is the docker daemon running") {
        return DockerServiceStatus::NotRunning;
    }
    DockerServiceStatus::Unknown
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 禁用自启不影响运行中的引擎，屏蔽则不能提示用户直接启动。
    #[test]
    fn docker_unit_distinguishes_activation_from_boot_policy() {
        for policy in ["enabled", "disabled"] {
            let unit = format!("LoadState=loaded\nUnitFileState={policy}\n");
            assert_eq!(
                classify_docker_unit(&format!("{unit}ActiveState=active")),
                None
            );
            for state in ["inactive", "failed"] {
                assert_eq!(
                    classify_docker_unit(&format!("{unit}ActiveState={state}")),
                    Some(DockerServiceStatus::NotRunning)
                );
            }
            for state in ["activating", "deactivating"] {
                assert_eq!(
                    classify_docker_unit(&format!("{unit}ActiveState={state}")),
                    Some(DockerServiceStatus::Unknown)
                );
            }
        }
        for property in ["LoadState=masked", "UnitFileState=masked-runtime"] {
            assert_eq!(
                classify_docker_unit(property),
                Some(DockerServiceStatus::Masked)
            );
        }
        assert_eq!(
            classify_docker_unit("LoadState=not-found\nActiveState=inactive"),
            None
        );
    }

    /// 模拟停止服务后残留的 socket，区分连接被拒绝和未知协议错误。
    #[tokio::test]
    async fn stale_socket_is_not_running() {
        let path = std::env::temp_dir().join(format!("veydeck-test-{}.sock", std::process::id()));
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        assert_eq!(
            classify_docker_error(&path, "transport").await,
            DockerServiceStatus::Unknown
        );
        drop(listener);
        assert_eq!(
            classify_docker_error(&path, "transport").await,
            DockerServiceStatus::NotRunning
        );
        assert_eq!(
            classify_docker_error(&path, "permission denied").await,
            DockerServiceStatus::PermissionDenied
        );
        std::fs::remove_file(path).unwrap();
    }
}
