//! 系统监控采样核心：复用宿主机采样器并维护独立的历史存储。

use chrono::Utc;
use sqlx::FromRow;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use sysinfo::{Networks, System};
use tokio::sync::{Mutex, OwnedMutexGuard, RwLock, mpsc, oneshot};
use tracing::{debug, warn};
use veydeck_contracts::monitoring::{
    CurrentCpuMetrics, CurrentMemoryMetrics, SystemMonitoringCollectionState,
    SystemMonitoringMetrics, SystemMonitoringSourceState, SystemMonitoringSourceStatus,
};

use super::system_monitoring_resources::{cpu_usage, read_cpu_times, read_memory};
use crate::state::DbPool;

/// 实时采样间隔。
pub const LIVE_SAMPLE_INTERVAL_SECONDS: u64 = 5;
/// 两次累计计数采样间隔超过该时间时不计算速率。
pub const MAX_RATE_INTERVAL_SECONDS: i64 = 150;
const SOURCE_COUNT: u8 = 5;

/// 系统监控持久化设置。
#[derive(Debug, Clone, Copy, PartialEq, Eq, FromRow)]
pub struct SystemMonitoringStorageSettings {
    pub history_collection_enabled: bool,
    pub retention_days: u8,
    pub sample_interval_minutes: u16,
}

/// 单次宿主机原始采样；累计计数仅在 Agent 内部保存。
#[derive(Debug, Clone, PartialEq)]
pub struct RawHostMetricSample {
    pub sampled_at: i64,
    pub cpu_percent: Option<f64>,
    pub memory_used_bytes: Option<u64>,
    pub memory_total_bytes: Option<u64>,
    pub memory_percent: Option<f64>,
    pub swap_percent: Option<f64>,
    pub load_average_1m: Option<f64>,
    pub load_average_5m: Option<f64>,
    pub load_average_15m: Option<f64>,
    pub disk_read_bytes: Option<u64>,
    pub disk_write_bytes: Option<u64>,
    pub network_receive_bytes: Option<u64>,
    pub network_transmit_bytes: Option<u64>,
    pub source_statuses: Vec<SystemMonitoringSourceStatus>,
}

impl SystemMonitoringStorageSettings {
    /// 返回配置的历史采样秒数。
    pub fn interval_seconds(self) -> u32 {
        u32::from(self.sample_interval_minutes) * 60
    }
}

impl RawHostMetricSample {
    /// 返回本次采样中可用来源数量。
    pub fn available_source_count(&self) -> u8 {
        self.source_statuses
            .iter()
            .filter(|source| source.state == SystemMonitoringSourceState::Available)
            .count() as u8
    }

    /// 按服务端口径将累计计数转换为速率。
    pub fn metrics(&self, previous: Option<&Self>) -> SystemMonitoringMetrics {
        let interval_seconds = previous.map(|value| self.sampled_at - value.sampled_at);
        let rate = |current: Option<u64>, prior: Option<u64>| -> Option<f64> {
            let interval = interval_seconds?;
            if interval <= 0 || interval > MAX_RATE_INTERVAL_SECONDS {
                return None;
            }
            let delta = current?.checked_sub(prior?)?;
            Some(delta as f64 / interval as f64)
        };

        SystemMonitoringMetrics {
            cpu_percent: self.cpu_percent,
            memory_used_bytes: self.memory_used_bytes,
            memory_total_bytes: self.memory_total_bytes,
            memory_percent: self.memory_percent,
            swap_percent: self.swap_percent,
            load_average_1m: self.load_average_1m,
            load_average_5m: self.load_average_5m,
            load_average_15m: self.load_average_15m,
            disk_read_bytes_per_second: rate(
                self.disk_read_bytes,
                previous.and_then(|value| value.disk_read_bytes),
            ),
            disk_write_bytes_per_second: rate(
                self.disk_write_bytes,
                previous.and_then(|value| value.disk_write_bytes),
            ),
            network_receive_bytes_per_second: rate(
                self.network_receive_bytes,
                previous.and_then(|value| value.network_receive_bytes),
            ),
            network_transmit_bytes_per_second: rate(
                self.network_transmit_bytes,
                previous.and_then(|value| value.network_transmit_bytes),
            ),
        }
    }
}

