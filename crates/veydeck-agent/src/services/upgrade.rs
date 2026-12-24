//! Agent 在线自升级服务：下载、校验、暂存、替换与回滚本机二进制。

use crate::errors::AgentError;
use crate::types::ApiResult;
use serde::{Deserialize, Serialize};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use tokio::io::AsyncWriteExt;
use veydeck_upgrade::{
    compute_sha256_hex, extract_named_file_from_tar_gz, running_executable_sha256,
    verify_release_signature, verify_sha256 as verify_upgrade_sha256,
};

const STATE_FILE_NAME: &str = "upgrade-state.json";
const STAGED_BINARY_NAME: &str = "veydeck-agent.next";
const BACKUP_BINARY_NAME: &str = "veydeck-agent.prev";

/// Agent 升级准备请求。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpgradePrepareRequest {
    pub plan_id: String,
    pub target_id: String,
    pub target_version: String,
    pub asset_url: String,
    pub sha256: String,
    pub target_triple: String,
}

/// Agent 升级应用请求。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpgradeApplyRequest {
    pub target_id: String,
}

/// Agent 升级回滚请求。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpgradeRollbackRequest {
    pub target_id: String,
}

/// Agent 本地升级状态。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentUpgradeState {
    pub current_version: String,
    pub plan_id: Option<String>,
    pub target_id: Option<String>,
    pub target_version: Option<String>,
    pub status: String,
    /// 签名包内映像和升级前映像的预期摘要，供替换及重启后核对。
    pub target_binary_sha256: Option<String>,
    pub backup_binary_sha256: Option<String>,
    pub staged_binary: Option<String>,
    pub backup_binary: Option<String>,
    pub error_detail: Option<String>,
    pub updated_at: String,
}

/// 运行时指纹仅属于状态响应，不写入可跨进程读取的升级工作状态。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentUpgradeStatus {
    #[serde(flatten)]
    pub state: AgentUpgradeState,
    pub current_binary_sha256: String,
}

/// 在阻塞线程计算运行中 Agent 的摘要，读取失败时拒绝继续版本判定。
async fn read_running_binary_sha256() -> ApiResult<String> {
    tokio::task::spawn_blocking(running_executable_sha256)
        .await
        .map_err(|err| AgentError::Internal(format!("failed to hash running Agent: {err}")))?
        .map_err(AgentError::from)
        .map_err(Into::into)
}

/// 返回当前升级状态。
pub async fn status() -> ApiResult<AgentUpgradeStatus> {
    let hash = read_running_binary_sha256().await?;
    let mut state = load_state().await.unwrap_or_else(|_| default_idle_state());
    state.current_version = env!("CARGO_PKG_VERSION").to_string();
    reconcile_running_image(&mut state, &hash);
    Ok(AgentUpgradeStatus {
        state,
        current_binary_sha256: hash,
    })
}

/// 仅当当前进程与预期映像一致时报告完成，避免旧进程提前确认或查询覆盖新任务。
fn reconcile_running_image(state: &mut AgentUpgradeState, hash: &str) {
    match state.status.as_str() {
        "restart_scheduled"
            if state.target_binary_sha256.as_deref() == Some(hash)
                && state.target_version.as_ref() == Some(&state.current_version) =>
        {
            state.status = "applied".into()
        }
        "rollback_restart_scheduled" if state.backup_binary_sha256.as_deref() == Some(hash) => {
            state.status = "rolled_back".into()
        }
        _ => {}
    }
}

