//! 运行日志服务：受控文件枚举、轮转安全游标与有界反向扫描。

use std::{
    hash::{Hash, Hasher},
    path::{Path, PathBuf},
    time::SystemTime,
};

use crate::logging::{ARCHIVES, safe_message};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use veydeck_contracts::{
    api::ErrorCode,
    runtime_logs::{
        RuntimeLogAvailability, RuntimeLogFile, RuntimeLogFileList, RuntimeLogLine,
        RuntimeLogQuery, RuntimeLogQueryResult,
    },
};

use crate::error::ApiError;

type ApiResult<T> = Result<T, ApiError>;

const MAX_LIMIT: u32 = 300;
const MAX_SCAN_BYTES: u64 = 8 * 1024 * 1024;
const BUFFER_SIZE: usize = 64 * 1024;

/// 服务名只允许映射到固定文件，不能参与路径拼接。
fn log_name(service: &str) -> ApiResult<&'static str> {
    match service {
        "master" => Ok("master.log"),
        "agent" => Ok("agent.log"),
        _ => Err(ApiError::BadRequest(
            "unsupported runtime log service".into(),
        )),
    }
}

/// 共享日志目录下每个服务独立写入和轮转。
pub(crate) fn active_log_path(service: &str) -> ApiResult<PathBuf> {
    Ok(veydeck_contracts::paths::log_dir().join(log_name(service)?))
}

/// 文件名必须与服务一致，排除其他服务、非日志文件及超限归档。
fn log_name_allowed(service: &str, name: &str) -> bool {
    let Ok(base) = log_name(service) else {
        return false;
    };
    name == base
        || name
            .strip_prefix(base)
            .and_then(|s| s.strip_prefix('.'))
            .is_some_and(|suffix| {
                suffix.len() == 1
                    && suffix
                        .parse::<usize>()
                        .is_ok_and(|n| (1..=ARCHIVES).contains(&n))
            })
}

/// 文件枚举允许与后台归档并发，已移动的文件等待下次刷新。
pub async fn list_runtime_log_files(service_filter: Option<&str>) -> ApiResult<RuntimeLogFileList> {
    let service = service_filter.unwrap_or("master");
    log_name(service)?;
    let dir = veydeck_contracts::paths::log_dir();
    list_service_files(service, &dir).await
}

/// 从共享目录筛选指定服务的普通文件，跳过符号链接和不相关的名称。
async fn list_service_files(service: &str, dir: &Path) -> ApiResult<RuntimeLogFileList> {
    let mut entries = match tokio::fs::read_dir(dir).await {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(RuntimeLogFileList {
                availability: RuntimeLogAvailability::ServiceStopped,
                reason_code: Some("RUNTIME_LOG_DIRECTORY_MISSING".to_string()),
                files: vec![],
            });
        }
        Err(err) => return Err(ApiError::Io(err)),
    };
    let mut files = Vec::new();
    while let Some(entry) = entries.next_entry().await.map_err(ApiError::Io)? {
        let Some(file_name) = entry.file_name().to_str().map(ToString::to_string) else {
            continue;
        };
        if !log_name_allowed(service, &file_name) {
            continue;
        }
        let metadata = match entry.metadata().await {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(ApiError::Io(e)),
        };
        if !metadata.is_file() {
            continue;
        }
        let version = file_identity(service, &file_name, &metadata);
        files.push(RuntimeLogFile {
            service: service.to_string(),
            node_id: local_node_id(service),
            node_name: local_node_name(service),
            file_id: version.clone(),
            file_version: version,
            file_name,
            size_bytes: metadata.len(),
            modified_at: metadata.modified().ok().and_then(format_system_time),
        });
    }
    files.sort_by(|a, b| {
        b.modified_at
            .cmp(&a.modified_at)
            .then_with(|| a.file_name.cmp(&b.file_name))
    });
    Ok(RuntimeLogFileList {
        availability: if files.is_empty() {
            RuntimeLogAvailability::NoLogFiles
        } else {
            RuntimeLogAvailability::Available
        },
        reason_code: files
            .is_empty()
            .then(|| "RUNTIME_LOG_FILES_EMPTY".to_string()),
        files,
    })
}

