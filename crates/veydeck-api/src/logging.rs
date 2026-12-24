//! Master 与 Agent 共用的运行日志。只接收项目事件，操作审计另行持久化。
mod output;
pub(crate) use output::ARCHIVES;
use std::{
    fmt,
    io::Write,
    time::{Duration, Instant},
};
use tracing::{
    Event, Subscriber,
    field::{Field, Visit},
};
use tracing_appender::non_blocking::{NonBlocking, NonBlockingBuilder, WorkerGuard};
use tracing_subscriber::{
    EnvFilter, Layer,
    layer::{Context, SubscriberExt},
    util::SubscriberInitExt,
};

const MAX_LINE: usize = 4096;

/// 注册一个有界后台队列，每次投递整行。启动失败退出前也需释放守卫以排空队列。
pub fn init(service: &str) -> Option<WorkerGuard> {
    let path = crate::runtime_logs::active_log_path(service).ok()?;
    let (writer, guard) = NonBlockingBuilder::default()
        .buffered_lines_limit(4096)
        .finish(output::Output::new(path));
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::registry()
        .with(filter)
        .with(RuntimeLayer(writer))
        .try_init()
        .ok()?;
    Some(guard)
}

/// 第三方跟踪事件可能包含请求正文或头部，不接入业务日志。
struct RuntimeLayer(NonBlocking);
impl<S: Subscriber> Layer<S> for RuntimeLayer {
    fn enabled(&self, meta: &tracing::Metadata<'_>, _: Context<'_, S>) -> bool {
        meta.is_event()
            && *meta.level() != tracing::Level::TRACE
            && matches!(
                meta.target().split("::").next(),
                Some("veydeck" | "veydeck_agent" | "veydeck_api")
            )
    }
    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        let meta = event.metadata();
        let mut record = Record::default();
        event.record(&mut record);
        let text = line(
            meta.level().as_str(),
            module(meta.target()),
            &record.render(),
        );
        let _ = self.0.clone().write_all(text.as_bytes());
    }
}

/// 按职责合并同类模块，避免将 Rust 模块路径作为用户筛选条件。
fn module(target: &str) -> &str {
    if target.contains("::docker::") {
        return "docker";
    }
    match target.rsplit("::").next().unwrap_or_default() {
        "veydeck" | "veydeck_agent" => "app",
        "db" | "database_maintenance" => "database",
        "routes" | "acceptor" => "server",
        "logging" | "operation_outbox" | "file_task_audit" => "audit",
        "node_runtime_client" | "node_session_reaper" => "runtime",
        "error" => "api",
        "state" => "docker",
        name => name,
    }
}

/// 对意外混入消息的凭据和链接再做一次保护，读写使用同一规则。
pub(crate) fn safe_message(message: &str) -> &str {
    let lower = message.to_ascii_lowercase();
    if [
        "authorization:",
        "bearer ",
        "cookie:",
        "://",
        "-----begin ",
        "password=",
        "token=",
        "secret=",
        "api_key=",
        "apikey=",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
    {
        "[sensitive content redacted]"
    } else {
        message
    }
}

/// 清洗控制字符后按 UTF-8 边界限制整条记录，换行计入长度。
fn line(level: &str, module: &str, message: &str) -> String {
    let mut text = format!(
        "{} {level:<5} [{module}] ",
        chrono::Local::now().format("%Y-%m-%d %H:%M:%S")
    );
    for c in safe_message(message).chars() {
        if text.len() + c.len_utf8() >= MAX_LINE {
            text.truncate(text.floor_char_boundary(MAX_LINE - 4));
            text.push('…');
            break;
        }
        text.push(if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') {
            ' '
        } else {
            c
        });
    }
    text.push('\n');
    text
}

/// 仅输出明确可公开的错误类别，不回显底层库携带的路径、凭据或响应。
fn reason(error: &str) -> Option<&'static str> {
    let lower = error.to_ascii_lowercase();
    [
        "Permission denied",
        "Connection refused",
        "Connection reset",
        "Broken pipe",
        "No space left",
        "Read-only file system",
        "No such file or directory",
        "Address already in use",
        "Certificate expired",
        "Migration checksum mismatch",
        "Removed migration version",
        "Incomplete migration version",
        "Database migration failed",
        "Database is locked",
        "Pool timed out",
        "Timed out",
        "Timeout",
        "Invalid data",
        "Unexpected EOF",
        "Not found",
    ]
    .into_iter()
    .find(|v| lower.contains(&v.to_ascii_lowercase()))
}