/// 下载并校验目标二进制，暂存到运行目录。
pub async fn prepare(payload: UpgradePrepareRequest) -> ApiResult<AgentUpgradeState> {
    validate_prepare_payload(&payload)?;
    let work_dir = upgrade_work_dir();
    tokio::fs::create_dir_all(&work_dir)
        .await
        .map_err(AgentError::from)?;
    let staged_binary = work_dir.join(STAGED_BINARY_NAME);

    // 初始化状态为下载 0%
    let mut current_state = AgentUpgradeState {
        current_version: env!("CARGO_PKG_VERSION").to_string(),
        plan_id: Some(payload.plan_id.clone()),
        target_id: Some(payload.target_id.clone()),
        target_version: Some(payload.target_version.clone()),
        status: "downloading:0%".to_string(),
        target_binary_sha256: None,
        backup_binary_sha256: None,
        staged_binary: None,
        backup_binary: None,
        error_detail: None,
        updated_at: chrono::Utc::now().to_rfc3339(),
    };
    save_state(&current_state).await?;

    let client = veydeck_security::client::tls_client_builder()
        .and_then(|builder| {
            Ok(builder
                .connect_timeout(std::time::Duration::from_secs(5))
                .timeout(std::time::Duration::from_secs(300))
                .build()?)
        })
        .map_err(|err| {
            AgentError::Internal(format!(
                "failed to build upgrade asset download client: {err}"
            ))
        });
    let client = match client {
        Ok(client) => client,
        Err(err) => {
            persist_failed_prepare_state(&mut current_state, err.to_string()).await;
            return Err(err.into());
        }
    };

    tracing::debug!(
        plan_id = %payload.plan_id,
        target_id = %payload.target_id,
        "Starting agent upgrade asset download"
    );

    let response = match client.get(&payload.asset_url).send().await {
        Ok(response) => response,
        Err(err) => {
            let err = err.without_url();
            let detail = format!("failed to download upgrade asset: {err}");
            tracing::warn!(
                plan_id = %payload.plan_id,
                target_id = %payload.target_id,
                error = %err,
                "Failed to send agent upgrade asset download request"
            );
            persist_failed_prepare_state(&mut current_state, detail.clone()).await;
            return Err(AgentError::Internal(detail).into());
        }
    };

    let status = response.status();
    if !status.is_success() {
        let body = response
            .text()
            .await
            .unwrap_or_else(|err| format!("failed to read error response body: {err}"));
        let preview = preview_body(&body);
        tracing::warn!(
            plan_id = %payload.plan_id,
            target_id = %payload.target_id,
            status = status.as_u16(),
            "Agent upgrade asset download returned non-success status"
        );
        let detail = format!(
            "upgrade asset request failed: status {}; body: {preview}",
            status.as_u16()
        );
        persist_failed_prepare_state(&mut current_state, detail.clone()).await;
        return Err(AgentError::BadRequest(detail).into());
    }

    use base64::Engine;
    let digest_matches = response
        .headers()
        .get("x-veydeck-sha256")
        .and_then(|v| v.to_str().ok())
        == Some(payload.sha256.as_str());
    let header_signature = response
        .headers()
        .get("x-veydeck-signature")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| base64::engine::general_purpose::STANDARD.decode(value).ok())
        .and_then(|bytes| String::from_utf8(bytes).ok());
    let Some(signature) = header_signature.filter(|_| digest_matches) else {
        let err = AgentError::BadRequest("invalid upgrade checksum or signature headers".into());
        persist_failed_prepare_state(&mut current_state, err.to_string()).await;
        return Err(err.into());
    };

    let total_size = response.content_length().unwrap_or(0);
    let mut downloaded: u64 = 0;
    let mut bytes = Vec::with_capacity(total_size.min(1024 * 1024) as usize);
    let mut stream = response.bytes_stream();
    use futures_util::StreamExt;
    let mut last_percent = 0;

    while let Some(chunk_result) = stream.next().await {
        let chunk = match chunk_result {
            Ok(chunk) => chunk,
            Err(err) => {
                let detail = format!("failed to download chunk: {err}");
                tracing::warn!(
                    plan_id = %payload.plan_id,
                    target_id = %payload.target_id,
                    error = %err,
                    "Failed to read agent upgrade asset download chunk"
                );
                persist_failed_prepare_state(&mut current_state, detail.clone()).await;
                return Err(AgentError::Internal(detail).into());
            }
        };
        if bytes.len() + chunk.len() > 256 * 1024 * 1024 {
            let err = AgentError::BadRequest("upgrade component too large".into());
            persist_failed_prepare_state(&mut current_state, err.to_string()).await;
            return Err(err.into());
        }
        bytes.extend_from_slice(&chunk);
        downloaded += chunk.len() as u64;
        let percent = (downloaded * 100).checked_div(total_size).unwrap_or(0) as u32;
        if percent > last_percent {
            last_percent = percent;
            current_state.status = format!("downloading:{percent}%");
            current_state.updated_at = chrono::Utc::now().to_rfc3339();
            let _ = save_state(&current_state).await;
        }
    }

    tracing::info!(
        plan_id = %payload.plan_id,
        target_id = %payload.target_id,
        content_length = total_size,
        downloaded_bytes = bytes.len(),
        "Agent upgrade asset download completed"
    );

    if bytes.is_empty() {
        tracing::warn!(
            plan_id = %payload.plan_id,
            target_id = %payload.target_id,
            "Agent upgrade asset download returned empty body"
        );
        let detail = "upgrade asset is empty".to_string();
        persist_failed_prepare_state(&mut current_state, detail.clone()).await;
        return Err(AgentError::BadRequest(detail).into());
    }

    current_state.status = "downloaded".to_string();
    current_state.updated_at = chrono::Utc::now().to_rfc3339();
    save_state(&current_state).await?;

    current_state.status = "verifying".to_string();
    current_state.updated_at = chrono::Utc::now().to_rfc3339();
    save_state(&current_state).await?;

    if let Err(err) =
        verify_sha256(&bytes, &payload.sha256).and_then(|_| verify_signature(&bytes, &signature))
    {
        persist_failed_prepare_state(&mut current_state, err.to_string()).await;
        return Err(err.into());
    }

    current_state.status = "staging".to_string();
    current_state.updated_at = chrono::Utc::now().to_rfc3339();
    save_state(&current_state).await?;

    let binary = match extract_named_file_from_tar_gz(&bytes, "veydeck-agent")
        .map_err(|err| AgentError::BadRequest(err.to_string()))
    {
        Ok(binary) => {
            if let Err(err) = veydeck_upgrade::target_triple::validate_binary_platform(
                &binary,
                &payload.target_triple,
            ) {
                persist_failed_prepare_state(&mut current_state, err.to_string()).await;
                return Err(AgentError::BadRequest(err.to_string()).into());
            }
            binary
        }
        Err(err) => {
            persist_failed_prepare_state(&mut current_state, err.to_string()).await;
            return Err(err.into());
        }
    };
    let running_hash = match read_running_binary_sha256().await {
        Ok(hash) => hash,
        Err(err) => {
            persist_failed_prepare_state(&mut current_state, err.to_string()).await;
            return Err(err);
        }
    };
    if prepared_binary_is_current(&payload.target_version, &binary, &running_hash) {
        current_state.status = "unchanged".to_string();
        current_state.updated_at = chrono::Utc::now().to_rfc3339();
        save_state(&current_state).await?;
        return Ok(current_state);
    }
    let mut file = match tokio::fs::File::create(&staged_binary).await {
        Ok(file) => file,
        Err(err) => {
            let err = AgentError::from(err);
            persist_failed_prepare_state(&mut current_state, err.to_string()).await;
            return Err(err.into());
        }
    };
    if let Err(err) = file.write_all(&binary).await {
        let err = AgentError::from(err);
        persist_failed_prepare_state(&mut current_state, err.to_string()).await;
        return Err(err.into());
    }
    if let Err(err) = file.flush().await {
        let err = AgentError::from(err);
        persist_failed_prepare_state(&mut current_state, err.to_string()).await;
        return Err(err.into());
    }
    drop(file);
    let mut permissions = match tokio::fs::metadata(&staged_binary).await {
        Ok(metadata) => metadata.permissions(),
        Err(err) => {
            let err = AgentError::from(err);
            persist_failed_prepare_state(&mut current_state, err.to_string()).await;
            return Err(err.into());
        }
    };
    permissions.set_mode(0o755);
    if let Err(err) = tokio::fs::set_permissions(&staged_binary, permissions).await {
        let err = AgentError::from(err);
        persist_failed_prepare_state(&mut current_state, err.to_string()).await;
        return Err(err.into());
    }

    current_state.target_binary_sha256 = Some(compute_sha256_hex(&binary));
    current_state.backup_binary_sha256 = Some(running_hash);
    current_state.status = "prepared".to_string();
    current_state.staged_binary = Some(staged_binary.to_string_lossy().into_owned());
    current_state.updated_at = chrono::Utc::now().to_rfc3339();
    save_state(&current_state).await?;
    Ok(current_state)
}

