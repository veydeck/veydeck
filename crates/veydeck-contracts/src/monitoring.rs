//! 系统监控只读快照。缺失和没有差分基线的指标序列化为 null。
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// 实时 CPU 指标；所有百分比使用同一采样间隔与总时间。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CurrentCpuMetrics {
    pub cpu_percent: Option<f64>,
    pub user_percent: Option<f64>,
    pub system_percent: Option<f64>,
    pub io_wait_percent: Option<f64>,
}

/// 实时物理内存与 Swap 指标；可用估计与缓冲、缓存重叠，不属于构成条分区。
/// Swap 总量为零表示未配置，利用率不可用；已用由总量减空闲得到。
/// 构成条使用其他已用、缓冲、缓存与空闲；其他已用由总计扣除其余三项得到。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CurrentMemoryMetrics {
    pub total_bytes: Option<u64>,
    pub used_bytes: Option<u64>,
    pub usage_percent: Option<f64>,
    pub buffers_bytes: Option<u64>,
    pub cached_bytes: Option<u64>,
    pub available_bytes: Option<u64>,
    pub free_bytes: Option<u64>,
    pub other_used_bytes: Option<u64>,
    pub swap_total_bytes: Option<u64>,
    pub swap_used_bytes: Option<u64>,
    pub swap_free_bytes: Option<u64>,
    pub swap_percent: Option<f64>,
}

/// 整盘或网卡的累计字节与速率。磁盘按读、写，网络按接收、发送排列。
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "monitoring/")]
pub struct DeviceActivity {
    pub name: String,
    pub input_bytes: u64,
    pub output_bytes: u64,
    pub input_per_second: Option<f64>,
    pub output_per_second: Option<f64>,
    pub iops: Option<f64>,
    /// 标记参与整机统计的设备，避免虚拟接口造成重复计数。
    pub included: bool,
}

/// 同一采样周期的整机状态。时间戳使用 Unix 毫秒，时长使用秒。
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "monitoring/")]
pub struct MonitorSnapshot {
    pub sampled_at: i64,
    pub uptime_seconds: u64,
    pub load: [Option<f64>; 3],
    pub cpu_model: Option<String>,
    #[ts(inline)]
    pub cpu: CurrentCpuMetrics,
    pub cores: std::collections::BTreeMap<String, Option<f64>>,
    #[ts(inline)]
    pub memory: CurrentMemoryMetrics,
    pub disks: Vec<DeviceActivity>,
    pub interfaces: Vec<DeviceActivity>,
}