pub async fn query_runtime_logs(query: RuntimeLogQuery) -> ApiResult<RuntimeLogQueryResult> {
    if query.limit == 0 || query.limit > MAX_LIMIT {
        return Err(ApiError::BadRequest(
            "runtime log limit must be between 1 and 300".to_string(),
        ));
    }
    if query
        .keyword
        .as_ref()
        .is_some_and(|v| v.chars().count() > 100)
        || query
            .target
            .as_ref()
            .is_some_and(|v| v.chars().count() > 100)
    {
        return Err(ApiError::BadRequest(
            "runtime log filter is too long".to_string(),
        ));
    }
    let path = resolve_log_file(&query.service, &query.file_name)?;
    query_file(query, path).await
}

/// 游标与打开后的文件身份绑定，轮转后同名文件不能继续使用旧游标。
async fn query_file(query: RuntimeLogQuery, path: PathBuf) -> ApiResult<RuntimeLogQueryResult> {
    let mut file = tokio::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&path)
        .await
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                stale_cursor()
            } else {
                ApiError::Io(e)
            }
        })?;
    let metadata = file.metadata().await.map_err(ApiError::Io)?;
    let version = file_identity(&query.service, &query.file_name, &metadata);
    if !metadata.is_file() || query.file_id != version {
        return Err(stale_cursor());
    }
    let file_len = metadata.len();
    let mut cursor = match query.cursor.as_deref() {
        Some(value) => decode_cursor(value, &version)?,
        None => file_len,
    };
    if cursor > file_len {
        return Err(stale_cursor());
    }

    let mut lines = Vec::new();
    let mut scanned = 0u64;
    let mut leftover = Vec::new();
    while cursor > 0 && lines.len() < query.limit as usize && scanned < MAX_SCAN_BYTES {
        let read_len = cursor.min(BUFFER_SIZE as u64).min(MAX_SCAN_BYTES - scanned) as usize;
        let start = cursor - read_len as u64;
        file.seek(std::io::SeekFrom::Start(start))
            .await
            .map_err(ApiError::Io)?;
        let mut buffer = vec![0; read_len];
        file.read_exact(&mut buffer).await.map_err(ApiError::Io)?;
        scanned += read_len as u64;
        cursor = start;
        buffer.extend_from_slice(&leftover);
        leftover.clear();
        let mut offset = start;
        let mut parts: Vec<(u64, &[u8])> = buffer
            .split(|byte| *byte == b'\n')
            .map(|part| {
                let current = offset;
                offset += part.len() as u64 + 1;
                (current, part)
            })
            .collect();
        if cursor > 0 && !parts.is_empty() {
            leftover = parts.remove(0).1.to_vec();
        }
        for (line_offset, raw) in parts.into_iter().rev() {
            let raw = String::from_utf8_lossy(raw)
                .trim_end_matches(['\r', '\n'])
                .to_string();
            if raw.is_empty() {
                continue;
            }
            let line = parse_runtime_log_line(line_offset, &raw);
            if matches_query(&line, &query) {
                lines.push(line);
                if lines.len() == query.limit as usize {
                    cursor = line_offset;
                    break;
                }
            }
        }
    }
    // 扫描预算恰好落在行内时，将未处理的行尾交给下一页，避免半行被误判。
    if scanned >= MAX_SCAN_BYTES && cursor > 0 && lines.len() < query.limit as usize {
        cursor += leftover.len().min(4096) as u64;
    }
    let scan_truncated =
        scanned >= MAX_SCAN_BYTES && cursor > 0 && lines.len() < query.limit as usize;
    Ok(RuntimeLogQueryResult {
        lines,
        next_cursor: (cursor > 0).then(|| encode_cursor(&version, cursor)),
        has_more: cursor > 0,
        scan_truncated,
        file_version: version,
    })
}