/// 在准备阶段校验实际运行映像，内容一致时无需替换文件或重启服务。
fn prepared_binary_is_current(target_version: &str, binary: &[u8], running_hash: &str) -> bool {
    target_version == env!("CARGO_PKG_VERSION") && compute_sha256_hex(binary) == running_hash
}

/// 原子替换当前二进制；生产布局下会异步重启 systemd 服务。
pub async fn apply(payload: UpgradeApplyRequest) -> ApiResult<AgentUpgradeState> {
    let mut state = load_state().await?;
    ensure_target_matches(&state, &payload.target_id)?;
    let staged = state
        .staged_binary
        .as_deref()
        .map(PathBuf::from)
        .ok_or_else(|| AgentError::BadRequest("upgrade has not been prepared".to_string()))?;
    if !staged.is_file() {
        return Err(AgentError::BadRequest("staged upgrade binary is missing".to_string()).into());
    }

    let current = std::env::current_exe()
        .map_err(|err| AgentError::Internal(format!("failed to resolve current binary: {err}")))?;
    let backup = upgrade_work_dir().join(BACKUP_BINARY_NAME);
    if backup.exists() {
        tokio::fs::remove_file(&backup)
            .await
            .map_err(AgentError::from)?;
    }
    tokio::fs::copy(&current, &backup)
        .await
        .map_err(AgentError::from)?;
    replace_executable(
        &staged,
        &current,
        state.target_binary_sha256.as_deref(),
        true,
    )
    .await
    .map_err(AgentError::from)?;
    let _ = tokio::fs::remove_file(&staged).await;

    state.status = if should_restart_after_replace(&current) {
        schedule_agent_restart();
        "restart_scheduled".to_string()
    } else {
        "applied_no_restart".to_string()
    };
    state.backup_binary = Some(backup.to_string_lossy().into_owned());
    state.staged_binary = None;
    state.error_detail = None;
    state.updated_at = chrono::Utc::now().to_rfc3339();
    save_state(&state).await?;
    Ok(state)
}

