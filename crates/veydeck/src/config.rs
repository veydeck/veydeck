//! 配置读取：解析配置文件与默认值，提供全局访问。

use serde::Deserialize;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub const DEFAULT_PRODUCTION_HOME: &str = "/opt/veydeck";
pub const DEFAULT_SSH_PORT: &str = "22";
pub const DEFAULT_AGENT_PORT: &str = "7311";
pub const DEFAULT_CONTROLLER_PORT: u16 = 7310;
pub const DEFAULT_CONTROLLER_PORT_STR: &str = "7310";
pub const DEFAULT_AGENT_LISTEN_IP: &str = "[::]";
const DEFAULT_DEV_DATA_DIR: &str = ".veydeck";
const DEFAULT_AGENT_BINARY: &str = "/usr/local/bin/veydeck-agent";
const DEFAULT_VEYDECKCTL_PATH: &str = "/usr/local/bin/veydeckctl";
const DEFAULT_RELEASE_REPOSITORY: &str = "owner/veydeck";
const DEFAULT_RELEASE_CHANNEL: &str = "stable";
const DEFAULT_RELEASE_ASSET_PATTERN: &str = "veydeck-{version}-{target}.tar.gz";
pub const DEFAULT_RUNTIME_PROTOCOL_VERSION: &str = "1";

fn default_true() -> bool {
    true
}

fn default_false() -> bool {
    false
}

fn workspace_root() -> PathBuf {
    let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("/tmp"));
    find_workspace_root(&cwd).unwrap_or(cwd)
}

fn production_home() -> PathBuf {
    env::var_os("VEYDECK_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_PRODUCTION_HOME))
}

fn default_agent_binary() -> String {
    if cfg!(debug_assertions) {
        let root = workspace_root();
        let debug = root.join("target/debug/veydeck-agent");
        if debug.exists() {
            return debug.to_string_lossy().into_owned();
        }
        return root
            .join("target/release/veydeck-agent")
            .to_string_lossy()
            .into_owned();
    }
    DEFAULT_AGENT_BINARY.to_string()
}

fn default_veydeckctl_path() -> String {
    if cfg!(debug_assertions) {
        let root = workspace_root();
        let debug = root.join("target/debug/veydeckctl");
        if debug.exists() {
            return debug.to_string_lossy().into_owned();
        }
        return root
            .join("target/release/veydeckctl")
            .to_string_lossy()
            .into_owned();
    }
    DEFAULT_VEYDECKCTL_PATH.to_string()
}

fn default_release_repository() -> String {
    DEFAULT_RELEASE_REPOSITORY.to_string()
}

fn default_release_channel() -> String {
    DEFAULT_RELEASE_CHANNEL.to_string()
}

fn default_release_asset_pattern() -> String {
    DEFAULT_RELEASE_ASSET_PATTERN.to_string()
}

fn default_download_cache_dir() -> String {
    let base = if cfg!(debug_assertions) {
        dev_base_dir()
    } else {
        production_home()
    };
    base.join("cache/releases").to_string_lossy().into_owned()
}

/// Veydeck 服务的运行配置（从文件或默认值加载）。
#[derive(Debug, Deserialize, Clone)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VeydeckConfig {
    #[serde(default = "default_true")]
    pub cookie_secure: bool,
    #[serde(default)]
    pub agent_version_compatibility: AgentVersionCompatibilityConfig,
    #[serde(default)]
    pub upgrade: UpgradeConfig,
    #[serde(default = "default_agent_binary")]
    pub agent_binary: String,
    #[serde(default = "default_veydeckctl_path")]
    pub veydeckctl_path: String,
}

impl Default for VeydeckConfig {
    fn default() -> Self {
        Self {
            cookie_secure: true,
            agent_version_compatibility: AgentVersionCompatibilityConfig::default(),
            upgrade: UpgradeConfig::default(),
            agent_binary: default_agent_binary(),
            veydeckctl_path: default_veydeckctl_path(),
        }
    }
}