fn resolve_log_file(service: &str, file_name: &str) -> ApiResult<PathBuf> {
    let name = Path::new(file_name);
    if name.components().count() != 1 || !log_name_allowed(service, file_name) {
        return Err(ApiError::BadRequest(
            "invalid runtime log file name".to_string(),
        ));
    }
    Ok(veydeck_contracts::paths::log_dir().join(name))
}
fn file_identity(service: &str, file_name: &str, metadata: &std::fs::Metadata) -> String {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    service.hash(&mut hasher);
    file_name.hash(&mut hasher);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        metadata.dev().hash(&mut hasher);
        metadata.ino().hash(&mut hasher);
    }
    format!("{:016x}", hasher.finish())
}
fn encode_cursor(version: &str, offset: u64) -> String {
    format!("{version}:{offset}")
}
fn decode_cursor(cursor: &str, version: &str) -> ApiResult<u64> {
    let Some((actual, offset)) = cursor.split_once(':') else {
        return Err(stale_cursor());
    };
    if actual != version {
        return Err(stale_cursor());
    }
    offset.parse().map_err(|_| stale_cursor())
}
fn stale_cursor() -> ApiError {
    ApiError::conflict(
        ErrorCode::RuntimeLogCursorStale,
        "runtime log file was rotated or truncated",
    )
}