/// 使用备份二进制回滚当前版本；生产布局下会异步重启 systemd 服务。
pub async fn rollback(payload: UpgradeRollbackRequest) -> ApiResult<AgentUpgradeState> {
    let mut state = load_state().await?;
    ensure_target_matches(&state, &payload.target_id)?;
    let backup = state
        .backup_binary
        .as_deref()
        .map(PathBuf::from)
        .ok_or_else(|| AgentError::BadRequest("no backup for this upgrade target".to_string()))?;
    if !backup.is_file() {
        return Err(AgentError::BadRequest("backup binary is missing".to_string()).into());
    }
    let current = std::env::current_exe()
        .map_err(|err| AgentError::Internal(format!("failed to resolve current binary: {err}")))?;
    replace_executable(
        &backup,
        &current,
        state.backup_binary_sha256.as_deref(),
        false,
    )
    .await
    .map_err(AgentError::from)?;

    state.status = if should_restart_after_replace(&current) {
        schedule_agent_restart();
        "rollback_restart_scheduled".to_string()
    } else {
        "rollbacked_no_restart".to_string()
    };
    state.error_detail = None;
    state.updated_at = chrono::Utc::now().to_rfc3339();
    save_state(&state).await?;
    Ok(state)
}

/// 在正在执行的文件旁创建独立副本，避免覆盖运行映像或跨挂载点重命名。
async fn replace_executable(
    source: &Path,
    current: &Path,
    expected: Option<&str>,
    preflight: bool,
) -> std::io::Result<()> {
    let next = current.with_file_name(format!(".veydeck-agent-{}", uuid::Uuid::new_v4()));
    let mut input = tokio::fs::File::open(source).await?;
    let mut output = tokio::fs::File::create_new(&next).await?;
    let result = async {
        tokio::io::copy(&mut input, &mut output).await?;
        output
            .set_permissions(input.metadata().await?.permissions())
            .await?;
        output.sync_all().await?;
        drop(output);
        let path = next.clone();
        let hash = tokio::task::spawn_blocking(move || veydeck_upgrade::compute_file_sha256(&path))
            .await??;
        if expected != Some(hash.as_str()) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "Agent replacement digest mismatch",
            ));
        }
        if preflight {
            veydeck_api::preflight::check_staged_binary(&next).await?;
        }
        tokio::fs::rename(&next, current).await
    }
    .await;
    if result.is_err() {
        let _ = tokio::fs::remove_file(next).await;
    }
    result
}