/// 在线升级配置。
#[derive(Debug, Deserialize, Clone)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpgradeConfig {
    #[serde(default = "default_release_repository")]
    pub release_repository: String,
    #[serde(default = "default_release_channel")]
    pub release_channel: String,
    #[serde(default = "default_release_asset_pattern")]
    pub asset_pattern: String,
    #[serde(default = "default_download_cache_dir")]
    pub download_cache_dir: String,
    pub github_token: Option<String>,
    pub checksum_asset_name: Option<String>,
    #[serde(default = "default_true")]
    pub controller_auto_restart: bool,
}

impl Default for UpgradeConfig {
    fn default() -> Self {
        Self {
            release_repository: default_release_repository(),
            release_channel: default_release_channel(),
            asset_pattern: default_release_asset_pattern(),
            download_cache_dir: default_download_cache_dir(),
            github_token: None,
            checksum_asset_name: None,
            controller_auto_restart: true,
        }
    }
}

/// Agent 与主控的 SemVer 兼容策略配置。
#[derive(Debug, Deserialize, Clone)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentVersionCompatibilityConfig {
    #[serde(default = "default_runtime_protocol_version")]
    pub runtime_protocol_version: String,
    #[serde(default = "default_min_supported_agent_version")]
    pub min_supported_agent_version: String,
    #[serde(default = "default_true")]
    pub require_semver: bool,
    #[serde(default = "default_false")]
    pub zero_major_requires_exact: bool,
    #[serde(default = "default_false")]
    pub zero_major_requires_prerelease_match: bool,
    #[serde(default = "default_true")]
    pub stable_requires_same_major: bool,
    #[serde(default = "default_true")]
    pub stable_disallow_agent_newer_than_controller: bool,
}

impl Default for AgentVersionCompatibilityConfig {
    fn default() -> Self {
        Self {
            runtime_protocol_version: default_runtime_protocol_version(),
            min_supported_agent_version: default_min_supported_agent_version(),
            require_semver: true,
            // 项目初期放宽限制以支持精细化在线升级，默认不强制要求 0.x.x 版本完全一致，后续项目文档明确后再行调整。
            zero_major_requires_exact: false,
            zero_major_requires_prerelease_match: false,
            stable_requires_same_major: true,
            stable_disallow_agent_newer_than_controller: true,
        }
    }
}

fn default_runtime_protocol_version() -> String {
    DEFAULT_RUNTIME_PROTOCOL_VERSION.to_string()
}

fn default_min_supported_agent_version() -> String {
    // 项目初期放宽限制，默认的最小支持 Agent 版本为基准版本
    "0.1.0-alpha.1".to_string()
}

static CONFIG: OnceLock<VeydeckConfig> = OnceLock::new();

/// 在启动服务前验证整份配置，禁止用默认值掩盖读取或解析失败。
pub fn init() -> anyhow::Result<()> {
    let config = load_config(&config_path())?;
    CONFIG
        .set(config)
        .map_err(|_| anyhow::anyhow!("Master configuration already initialized"))
}

/// 返回全局配置实例，未执行启动流程的测试使用默认配置。
pub fn get() -> &'static VeydeckConfig {
    CONFIG.get_or_init(VeydeckConfig::default)
}

/// 仅文件缺失时使用默认值。解析器的原始错误可能包含密钥，仅报告位置。
fn load_config(path: &Path) -> anyhow::Result<VeydeckConfig> {
    let raw = match fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound && !path.is_symlink() => {
            tracing::warn!(
                "Master configuration missing at {}, using defaults",
                path.display()
            );
            return Ok(VeydeckConfig::default());
        }
        Err(err) => anyhow::bail!(
            "Cannot read Master configuration at {}: {err}",
            path.display()
        ),
    };
    toml::from_str(&raw).map_err(|err: toml::de::Error| {
        let line = err.span().map_or(1, |span| {
            raw.as_bytes()[..span.start]
                .iter()
                .filter(|&&byte| byte == b'\n')
                .count()
                + 1
        });
        let reason = if err.message().starts_with("unknown field") {
            "unknown field"
        } else {
            "invalid TOML or field value"
        };
        anyhow::anyhow!(
            "Invalid Master configuration at {} line {line}: {reason}",
            path.display()
        )
    })
}