/// 同次实时采样的原子快照，不依赖历史存储生命周期。
#[derive(Debug, Clone)]
pub struct CurrentHostSnapshot {
    pub sampled_at: i64,
    /// 实时采样起始的单调时刻，不受系统时间校准影响。
    pub sampled_since: Instant,
    pub metrics: SystemMonitoringMetrics,
    pub cpu: CurrentCpuMetrics,
    pub memory: CurrentMemoryMetrics,
}

/// 由采样器执行的清空请求，持有维护锁直至清空完成。
pub struct ClearHistoryRequest {
    _maintenance: OwnedMutexGuard<()>,
    response: oneshot::Sender<anyhow::Result<u64>>,
}

/// 系统监控采集设置、生命周期与维护互斥状态。
pub struct SystemMonitoringRuntime {
    pub current: RwLock<Option<CurrentHostSnapshot>>,
    pub settings: RwLock<SystemMonitoringStorageSettings>,
    pub collection_state: RwLock<SystemMonitoringCollectionState>,
    pub maintenance: Arc<Mutex<()>>,
    clear_sender: mpsc::Sender<ClearHistoryRequest>,
    clear_receiver: Mutex<Option<mpsc::Receiver<ClearHistoryRequest>>>,
    pub cleanup_requested: tokio::sync::Notify,
}

impl SystemMonitoringRuntime {
    /// 从独立设置表加载运行时。
    pub async fn load(pool: &DbPool) -> anyhow::Result<Self> {
        let settings = load_storage_settings(pool).await?;
        let collection_state = if settings.history_collection_enabled {
            SystemMonitoringCollectionState::Initializing
        } else {
            SystemMonitoringCollectionState::Stopped
        };
        let (clear_sender, clear_receiver) = mpsc::channel(1);
        Ok(Self {
            current: RwLock::new(None),
            settings: RwLock::new(settings),
            collection_state: RwLock::new(collection_state),
            maintenance: Arc::new(Mutex::new(())),
            clear_sender,
            clear_receiver: Mutex::new(Some(clear_receiver)),
            cleanup_requested: tokio::sync::Notify::new(),
        })
    }

    /// 等待采样器完成清空和可选的即时历史写入。
    pub async fn clear_history(&self, maintenance: OwnedMutexGuard<()>) -> anyhow::Result<u64> {
        let (response, result) = oneshot::channel();
        self.clear_sender
            .send(ClearHistoryRequest {
                _maintenance: maintenance,
                response,
            })
            .await
            .map_err(|_| anyhow::anyhow!("system monitoring sampler is unavailable"))?;
        result.await?
    }
}

/// 启动唯一的后台宿主机采样器。
pub fn spawn_sampler(pool: DbPool, runtime: Arc<SystemMonitoringRuntime>) {
    {
        let pool = pool.clone();
        let runtime = Arc::clone(&runtime);
        tokio::spawn(async move {
            loop {
                // 启动时处理未完成任务，之后等待配置保存或数据库重试。
                if let Err(error) = run_cleanup_tasks(&pool, &runtime).await {
                    warn!(%error, "System monitoring cleanup worker failed");
                    tokio::time::sleep(Duration::from_secs(5)).await;
                } else {
                    runtime.cleanup_requested.notified().await;
                }
            }
        });
    }
    tokio::spawn(async move {
        let Some(mut clear_requests) = runtime.clear_receiver.lock().await.take() else {
            return;
        };
        let mut sampler = HostSampler::new();
        let mut ticker = tokio::time::interval(Duration::from_secs(LIVE_SAMPLE_INTERVAL_SECONDS));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut last_persisted_at = match sqlx::query_scalar::<_, Option<i64>>(
            "SELECT last_sampled_at FROM system_monitoring_collector_state WHERE singleton_id = 1",
        )
        .fetch_one(&pool)
        .await
        {
            Ok(value) => value.unwrap_or_default(),
            Err(error) => {
                warn!(%error, "System monitoring last sample time could not be read");
                0
            }
        };
        let mut previous = None;

        loop {
            let clear = tokio::select! {
                _ = ticker.tick() => None,
                clear = clear_requests.recv() => clear,
            };
            let settings = runtime.settings.read().await;
            if !settings.history_collection_enabled
                && let Some(clear) = clear
            {
                let result = clear_disabled_history(&pool).await;
                if result.is_ok() {
                    last_persisted_at = 0;
                }
                let _ = clear.response.send(result);
                continue;
            }
            if clear.is_some() {
                ticker.reset();
            }
            let sampled_since = Instant::now();
            let (sample, cpu, memory) = sampler.sample();
            let metrics = sample.metrics(previous.as_ref());
            *runtime.current.write().await = Some(CurrentHostSnapshot {
                sampled_at: sample.sampled_at,
                sampled_since,
                metrics: metrics.clone(),
                cpu,
                memory,
            });
            previous = Some(sample.clone());

            if !settings.history_collection_enabled {
                *runtime.collection_state.write().await = SystemMonitoringCollectionState::Stopped;
                continue;
            }
            if clear.is_none()
                && sample.sampled_at - last_persisted_at < i64::from(settings.interval_seconds())
            {
                continue;
            }

            let result = persist_sample(
                &pool,
                &sample,
                &metrics,
                settings.retention_days,
                clear.is_some(),
            )
            .await;
            match &result {
                Ok(_) => {
                    last_persisted_at = sample.sampled_at;
                    *runtime.collection_state.write().await =
                        SystemMonitoringCollectionState::Running;
                }
                Err(error) => {
                    *runtime.collection_state.write().await =
                        SystemMonitoringCollectionState::Degraded;
                    warn!(%error, "System monitoring history persistence failed");
                }
            }
            if let Some(clear) = clear {
                let _ = clear.response.send(result);
            }
        }
    });
    debug!("System monitoring sampler started");
}