fn validate_prepare_payload(payload: &UpgradePrepareRequest) -> Result<(), AgentError> {
    if payload.plan_id.trim().is_empty()
        || payload.target_id.trim().is_empty()
        || payload.target_version.trim().is_empty()
    {
        return Err(AgentError::BadRequest(
            "planId, targetId and targetVersion are required".to_string(),
        ));
    }
    if payload.target_triple != veydeck_upgrade::current_target_triple()
        || veydeck_upgrade::checksum::normalize_sha256(&payload.sha256).is_err()
    {
        return Err(AgentError::BadRequest(
            "invalid upgrade platform or checksum".into(),
        ));
    }
    if !payload.asset_url.starts_with("https://") {
        return Err(AgentError::BadRequest(
            "upgrade assetUrl must use https".to_string(),
        ));
    }
    Ok(())
}

fn preview_body(body: &str) -> String {
    const MAX_CHARS: usize = 2048;
    let mut preview: String = body.chars().take(MAX_CHARS).collect();
    if body.chars().count() > MAX_CHARS {
        preview.push_str("...[truncated]");
    }
    preview
}

fn verify_sha256(bytes: &[u8], expected: &str) -> Result<(), AgentError> {
    verify_upgrade_sha256(bytes, expected)
        .map(|_| ())
        .map_err(|err| AgentError::BadRequest(format!("upgrade asset {err}")))
}

fn verify_signature(bytes: &[u8], signature: &str) -> Result<(), AgentError> {
    verify_release_signature(bytes, signature)
        .map_err(|err| AgentError::BadRequest(format!("upgrade asset {err}")))
}

async fn persist_failed_prepare_state(state: &mut AgentUpgradeState, detail: impl Into<String>) {
    state.status = "failed".to_string();
    state.error_detail = Some(detail.into());
    state.updated_at = chrono::Utc::now().to_rfc3339();
    if let Err(err) = save_state(state).await {
        tracing::error!(
            error = %err,
            "Failed to persist agent upgrade prepare failure state"
        );
    }
}

async fn load_state() -> ApiResult<AgentUpgradeState> {
    let raw = tokio::fs::read_to_string(state_path())
        .await
        .map_err(AgentError::from)?;
    serde_json::from_str(&raw)
        .map_err(|err| AgentError::Internal(format!("failed to parse upgrade state: {err}")).into())
}

async fn save_state(state: &AgentUpgradeState) -> ApiResult<()> {
    let path = state_path();
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(AgentError::from)?;
    }
    let raw = serde_json::to_vec_pretty(state)
        .map_err(|err| AgentError::Internal(format!("failed to encode upgrade state: {err}")))?;
    tokio::fs::write(path, raw)
        .await
        .map_err(AgentError::from)?;
    Ok(())
}

fn default_idle_state() -> AgentUpgradeState {
    AgentUpgradeState {
        current_version: env!("CARGO_PKG_VERSION").to_string(),
        plan_id: None,
        target_id: None,
        target_version: None,
        status: "idle".to_string(),
        target_binary_sha256: None,
        backup_binary_sha256: None,
        staged_binary: None,
        backup_binary: None,
        error_detail: None,
        updated_at: chrono::Utc::now().to_rfc3339(),
    }
}

fn ensure_target_matches(state: &AgentUpgradeState, target_id: &str) -> Result<(), AgentError> {
    if state.target_id.as_deref() != Some(target_id) {
        return Err(AgentError::BadRequest(
            "upgrade targetId does not match prepared state".to_string(),
        ));
    }
    Ok(())
}

fn state_path() -> PathBuf {
    upgrade_work_dir().join(STATE_FILE_NAME)
}

fn upgrade_work_dir() -> PathBuf {
    veydeck_home().join("run/upgrades")
}

fn veydeck_home() -> PathBuf {
    std::env::var_os("VEYDECK_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/opt/veydeck"))
}

fn should_restart_after_replace(current: &Path) -> bool {
    std::env::var_os("VEYDECK_HOME").is_some() || current.starts_with("/opt/veydeck")
}