/// 严格解析服务本地时间与模块前缀。异常行不回传未经审查的原始内容。
fn parse_runtime_log_line(offset: u64, raw: &str) -> RuntimeLogLine {
    let mut line = RuntimeLogLine {
        offset,
        timestamp: None,
        level: None,
        target: None,
        source: None,
        message: "[invalid log record]".into(),
        parse_error: true,
    };
    let Some((timestamp, rest)) = raw.split_at_checked(19) else {
        return line;
    };
    let Some((level, body)) = rest.strip_prefix(' ').and_then(|s| s.split_once(" [")) else {
        return line;
    };
    let Some((module, message)) = body.split_once("] ") else {
        return line;
    };
    let level = level.trim_end();
    if !matches!(level, "INFO" | "DEBUG" | "WARN" | "ERROR")
        || module.is_empty()
        || !module
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b == b'_' || b.is_ascii_digit())
        || message.is_empty()
        || raw.len() > 4096
        || raw.chars().any(char::is_control)
        || chrono::NaiveDateTime::parse_from_str(timestamp, "%Y-%m-%d %H:%M:%S").is_err()
    {
        return line;
    }
    line.timestamp = Some(timestamp.into());
    line.level = Some(level.into());
    line.target = Some(module.into());
    line.message = safe_message(message).into();
    line.parse_error = false;
    line
}
fn matches_query(line: &RuntimeLogLine, query: &RuntimeLogQuery) -> bool {
    if let Some(level) = query
        .level
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        && !line
            .level
            .as_deref()
            .is_some_and(|v| v.eq_ignore_ascii_case(level))
    {
        return false;
    }
    if let Some(target) = query
        .target
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        && !line.target.as_deref().unwrap_or_default().contains(target)
    {
        return false;
    }
    if let Some(keyword) = query
        .keyword
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        && ![
            line.timestamp.as_deref(),
            line.level.as_deref(),
            line.target.as_deref(),
            Some(line.message.as_str()),
        ]
        .into_iter()
        .flatten()
        .any(|field| field.contains(keyword))
    {
        return false;
    }
    true
}
fn format_system_time(value: SystemTime) -> Option<String> {
    let value: chrono::DateTime<chrono::Utc> = value.into();
    Some(value.to_rfc3339())
}
fn local_node_id(service: &str) -> Option<String> {
    (service == "agent").then(|| "local".to_string())
}
fn local_node_name(service: &str) -> Option<String> {
    (service == "agent").then(|| "Local Node".to_string())
}
#[cfg(test)]
mod tests {
    use super::*;
    /// 文件追加不影响较早页，轮转后必须重新选择文件。
    #[tokio::test]
    async fn filters_and_pages_until_file_rotation() {
        let dir = std::env::temp_dir().join(format!(
            "veydeck-query-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_micros()
        ));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("agent.log");
        let mut body =
            String::from("2026-01-01 10:00:00 WARN  [docker] Operation failed (count=1)\n");
        body.push_str(&"2026-01-01 10:01:00 INFO  [docker] Operation restored\n".repeat(1500));
        body.push_str("2026-01-01 10:02:00 WARN  [docker] Operation failed (count=2)\n2026-01-01 10:03:00 WARN  [app] Operation failed\n");
        std::fs::write(&path, &body).unwrap();
        let mut query = RuntimeLogQuery {
            service: "agent".into(),
            node_id: None,
            file_id: file_identity("agent", "agent.log", &path.metadata().unwrap()),
            file_name: "agent.log".into(),
            level: Some("warn".into()),
            target: Some("docker".into()),
            keyword: Some("failed".into()),
            limit: 1,
            cursor: None,
        };
        let first = query_file(query.clone(), path.clone()).await.unwrap();
        assert_eq!(first.lines[0].message, "Operation failed (count=2)");
        query.cursor = first.next_cursor;
        std::fs::write(
            &path,
            format!("{body}2026-01-01 10:04:00 WARN  [docker] Operation failed\n"),
        )
        .unwrap();
        let second = query_file(query.clone(), path.clone()).await.unwrap();
        assert_eq!(second.lines[0].message, "Operation failed (count=1)");
        assert!(!second.has_more);
        std::fs::rename(&path, dir.join("agent.log.1")).unwrap();
        std::fs::write(&path, body).unwrap();
        let err = query_file(query, path).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::RuntimeLogCursorStale);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn shared_directory_filters_by_service_and_archive_number() {
        let dir = std::env::temp_dir().join(format!(
            "veydeck-log-list-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_micros()
        ));
        std::fs::create_dir(&dir).unwrap();
        for name in [
            "master.log",
            "agent.log",
            "master.log.1",
            "master.log.6",
            "other.log",
        ] {
            std::fs::write(dir.join(name), b"").unwrap();
        }
        std::os::unix::fs::symlink("agent.log", dir.join("master.log.2")).unwrap();
        let master = list_service_files("master", &dir).await.unwrap();
        assert_eq!(master.files.len(), 2);
        assert!(
            master
                .files
                .iter()
                .all(|f| matches!(f.file_name.as_str(), "master.log" | "master.log.1"))
        );
        let agent = list_service_files("agent", &dir).await.unwrap();
        assert_eq!(agent.files.len(), 1);
        assert_eq!(agent.files[0].file_name, "agent.log");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rejects_traversal() {
        assert!(resolve_log_file("master", "../secret").is_err());
    }
    #[test]
    fn cursor_checks_file_version() {
        assert!(decode_cursor("old:10", "new").is_err());
        assert_eq!(decode_cursor("new:10", "new").unwrap(), 10);
    }
    #[test]
    fn parses_text_only_and_rejects_unknown_files() {
        for input in [
            "Authorization: bearer x",
            r#"{"level":"INFO","message":"raw"}"#,
            "2026-12-01 00:00:00 INFO  [app] invalid\nline",
        ] {
            let line = parse_runtime_log_line(0, input);
            assert!(line.parse_error);
            assert!(!line.message.contains(input));
        }
        let line = parse_runtime_log_line(
            9,
            "2026-12-01 00:00:00 WARN  [docker] Service unavailable (status=503)",
        );
        assert_eq!(line.level.as_deref(), Some("WARN"));
        assert_eq!(line.target.as_deref(), Some("docker"));
        assert_eq!(line.message, "Service unavailable (status=503)");
        let redacted = parse_runtime_log_line(
            0,
            "2026-12-01 00:00:00 WARN  [runtime] Request failed (token=hidden)",
        );
        assert_eq!(redacted.message, "[sensitive content redacted]");
        assert!(log_name_allowed("master", "master.log.5"));
        assert!(!log_name_allowed("master", "master.log.6"));
        assert!(!log_name_allowed("agent", "master.log"));
        assert!(!log_name_allowed("master", "agent.log.1"));
        assert!(!log_name_allowed("other", "agent.log"));
        assert!(!log_name_allowed("master", "master.log.2026-12-21"));
        assert!(resolve_log_file("master", "agent.log").is_err());
        assert_eq!(
            active_log_path("master").unwrap().parent(),
            active_log_path("agent").unwrap().parent()
        );
    }
}