/// 业务消息使用固定英文文本，动态参数必须经字段白名单。
#[derive(Default)]
struct Record {
    message: String,
    cause: Option<&'static str>,
    fields: Vec<String>,
}
impl Record {
    /// 失败原因优先于附加字段。
    fn render(mut self) -> String {
        if let Some(cause) = self.cause {
            self.message.push_str(": ");
            self.message.push_str(cause)
        }
        if !self.fields.is_empty() {
            self.message.push_str(" (");
            self.message.push_str(&self.fields.join(", "));
            self.message.push(')');
        }
        self.message
    }
}
impl Visit for Record {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        let key = match field.name() {
            "message" => {
                self.message = format!("{value:?}");
                return;
            }
            "error" | "persist_error" => {
                self.cause = reason(&format!("{value:?}"));
                return;
            }
            "project" | "port" | "count" | "status" | "code" | "operation" | "timeout"
            | "connect" | "outbox" | "event" | "downtime" => field.name(),
            "node_id" => "nodeId",
            "task_id" => "taskId",
            "plan_id" => "planId",
            "target_id" => "targetId",
            "run_id" => "runId",
            "event_id" => "eventId",
            "operation_id" => "operationId",
            "capture_id" => "captureId",
            "transfer_id" => "transferId",
            "container_id" => "containerId",
            "suite_instance_id" => "suiteInstanceId",
            "volume_id" => "volumeId",
            "active_connections" => "activeConnections",
            "deleted_rows" => "deletedRows",
            "reclaimed_pages" => "reclaimedPages",
            "pending_count" => "pendingCount",
            "removed_count" => "removedCount",
            "stopped_count" => "stoppedCount",
            "retry_seconds" => "retrySeconds",
            "event_code" => "eventCode",
            "event_type" => "eventType",
            "instance_id" => "instanceId",
            "failed_container_count" => "failedContainerCount",
            "running_container_count" => "runningContainerCount",
            "sampled_container_count" => "sampledContainerCount",
            "node_sync_attempted" => "attempted",
            "node_sync_succeeded" => "succeeded",
            "node_sync_failed" => "failed",
            "downloaded_bytes" => {
                if let Ok(size) = format!("{value:?}").parse::<u64>() {
                    self.fields.push(format!("size={}", size_text(size)))
                }
                return;
            }
            _ => return,
        };
        let raw = format!("{value:?}");
        let text = raw.trim_matches('"');
        if key == "downtime" && text == "<1ms" {
            self.fields.push("downtime=<1ms".into());
            return;
        }
        if !text.is_empty()
            && text.len() <= 80
            && text
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
        {
            self.fields.push(format!("{key}={text}"));
        }
    }
}

/// 使用 IEC 单位显示传输量。
fn size_text(bytes: u64) -> String {
    let mut size = bytes as f64;
    for unit in ["B", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB"] {
        if size < 1024.0 {
            return format!(
                "{}{unit}",
                format!("{size:.2}")
                    .trim_end_matches('0')
                    .trim_end_matches('.')
            );
        }
        size /= 1024.0;
    }
    unreachable!()
}

/// 单调时钟记录故障持续时间，小时和分钟按整秒显示。
fn duration_text(d: Duration) -> String {
    let s = d.as_secs();
    match s {
        0 if !d.is_zero() && d.as_millis() == 0 => "<1ms".into(),
        0 => format!("{}ms", d.as_millis()),
        1..60 => format!(
            "{}s",
            format!("{:.2}", d.as_secs_f64())
                .trim_end_matches('0')
                .trim_end_matches('.')
        ),
        60..3600 => format!("{}m{:02}s", s / 60, s % 60),
        _ => format!("{}h{:02}m{:02}s", s / 3600, s / 60 % 60, s % 60),
    }
}

