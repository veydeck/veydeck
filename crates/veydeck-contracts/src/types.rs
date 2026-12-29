//! Deprecated.
//!
//! 历史上用于存放 Controller 与 Agent 之间共享的数据结构。
//!
//! 随着 Veydeck Workspace 重构，公共类型已按领域迁移至
//! `veydeck-contracts` crate 中进行统一管理。
//!
//! 本文件仅作为迁移过渡保留，禁止新增类型。
//!
//! TODO:
//! - 删除所有对 `types.rs` 的引用
//! - 完成剩余类型迁移
//! - 删除本文件

use ts_rs::TS;

/// 表示 Docker 服务的可用性与故障类型。
#[derive(Debug, serde::Serialize, serde::Deserialize, Clone, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub enum DockerServiceStatus {
    Available,
    NotInstalled,
    NotRunning,
    /// 服务已被 systemd 屏蔽，不允许直接启动。
    Masked,
    PermissionDenied,
    #[default]
    Unknown,
}

/// Agent 端主机系统资源摘要。
#[derive(Debug, serde::Serialize, serde::Deserialize, Clone, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "types/")]
pub struct HostSystemSummary {
    pub version: String,
    pub cpu_percent: f32,
    pub memory_used_bytes: u64,
    pub memory_total_bytes: u64,
    pub memory_percent: f64,
    #[serde(default)]
    pub load_avg_1: f64,
    #[serde(default)]
    pub load_avg_5: f64,
    #[serde(default)]
    pub load_avg_15: f64,
    #[serde(default)]
    pub disk_read_bytes: u64,
    #[serde(default)]
    pub disk_write_bytes: u64,
    #[serde(default)]
    pub network_rx_bytes: u64,
    #[serde(default)]
    pub network_tx_bytes: u64,
    #[serde(default)]
    pub collected_at: i64,
}

/// 仅包含 Docker 可用性与状态的简化摘要。
#[derive(Debug, serde::Serialize, serde::Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct DockerStatusSummary {
    pub docker_available: bool,
    pub docker_status: DockerServiceStatus,
}