fn dev_base_dir() -> PathBuf {
    if let Some(value) = env::var_os("VEYDECK_DATA_DIR") {
        return PathBuf::from(value);
    }
    if let Some(value) = env::var_os("VEYDECK_DEV_HOME") {
        return PathBuf::from(value);
    }
    workspace_root().join(DEFAULT_DEV_DATA_DIR)
}

fn find_workspace_root(start: &Path) -> Option<PathBuf> {
    for ancestor in start.ancestors() {
        if ancestor.join("crates").is_dir() && ancestor.join("frontend").is_dir() {
            return Some(ancestor.to_path_buf());
        }
    }
    None
}

fn config_path() -> PathBuf {
    if let Some(value) = env::var_os("VEYDECK_CONFIG") {
        return PathBuf::from(value);
    }
    if let Some(value) = env::var_os("VEYDECK_CONFIG_DIR") {
        return PathBuf::from(value).join("veydeck.toml");
    }
    if cfg!(debug_assertions) {
        dev_base_dir().join("veydeck.toml")
    } else {
        production_home().join("config/veydeck.toml")
    }
}

/// 返回配置目录路径。
pub fn config_dir() -> PathBuf {
    if let Some(value) = env::var_os("VEYDECK_CONFIG_DIR") {
        return PathBuf::from(value);
    }
    if cfg!(debug_assertions) {
        dev_base_dir().join("config")
    } else {
        production_home().join("config")
    }
}

/// 抓包文件与 SQLite 数据库并列存放，数据库目录覆盖不影响抓包。
pub fn pcap_dir() -> PathBuf {
    veydeck_contracts::paths::data_dir().join("pcaps")
}

/// 返回证书文件存放目录路径。
pub fn certs_dir() -> PathBuf {
    if let Some(value) = env::var_os("VEYDECK_CERTS_DIR") {
        return PathBuf::from(value);
    }
    if cfg!(debug_assertions) {
        dev_base_dir().join("config").join("certs")
    } else {
        production_home().join("config").join("certs")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 安装包直接复制此模板，校验显式字段及生产路径，防止模板与主控漂移。
    #[test]
    fn installer_template_matches_master_config() {
        let template = include_str!("../../../deploy/templates/veydeck.toml");
        let config: VeydeckConfig = toml::from_str(template).unwrap();
        assert!(config.cookie_secure);
        assert_eq!(config.agent_binary, DEFAULT_AGENT_BINARY);
        assert_eq!(config.veydeckctl_path, DEFAULT_VEYDECKCTL_PATH);
    }

    /// 省略安全选项不能丢失其他配置，显式关闭仍然生效。
    #[test]
    fn cookie_default_preserves_custom_settings() {
        let raw = r#"agentBinary = "/custom/agent"
veydeckctlPath = "/custom/ctl"
[upgrade]
releaseChannel = "preview"
[agentVersionCompatibility]
requireSemver = false"#;
        for (prefix, expected) in [("", true), ("cookieSecure = false\n", false)] {
            let config: VeydeckConfig = toml::from_str(&format!("{prefix}{raw}")).unwrap();
            assert_eq!(config.cookie_secure, expected);
            assert_eq!(config.agent_binary, "/custom/agent");
            assert_eq!(config.veydeckctl_path, "/custom/ctl");
            assert_eq!(config.upgrade.release_channel, "preview");
            assert!(!config.agent_version_compatibility.require_semver);
        }
    }

    /// 缺失、无法读取和内容无效应分别处理，错误信息不得包含配置值。
    #[test]
    fn only_absent_config_uses_defaults() {
        let dir = env::temp_dir().join(format!("veydeck-config-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("veydeck.toml");
        assert!(load_config(&path).unwrap().cookie_secure);
        assert!(load_config(&dir).is_err());
        for raw in [
            "cookieSecure = 'private-value'",
            "jwtSecret = 'private-value'",
            "[upgrade]\nunknown = 'private-value'",
            "[agentVersionCompatibility]\nunknown = 'private-value'",
            "cookieSecure = true\ninvalid = [",
        ] {
            fs::write(&path, raw).unwrap();
            let error = load_config(&path).unwrap_err().to_string();
            assert!(error.contains("veydeck.toml line"));
            assert!(!error.contains("private-value"));
        }
        fs::remove_file(&path).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