fn schedule_agent_restart() {
    tokio::spawn(async {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        let result = tokio::process::Command::new("systemctl")
            .args(["restart", "veydeck-agent"])
            .status()
            .await;
        if let Err(err) = result {
            tracing::error!(error = %err, "Failed to restart Agent after upgrade");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Linux 不允许直接写运行中的映像，替换时旧进程应继续运行，备份仍可复用。
    #[tokio::test]
    async fn rollback_replaces_running_executable_without_overwriting_it() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir(&dir).unwrap();
        let current = dir.join("agent");
        let backup = dir.join("backup");
        std::fs::copy("/bin/sleep", &current).unwrap();
        std::fs::copy("/bin/true", &backup).unwrap();
        let mut child = std::process::Command::new(&current)
            .arg("30")
            .spawn()
            .unwrap();
        let hash = veydeck_upgrade::compute_file_sha256(&backup).unwrap();
        assert!(
            replace_executable(&backup, &current, Some("wrong"), false)
                .await
                .is_err()
        );
        assert_eq!(
            std::fs::read(&current).unwrap(),
            std::fs::read("/bin/sleep").unwrap()
        );
        replace_executable(&backup, &current, Some(&hash), false)
            .await
            .unwrap();
        assert!(child.try_wait().unwrap().is_none());
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(
            std::fs::read(&current).unwrap(),
            std::fs::read(&backup).unwrap()
        );
        assert!(
            std::process::Command::new(current)
                .status()
                .unwrap()
                .success()
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// 升级状态必须报告实际运行进程的版本与摘要，供主控统一决定是否跳过。
    #[tokio::test]
    async fn status_reports_running_executable_fingerprint() {
        let state = status().await.unwrap();
        assert_eq!(state.state.current_version, env!("CARGO_PKG_VERSION"));
        assert_eq!(
            state.current_binary_sha256,
            veydeck_upgrade::compute_file_sha256(Path::new("/proc/self/exe")).unwrap()
        );
        assert_eq!(state.current_binary_sha256.len(), 64);
    }
    /// 准备阶段按签名包内的文件决定是否跳过，版本一致不足以判定内容一致。
    #[test]
    fn prepare_skip_requires_matching_running_executable() {
        let binary = b"verified executable";
        let hash = compute_sha256_hex(binary);
        assert!(prepared_binary_is_current(
            env!("CARGO_PKG_VERSION"),
            binary,
            &hash
        ));
        assert!(!prepared_binary_is_current(
            env!("CARGO_PKG_VERSION"),
            b"different build",
            &hash
        ));
        assert!(!prepared_binary_is_current("0.0.1", binary, &hash));
    }

    /// 重启前仍显示等待状态，不能仅由计划版本推断进程已完成替换。
    #[test]
    fn completion_requires_the_expected_running_image() {
        let mut state = default_idle_state();
        state.target_version = Some(state.current_version.clone());
        state.target_binary_sha256 = Some("new".into());
        state.backup_binary_sha256 = Some("old".into());
        state.status = "restart_scheduled".into();
        reconcile_running_image(&mut state, "old");
        assert_eq!(state.status, "restart_scheduled");
        reconcile_running_image(&mut state, "new");
        assert_eq!(state.status, "applied");
        state.status = "rollback_restart_scheduled".into();
        reconcile_running_image(&mut state, "new");
        assert_eq!(state.status, "rollback_restart_scheduled");
        reconcile_running_image(&mut state, "old");
        assert_eq!(state.status, "rolled_back");
    }

    /// 升级工作状态独立于当前进程指纹，应用后可由新进程继续读取。
    #[test]
    fn persisted_workflow_state_does_not_require_runtime_fingerprint() {
        let mut state = default_idle_state();
        state.target_id = Some("upgrade-target".to_string());
        state.target_version = Some(env!("CARGO_PKG_VERSION").to_string());
        state.status = "restart_scheduled".to_string();
        let serialized = serde_json::to_value(&state).unwrap();
        assert!(serialized.get("currentBinarySha256").is_none());
        let loaded: AgentUpgradeState = serde_json::from_value(serialized).unwrap();
        assert_eq!(loaded.target_id.as_deref(), Some("upgrade-target"));
        assert_eq!(loaded.status, "restart_scheduled");
    }
}
