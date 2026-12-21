//! 按需共享一份节点采样。最后一个接收者离开后释放计数基线和快照。
use super::system_monitoring_resources::{cpu_usage, parse_cpu_times, read_memory};
use std::{
    collections::BTreeMap,
    fs,
    path::Path,
    sync::{Arc, Weak},
    time::{Duration, Instant},
};
use tokio::sync::{Mutex, watch};
use veydeck_contracts::monitoring::{DeviceActivity, MonitorSnapshot};

type Feed = watch::Sender<Option<String>>;
const PERIOD: Duration = Duration::from_secs(2);

/// 弱引用只用于发现仍有观察者的采样任务，不延长任务生命周期。
#[derive(Default)]
pub struct SystemMonitoringRuntime {
    feed: Mutex<Weak<Feed>>,
}

impl SystemMonitoringRuntime {
    /// 同步建立首个订阅，避免并发打开窗口时启动多个采样循环。
    pub async fn subscribe(&self) -> watch::Receiver<Option<String>> {
        let mut feed = self.feed.lock().await;
        if let Some(sender) = feed.upgrade().filter(|s| s.receiver_count() > 0) {
            let mut receiver = sender.subscribe();
            receiver.mark_changed();
            return receiver;
        }
        let (sender, receiver) = watch::channel(None);
        let sender = Arc::new(sender);
        *feed = Arc::downgrade(&sender);
        tokio::spawn(run(sender));
        receiver
    }
}

/// 仅保留最新值，慢连接不积压。阻塞的 procfs 和 sysfs 读取不占用异步执行器。
async fn run(sender: Arc<Feed>) {
    let mut timer = tokio::time::interval(PERIOD);
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut sampler = Sampler::default();
    loop {
        tokio::select! {
            biased;
            _ = sender.closed() => break,
            _ = timer.tick() => {}
        }
        let Ok((next, Ok(frame))) = tokio::task::spawn_blocking(move || {
            let frame = serde_json::to_string(&sampler.sample());
            (sampler, frame)
        })
        .await
        else {
            break;
        };
        sampler = next;
        if sender.send(Some(frame)).is_err() {
            break;
        }
    }
}

/// 单个来源的累计计数。身份包含内核编号，设备改名或替换后重建差分基线。
#[derive(Default, Clone)]
struct Counters {
    identity: String,
    input: u64,
    output: u64,
    operations: Option<u64>,
    included: bool,
}
type Devices = BTreeMap<String, Counters>;

/// 按设备分别求差，计数回退或采样中断时不构造虚假的速率。
fn activity(now: &Devices, old: &Devices, elapsed: Option<f64>) -> Vec<DeviceActivity> {
    now.iter()
        .map(|(name, data)| {
            let previous = old.get(name).filter(|p| p.identity == data.identity);
            let rate =
                |current: u64, prior: u64| Some(current.checked_sub(prior)? as f64 / elapsed?);
            DeviceActivity {
                name: name.clone(),
                input_bytes: data.input,
                output_bytes: data.output,
                included: data.included,
                input_per_second: previous.and_then(|p| rate(data.input, p.input)),
                output_per_second: previous.and_then(|p| rate(data.output, p.output)),
                iops: previous.and_then(|p| rate(data.operations?, p.operations?)),
            }
        })
        .collect()
}

/// 从整盘行读取完成的读写次数与扇区数。Linux diskstats 的计数单位固定为 512 字节。
fn disks() -> Devices {
    fs::read_to_string("/proc/diskstats")
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let fields: Vec<_> = line.split_whitespace().collect();
            let name = *fields.get(2)?;
            let path = Path::new("/sys/class/block").join(name);
            if !path.join("device").exists()
                || path.join("partition").exists()
                || name.starts_with("sr")
            {
                return None;
            }
            let read = |index: usize| fields.get(index)?.parse::<u64>().ok();
            Some((
                name.to_owned(),
                Counters {
                    identity: format!("{}:{}", fields[0], fields[1]),
                    input: read(5)?.checked_mul(512)?,
                    output: read(9)?.checked_mul(512)?,
                    operations: read(3)?.checked_add(read(7)?),
                    included: true,
                },
            ))
        })
        .collect()
}

