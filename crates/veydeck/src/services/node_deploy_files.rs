//! SSH 部署前准备同一目标平台的 Agent 与命令行工具，避免中断服务后才发现缺包。

use super::node_deploy::{DeployProgressSender, report_progress};
use super::node_precheck::{
    NodePrecheckInput, detect_platform, inspect_remote_agent, normalize_controller_url,
};
use super::node_target_guard::{detect_veydeck_service, node_conflict_message, open_ssh_session};
use crate::state::DbPool;
use crate::types::{ApiError, ApiResult};
use std::fs::File;
use std::io::{Cursor, Read, Seek};
use veydeck_upgrade::{current_target_triple, target_triple::validate_binary_platform};

/// 本地文件持有已检查的句柄，异构文件持有已验签的内容，上传时复用本次 SSH 连接。
pub(crate) struct PreparedDeployment {
    pub session: ssh2::Session,
    pub agent: Box<dyn Read + Send>,
    pub agent_size: u64,
    pub tool: Box<dyn Read + Send>,
}

/// 在正式变更前检查本机文件的 ELF 架构，并将读取位置复位。
fn local_binary(path: &str, platform: &str) -> ApiResult<File> {
    let mut file =
        File::open(path).map_err(|_| ApiError::BadRequest(format!("无法读取部署文件 {path}")))?;
    let mut header = [0; 20];
    file.read_exact(&mut header).map_err(ApiError::Io)?;
    validate_binary_platform(&header, platform).map_err(|_| {
        ApiError::BadRequest(format!("部署文件 {path} 与目标平台 {platform} 不匹配"))
    })?;
    file.rewind().map_err(ApiError::Io)?;
    Ok(file)
}

/// 跨架构下载可能耗时较长，取包后重新连接并核对实际传输目标。
pub(crate) async fn prepare_deployment(
    pool: &DbPool,
    input: NodePrecheckInput,
    platform: Option<String>,
    progress: &Option<DeployProgressSender>,
) -> ApiResult<PreparedDeployment> {
    let platform = platform.ok_or_else(|| ApiError::BadRequest("无法确定目标节点架构".into()))?;
    report_progress(
        progress,
        3,
        &format!("Preparing Agent and veydeckctl for {platform}"),
    );
    let files = if platform == current_target_triple() {
        None
    } else {
        report_progress(
            progress,
            4,
            "Checking verified cache and fetching the matching release if needed",
        );
        Some(super::upgrades::deployment_binaries(pool, &platform).await.map_err(|err| {
            tracing::warn!(%platform, %err, "Unable to prepare deployment package");
            ApiError::BadRequest(format!("无法获取或验证 veydeck-{}-{platform}.tar.gz，请在设置的升级页面上传该版本包及同名 .sha256 和 .sig 文件后重试。", env!("CARGO_PKG_VERSION")))
        })?)
    };
    report_progress(
        progress,
        6,
        "Validating deployment files and target identity",
    );
    tokio::task::spawn_blocking(move || {
        let (agent, agent_size, tool): (Box<dyn Read + Send>, u64, Box<dyn Read + Send>) =
            match files {
                Some((agent, tool)) => {
                    let size = agent.len() as u64;
                    (
                        Box::new(Cursor::new(agent)),
                        size,
                        Box::new(Cursor::new(tool)),
                    )
                }
                None => {
                    let config = crate::config::get();
                    let agent = local_binary(&config.agent_binary, &platform)?;
                    let size = agent.metadata().map_err(ApiError::Io)?.len();
                    let tool = local_binary(&config.veydeckctl_path, &platform)?;
                    (Box::new(agent), size, Box::new(tool))
                }
            };
        let session = open_ssh_session(
            &input.addr,
            input.port.as_deref(),
            &input.user,
            input.auth_mode.as_deref(),
            input.password.as_deref(),
            input.private_key.as_deref(),
            input.private_key_passphrase.as_deref(),
        )?;
        if detect_platform(&session)? != platform {
            return Err(ApiError::BadRequest(
                "目标节点架构已变化，请重新预检".into(),
            ));
        }
        if detect_veydeck_service(&session)? {
            return Err(ApiError::BadRequest(node_conflict_message().into()));
        }
        let remote = inspect_remote_agent(&session)?;
        if remote.present {
            let controller =
                super::node_deploy::resolve_veydeck_url_override(input.veydeck_url.as_deref())?;
            if input.expected_node_id.is_none()
                || remote.agent_id != input.expected_node_id
                || remote.veydeck_url.as_deref().map(normalize_controller_url)
                    != Some(normalize_controller_url(&controller))
            {
                return Err(ApiError::BadRequest(
                    "目标节点 Agent 身份或主控地址与预检不一致，请重新预检".into(),
                ));
            }
        }
        Ok(PreparedDeployment {
            session,
            agent,
            agent_size,
            tool,
        })
    })
    .await
    .map_err(|err| ApiError::Internal(err.to_string()))?
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 同架构读取保留文件头，损坏的工具在打开 SSH 会话之前被拒绝。
    #[test]
    fn native_binary_is_rewound_and_invalid_file_is_rejected() {
        let executable = std::env::current_exe().unwrap();
        let mut file = local_binary(executable.to_str().unwrap(), current_target_triple()).unwrap();
        let mut magic = [0; 4];
        file.read_exact(&mut magic).unwrap();
        assert_eq!(&magic, b"\x7fELF");
        let empty = tempfile::NamedTempFile::new().unwrap();
        assert!(local_binary(empty.path().to_str().unwrap(), current_target_triple()).is_err());
    }
}