/// 从专用表读取系统监控设置。
pub async fn load_storage_settings(
    pool: &DbPool,
) -> anyhow::Result<SystemMonitoringStorageSettings> {
    sqlx::query_as::<_, SystemMonitoringStorageSettings>(
        r#"
        SELECT history_collection_enabled, retention_days, sample_interval_minutes
        FROM system_monitoring_settings
        WHERE singleton_id = 1
        "#,
    )
    .fetch_one(pool)
    .await
    .map_err(Into::into)
}

async fn persist_sample(
    pool: &DbPool,
    sample: &RawHostMetricSample,
    metrics: &SystemMonitoringMetrics,
    retention_days: u8,
    clear_first: bool,
) -> anyhow::Result<u64> {
    let mut transaction = pool.begin().await?;
    let cleared_count = if clear_first {
        delete_samples(&mut transaction).await?
    } else {
        0
    };
    sqlx::query(
        r#"
        INSERT OR REPLACE INTO system_monitoring_samples (
            sampled_at, cpu_percent, memory_used_bytes, memory_total_bytes, memory_percent, swap_percent,
            load_average_1m, load_average_5m, load_average_15m,
            disk_read_bytes_per_second, disk_write_bytes_per_second,
            network_receive_bytes_per_second, network_transmit_bytes_per_second,
            available_source_count, source_count
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        "#,
    )
    .bind(sample.sampled_at)
    .bind(sample.cpu_percent)
    .bind(as_i64(sample.memory_used_bytes))
    .bind(as_i64(sample.memory_total_bytes))
    .bind(sample.memory_percent)
    .bind(sample.swap_percent)
    .bind(sample.load_average_1m)
    .bind(sample.load_average_5m)
    .bind(sample.load_average_15m)
    .bind(metrics.disk_read_bytes_per_second)
    .bind(metrics.disk_write_bytes_per_second)
    .bind(metrics.network_receive_bytes_per_second)
    .bind(metrics.network_transmit_bytes_per_second)
    .bind(i64::from(sample.available_source_count()))
    .bind(i64::from(SOURCE_COUNT))
    .execute(&mut *transaction)
    .await?;

    sqlx::query(
        r#"
        UPDATE system_monitoring_collector_state
        SET last_attempted_at = ?, last_sampled_at = ?, last_error_summary = NULL
        WHERE singleton_id = 1
        "#,
    )
    .bind(sample.sampled_at)
    .bind(sample.sampled_at)
    .execute(&mut *transaction)
    .await?;

    let cutoff = sample.sampled_at - i64::from(retention_days) * 86_400;
    sqlx::query(
        "DELETE FROM system_monitoring_samples WHERE sampled_at < ?
         AND NOT EXISTS (SELECT 1 FROM system_monitoring_cleanup_tasks WHERE finished_at IS NULL)",
    )
    .bind(cutoff)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(cleared_count)
}

/// 清空历史的同时清除采样时钟，保留关闭状态。
async fn clear_disabled_history(pool: &DbPool) -> anyhow::Result<u64> {
    let mut transaction = pool.begin().await?;
    let count = delete_samples(&mut transaction).await?;
    sqlx::query(
        "UPDATE system_monitoring_collector_state SET last_sampled_at = NULL WHERE singleton_id = 1",
    )
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(count)
}

/// 在当前事务中删除历史样本并返回删除数量。
async fn delete_samples(
    transaction: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
) -> anyhow::Result<u64> {
    let result = sqlx::query("DELETE FROM system_monitoring_samples")
        .execute(&mut **transaction)
        .await?;
    Ok(result.rows_affected())
}

/// 串行处理清理任务，重启后可继续未完成的任务。
async fn run_cleanup_tasks(pool: &DbPool, runtime: &SystemMonitoringRuntime) -> anyhow::Result<()> {
    while let Some(id) = sqlx::query_scalar::<_, i64>(
        "SELECT id FROM system_monitoring_cleanup_tasks WHERE finished_at IS NULL ORDER BY id LIMIT 1",
    )
    .fetch_optional(pool)
    .await?
    {
        let _guard = runtime.maintenance.lock().await;
        sqlx::query("UPDATE system_monitoring_cleanup_tasks SET status = 'running' WHERE id = ?")
            .bind(id)
            .execute(pool)
            .await?;
        if let Err(error) = complete_cleanup(pool, id).await {
            warn!(%error, id, "System monitoring retention cleanup failed");
            sqlx::query(
                "UPDATE system_monitoring_cleanup_tasks
                 SET status = 'failed', finished_at = unixepoch(), error = ? WHERE id = ?",
            )
            .bind(error.to_string())
            .bind(id)
            .execute(pool)
            .await?;
        }
        sqlx::query(
            "DELETE FROM system_monitoring_cleanup_tasks WHERE finished_at IS NOT NULL AND id NOT IN
             (SELECT id FROM system_monitoring_cleanup_tasks ORDER BY id DESC LIMIT 100)",
        )
        .execute(pool)
        .await?;
    }
    Ok(())
}

/// 以执行时已生效的保留期清理，避免执行已经撤销的缩短设置。
async fn complete_cleanup(pool: &DbPool, id: i64) -> anyhow::Result<()> {
    let mut transaction = pool.begin().await?;
    sqlx::query(
        "DELETE FROM system_monitoring_samples
         WHERE sampled_at < unixepoch() - 86400 *
             (SELECT retention_days FROM system_monitoring_settings WHERE singleton_id = 1)",
    )
    .execute(&mut *transaction)
    .await?;
    sqlx::query(
        "UPDATE system_monitoring_cleanup_tasks SET status = 'succeeded', finished_at = unixepoch()
         WHERE id = ?",
    )
    .bind(id)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(())
}

fn as_i64(value: Option<u64>) -> Option<i64> {
    value.and_then(|value| i64::try_from(value).ok())
}

struct HostSampler {
    networks: Networks,
    previous_cpu: Option<[u64; 8]>,
}

impl HostSampler {
    fn new() -> Self {
        Self {
            networks: Networks::new_with_refreshed_list(),
            previous_cpu: None,
        }
    }

    /// 同时构建历史原始样本和实时细项，保证两条展示链路口径一致。
    fn sample(&mut self) -> (RawHostMetricSample, CurrentCpuMetrics, CurrentMemoryMetrics) {
        self.networks.refresh();
        let sampled_at = Utc::now().timestamp();
        let times = read_cpu_times();
        let cpu = cpu_usage(times, self.previous_cpu);
        self.previous_cpu = times;
        let memory = read_memory();
        let cpu_percent = cpu.cpu_percent;
        let memory_total_bytes = memory.total_bytes;
        let memory_used_bytes = memory.used_bytes;
        let memory_percent = memory.usage_percent;
        let load = System::load_average();
        let disk = collect_disk_io_totals();
        let network = collect_network_io_totals(&self.networks);

        let sources = vec![
            source_status("cpu", cpu_percent.is_some()),
            source_status("memory", memory_total_bytes.is_some()),
            source_status("load", true),
            source_status("diskIo", disk.is_some()),
            source_status(
                "networkIo",
                network.as_ref().is_some_and(|value| value.reliable),
            ),
        ];
        let (disk_read_bytes, disk_write_bytes) = disk.unzip();
        let (network_receive_bytes, network_transmit_bytes) = network
            .map(|value| (value.received_bytes, value.transmitted_bytes))
            .unzip();

        (
            RawHostMetricSample {
                sampled_at,
                cpu_percent,
                memory_used_bytes,
                memory_total_bytes,
                memory_percent,
                swap_percent: memory.swap_percent,
                load_average_1m: Some(load.one),
                load_average_5m: Some(load.five),
                load_average_15m: Some(load.fifteen),
                disk_read_bytes,
                disk_write_bytes,
                network_receive_bytes,
                network_transmit_bytes,
                source_statuses: sources,
            },
            cpu,
            memory,
        )
    }
}

fn source_status(source: &str, available: bool) -> SystemMonitoringSourceStatus {
    SystemMonitoringSourceStatus {
        source: source.to_string(),
        state: if available {
            SystemMonitoringSourceState::Available
        } else {
            SystemMonitoringSourceState::Unavailable
        },
    }
}

#[derive(Debug)]
struct NetworkIoTotals {
    received_bytes: u64,
    transmitted_bytes: u64,
    reliable: bool,
}

fn collect_network_io_totals(networks: &Networks) -> Option<NetworkIoTotals> {
    let mut physical = Vec::new();
    for (name, data) in networks {
        if name == "lo" || !interface_is_up(name) {
            continue;
        }
        if Path::new("/sys/class/net")
            .join(name)
            .join("device")
            .exists()
        {
            physical.push(data);
        }
    }
    if !physical.is_empty() {
        return Some(NetworkIoTotals {
            received_bytes: physical.iter().map(|data| data.total_received()).sum(),
            transmitted_bytes: physical.iter().map(|data| data.total_transmitted()).sum(),
            reliable: true,
        });
    }

    let default_interface = default_route_interface()?;
    let data = networks.get(&default_interface)?;
    Some(NetworkIoTotals {
        received_bytes: data.total_received(),
        transmitted_bytes: data.total_transmitted(),
        reliable: false,
    })
}

fn interface_is_up(name: &str) -> bool {
    std::fs::read_to_string(Path::new("/sys/class/net").join(name).join("operstate"))
        .map(|state| state.trim() == "up")
        .unwrap_or(false)
}

fn default_route_interface() -> Option<String> {
    let content = std::fs::read_to_string("/proc/net/route").ok()?;
    content.lines().skip(1).find_map(|line| {
        let columns: Vec<_> = line.split_whitespace().collect();
        (columns.len() > 3 && columns[1] == "00000000" && columns[3] != "0000")
            .then(|| columns[0].to_string())
    })
}

fn collect_disk_io_totals() -> Option<(u64, u64)> {
    #[cfg(target_os = "linux")]
    {
        let content = std::fs::read_to_string("/proc/diskstats").ok()?;
        let mut read_sectors = 0_u64;
        let mut write_sectors = 0_u64;
        let mut found = false;

        for line in content.lines() {
            let columns: Vec<_> = line.split_whitespace().collect();
            if columns.len() < 14 {
                continue;
            }
            let name = columns[2];
            let device_path = Path::new("/sys/class/block").join(name);
            if !device_path.join("device").exists()
                || device_path.join("partition").exists()
                || is_pseudo_block_device(name)
            {
                continue;
            }
            let read = columns[5].parse::<u64>().ok()?;
            let write = columns[9].parse::<u64>().ok()?;
            read_sectors = read_sectors.saturating_add(read);
            write_sectors = write_sectors.saturating_add(write);
            found = true;
        }
        found.then(|| {
            (
                read_sectors.saturating_mul(512),
                write_sectors.saturating_mul(512),
            )
        })
    }

    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

fn is_pseudo_block_device(name: &str) -> bool {
    ["loop", "ram", "zram", "fd", "sr", "dm-", "md"]
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(at: i64, disk: Option<u64>, network: Option<u64>) -> RawHostMetricSample {
        RawHostMetricSample {
            sampled_at: at,
            cpu_percent: Some(0.0),
            memory_used_bytes: Some(0),
            memory_total_bytes: Some(1),
            memory_percent: Some(0.0),
            swap_percent: Some(25.0),
            load_average_1m: Some(0.0),
            load_average_5m: Some(0.0),
            load_average_15m: Some(0.0),
            disk_read_bytes: disk,
            disk_write_bytes: disk,
            network_receive_bytes: network,
            network_transmit_bytes: network,
            source_statuses: Vec::new(),
        }
    }

    #[tokio::test]
    async fn swap_history_is_persisted_without_filling_unknown_samples() {
        let pool = crate::test_support::setup_test_db().await;
        let mut current = sample(Utc::now().timestamp(), Some(100), Some(100));
        persist_sample(&pool, &current, &current.metrics(None), 7, false)
            .await
            .unwrap();
        let stored: Option<f64> = sqlx::query_scalar(
            "SELECT swap_percent FROM system_monitoring_samples WHERE sampled_at = ?",
        )
        .bind(current.sampled_at)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(stored, Some(25.0));
        current.sampled_at += 60;
        current.swap_percent = None;
        persist_sample(&pool, &current, &current.metrics(None), 7, false)
            .await
            .unwrap();
        let stored: Option<f64> = sqlx::query_scalar(
            "SELECT swap_percent FROM system_monitoring_samples WHERE sampled_at = ?",
        )
        .bind(current.sampled_at)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(stored, None);
    }

    #[tokio::test]
    async fn cleanup_worker_removes_only_expired_samples_and_records_success() {
        let pool = crate::test_support::setup_test_db().await;
        let runtime = SystemMonitoringRuntime::load(&pool).await.unwrap();
        let now = Utc::now().timestamp();
        sqlx::query("UPDATE system_monitoring_settings SET retention_days = 3")
            .execute(&pool)
            .await
            .unwrap();
        for at in [now - 4 * 86_400, now - 2 * 86_400] {
            sqlx::query("INSERT INTO system_monitoring_samples (sampled_at, available_source_count) VALUES (?, 0)")
                .bind(at).execute(&pool).await.unwrap();
        }
        sqlx::query("INSERT INTO system_monitoring_cleanup_tasks (created_at) VALUES (?)")
            .bind(now)
            .execute(&pool)
            .await
            .unwrap();
        run_cleanup_tasks(&pool, &runtime).await.unwrap();
        let samples: Vec<i64> =
            sqlx::query_scalar("SELECT sampled_at FROM system_monitoring_samples")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(samples, [now - 2 * 86_400]);
        let status: String =
            sqlx::query_scalar("SELECT status FROM system_monitoring_cleanup_tasks")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(status, "succeeded");
    }

    #[tokio::test]
    async fn disabled_history_still_publishes_current_samples() {
        let pool = crate::test_support::setup_test_db().await;
        let runtime = Arc::new(SystemMonitoringRuntime::load(&pool).await.unwrap());
        runtime.settings.write().await.history_collection_enabled = false;
        spawn_sampler(pool.clone(), Arc::clone(&runtime));
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if runtime.current.read().await.is_some()
                    && *runtime.collection_state.read().await
                        == SystemMonitoringCollectionState::Stopped
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM system_monitoring_samples")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 0);
        assert!(runtime.current.read().await.as_ref().unwrap().sampled_at > 0);
    }

    #[tokio::test]
    async fn sampler_restart_respects_the_persisted_interval() {
        let pool = crate::test_support::setup_test_db().await;
        let sample = sample(Utc::now().timestamp() - 60, None, None);
        persist_sample(&pool, &sample, &sample.metrics(None), 7, false)
            .await
            .unwrap();
        let runtime = Arc::new(SystemMonitoringRuntime::load(&pool).await.unwrap());
        spawn_sampler(pool.clone(), Arc::clone(&runtime));
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if runtime.current.read().await.is_some() {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        let samples: Vec<i64> =
            sqlx::query_scalar("SELECT sampled_at FROM system_monitoring_samples")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(samples, [sample.sampled_at]);
    }

    #[test]
    fn rate_requires_previous_sample() {
        let current = sample(60, Some(600), Some(1_200));
        assert_eq!(current.metrics(None).disk_read_bytes_per_second, None);
    }

    #[test]
    fn rate_distinguishes_real_zero_from_missing() {
        let previous = sample(60, Some(600), Some(1_200));
        let current = sample(120, Some(600), Some(1_200));
        let metrics = current.metrics(Some(&previous));
        assert_eq!(metrics.disk_read_bytes_per_second, Some(0.0));
        assert_eq!(metrics.network_receive_bytes_per_second, Some(0.0));
    }

    #[test]
    fn rate_rejects_counter_reset_and_long_gap() {
        let previous = sample(60, Some(600), Some(1_200));
        let reset = sample(120, Some(100), Some(100));
        assert_eq!(
            reset.metrics(Some(&previous)).disk_read_bytes_per_second,
            None
        );
        let delayed = sample(211, Some(1_000), Some(2_000));
        assert_eq!(
            delayed.metrics(Some(&previous)).disk_read_bytes_per_second,
            None
        );
    }
}