/// 提供所有非回环网卡供单独观察。汇总优先取已连接物理网卡，无物理网卡时取默认路由。
fn interfaces() -> Devices {
    let mut devices: Devices = fs::read_to_string("/proc/net/dev")
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let (name, stats) = line.split_once(':')?;
            let name = name.trim();
            if name == "lo" {
                return None;
            }
            let path = Path::new("/sys/class/net").join(name);
            let mut fields = stats.split_whitespace();
            Some((
                name.to_owned(),
                Counters {
                    identity: fs::read_to_string(path.join("ifindex")).ok()?,
                    input: fields.next()?.parse().ok()?,
                    output: fields.nth(7)?.parse().ok()?,
                    operations: None,
                    included: path.join("device").exists()
                        && fs::read_to_string(path.join("operstate"))
                            .is_ok_and(|s| s.trim() == "up"),
                },
            ))
        })
        .collect();
    if !devices.values().any(|d| d.included) {
        let routes = fs::read_to_string("/proc/net/route").unwrap_or_default();
        if let Some(device) = routes
            .lines()
            .filter_map(|line| {
                let mut fields = line.split_whitespace();
                let name = fields.next()?;
                (fields.next()? == "00000000").then_some(name)
            })
            .find(|name| devices.contains_key(*name))
            .and_then(|name| devices.get_mut(name))
        {
            device.included = true;
        }
    }
    devices
}

/// 一个采集周期的差分状态，只在活动订阅期间持有。
#[derive(Default)]
struct Sampler {
    time: Option<Instant>,
    cpu: BTreeMap<String, [u64; 8]>,
    disks: Devices,
    interfaces: Devices,
    model: Option<String>,
}

impl Sampler {
    /// 同一帧使用同一单调时钟间隔，墙钟只用于显示。
    fn sample(&mut self) -> MonitorSnapshot {
        let now = Instant::now();
        let elapsed = self
            .time
            .replace(now)
            .map(|t| now.duration_since(t))
            .filter(|d| !d.is_zero() && *d <= PERIOD * 3)
            .map(|d| d.as_secs_f64());
        if elapsed.is_none() {
            self.cpu.clear();
        }
        if self.model.is_none() {
            self.model = fs::read_to_string("/proc/cpuinfo").ok().and_then(|s| {
                s.lines().find_map(|line| {
                    let (key, value) = line.split_once(':')?;
                    matches!(key.trim(), "model name" | "Hardware").then(|| value.trim().to_owned())
                })
            });
        }
        let times: BTreeMap<_, _> = fs::read_to_string("/proc/stat")
            .unwrap_or_default()
            .lines()
            .take_while(|s| s.starts_with("cpu"))
            .filter_map(|line| {
                Some((
                    line.split_whitespace().next()?.to_owned(),
                    parse_cpu_times(line)?,
                ))
            })
            .collect();
        let usage = |key: &str| cpu_usage(times.get(key).copied(), self.cpu.get(key).copied());
        let cpu = usage("cpu");
        let cores = times
            .keys()
            .filter(|name| name.as_str() != "cpu")
            .map(|name| (name.clone(), usage(name).cpu_percent))
            .collect();
        self.cpu = times;
        let mut load = [None; 3];
        for (target, value) in load.iter_mut().zip(
            fs::read_to_string("/proc/loadavg")
                .unwrap_or_default()
                .split_whitespace(),
        ) {
            *target = value.parse().ok();
        }
        let disks = disks();
        let interfaces = interfaces();
        let frame = MonitorSnapshot {
            sampled_at: chrono::Utc::now().timestamp_millis(),
            uptime_seconds: sysinfo::System::uptime(),
            load,
            cpu_model: self.model.clone(),
            cpu,
            cores,
            memory: read_memory(),
            disks: activity(&disks, &self.disks, elapsed),
            interfaces: activity(&interfaces, &self.interfaces, elapsed),
        };
        self.disks = disks;
        self.interfaces = interfaces;
        frame
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rates_require_matching_identity_and_monotonic_counters() {
        let mut old = Devices::new();
        old.insert(
            "sda".into(),
            Counters {
                input: 100,
                operations: Some(10),
                ..Default::default()
            },
        );
        let mut new = old.clone();
        let d = new.get_mut("sda").unwrap();
        d.input = 90;
        d.operations = Some(16);
        let sample = &activity(&new, &old, Some(2.))[0];
        assert_eq!(sample.input_per_second, None);
        assert_eq!(sample.output_per_second, Some(0.));
        assert_eq!(sample.iops, Some(3.));
        assert_eq!(activity(&new, &old, None)[0].iops, None);
        new.get_mut("sda").unwrap().identity = "replacement".into();
        assert_eq!(activity(&new, &old, Some(2.))[0].iops, None);
    }
    #[tokio::test]
    async fn shared_sampler_stops_after_last_subscription() {
        let runtime = SystemMonitoringRuntime::default();
        let (mut a, b) = tokio::join!(runtime.subscribe(), runtime.subscribe());
        assert!(a.same_channel(&b));
        a.changed().await.unwrap();
        let first: MonitorSnapshot = serde_json::from_str(a.borrow().as_ref().unwrap()).unwrap();
        assert_eq!(first.cpu.cpu_percent, None);
        drop(a);
        let c = runtime.subscribe().await;
        assert!(b.same_channel(&c));
        drop((b, c));
        tokio::time::timeout(Duration::from_secs(2), async {
            while runtime.feed.lock().await.upgrade().is_some() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }
}