/// 每个长期任务或连接持有自己的故障状态，独立记录首次失败和恢复。
#[derive(Default)]
pub struct FailureState(Option<(Instant, Option<&'static str>)>);
impl FailureState {
    /// 仅在首次故障或错误类别变化时通知调用方。
    pub fn failed(&mut self, error: impl fmt::Display) -> bool {
        let kind = reason(&error.to_string());
        let changed = self.0.is_none_or(|(_, last)| last != kind);
        self.0 = Some((self.0.map_or_else(Instant::now, |v| v.0), kind));
        changed
    }
    /// 恢复只消费一次，正常轮询不会产生记录。
    pub fn recovered(&mut self) -> Option<String> {
        self.0
            .take()
            .map(|(start, _)| duration_text(start.elapsed()))
    }
}

/// 周期任务仅在故障出现、类别变化或恢复时输出。宏保留调用模块作为日志来源。
#[macro_export]
macro_rules! observe_job {
    ($state:expr, $result:expr, $failed:literal, $restored:literal $(,)?) => {
        match $result {
            Err(error) => {
                if $state.failed(&error) {
                    tracing::warn!(error = %error, $failed);
                }
            }
            Ok(_) => {
                if let Some(downtime) = $state.recovered() {
                    tracing::info!(%downtime, $restored);
                }
            }
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// 捕获后台队列一次性写入的完整字节，覆盖真实 tracing 字段转换。
    #[derive(Clone, Default)]
    struct Capture(Arc<Mutex<Vec<u8>>>);
    impl Write for Capture {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn formats_only_safe_fields_and_project_events() {
        let sink = Capture::default();
        let (writer, guard) = tracing_appender::non_blocking(sink.clone());
        let subscriber = tracing_subscriber::registry().with(RuntimeLayer(writer));
        tracing::subscriber::with_default(subscriber, || {
            tracing::info!(
                target: "veydeck_agent::api::docker::images",
                downloaded_bytes = 1536,
                task_id = "task-1",
                password = "hidden",
                "Image downloaded"
            );
            tracing::warn!(
                target: "veydeck::db",
                error = %"Permission denied /private/path",
                "Database unavailable"
            );
            tracing::debug!(
                target: "veydeck::api::agent",
                node_id = "abc\nforged",
                response_body = "private",
                "Connection closed"
            );
            tracing::error!(target: "external", "private");
        });
        drop(guard);
        let output = String::from_utf8(sink.0.lock().unwrap().clone()).unwrap();
        let lines: Vec<_> = output.lines().map(|s| &s[20..]).collect();
        assert_eq!(
            lines,
            [
                "INFO  [docker] Image downloaded (size=1.5KiB, taskId=task-1)",
                "WARN  [database] Database unavailable: Permission denied",
                "DEBUG [agent] Connection closed"
            ]
        );
    }

    /// 保留可操作的迁移错误类别，去掉数据库路径等上下文。
    #[test]
    fn migration_failure_is_classified_without_private_details() {
        assert_eq!(
            reason("Database '/private/db': migration checksum mismatch: migration version 1"),
            Some("Migration checksum mismatch")
        );
        assert_eq!(
            reason("Database '/private/db': removed migration version 1"),
            Some("Removed migration version")
        );
    }

    #[test]
    fn controls_and_multibyte_text_cannot_break_line_limit() {
        let text = line("INFO", "app", &format!("abc\r\n\x1b{}", "汉".repeat(4096)));
        assert!(text.len() <= 4096 && text.ends_with("…\n"));
        assert_eq!(text.lines().count(), 1);
        assert!(!line("DEBUG", "app", "Authorization: Bearer hidden").contains("hidden"));
        assert!(!text.contains(['\r', '\x1b']));
    }

    #[test]
    fn independent_failures_report_transitions_once() {
        let mut first = FailureState::default();
        let mut second = FailureState::default();
        assert!(first.failed("Connection refused"));
        assert!(!first.failed("Connection refused"));
        assert!(second.failed("Connection refused"));
        assert!(first.failed("Permission denied"));
        assert!(first.recovered().is_some());
        assert!(first.recovered().is_none());
        assert!(first.failed("Permission denied"));
        assert_eq!(duration_text(Duration::from_secs(3661)), "1h01m01s");
        assert_eq!(duration_text(Duration::from_millis(1240)), "1.24s");
    }
}
