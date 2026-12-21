//! 单个后台写入线程按完整记录轮转，文件不可用时继续输出到标准错误。
use super::line;
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    os::unix::fs::OpenOptionsExt,
    path::PathBuf,
    time::{Duration, Instant},
};

pub(crate) const ARCHIVES: usize = 5;
const FILE_LIMIT: u64 = 10 * 1024 * 1024;

/// 当前文件及归档共享同一目录，大小只由写线程维护。
pub(super) struct Output {
    path: PathBuf,
    current: Option<(File, u64)>,
    limit: u64,
    retry: Option<Instant>,
}

impl Output {
    /// 延迟打开，目录创建或文件权限错误不阻塞服务启动。
    pub(super) fn new(path: PathBuf) -> Self {
        Self {
            path,
            current: None,
            limit: FILE_LIMIT,
            retry: None,
        }
    }

    /// 仅追加服务自己的文件，不跟随符号链接。
    fn open(&self) -> io::Result<(File, u64)> {
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir)?;
        }
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&self.path)?;
        let meta = file.metadata()?;
        if !meta.is_file() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok((file, meta.len()))
    }

    /// 先移动旧归档，避免覆盖尚未移动的新记录。
    fn append(&mut self, buf: &[u8]) -> io::Result<()> {
        let (mut file, mut size) = match self.current.take() {
            Some(pair) => pair,
            None => self.open()?,
        };
        if size > 0 && size + buf.len() as u64 > self.limit {
            for index in (1..ARCHIVES).rev() {
                if let Err(e) = fs::rename(
                    self.path.with_extension(format!("log.{index}")),
                    self.path.with_extension(format!("log.{}", index + 1)),
                ) && e.kind() != io::ErrorKind::NotFound
                {
                    return Err(e);
                }
            }
            fs::rename(&self.path, self.path.with_extension("log.1"))?;
            (file, size) = self.open()?;
        }
        file.write_all(buf)?;
        self.current = Some((file, size + buf.len() as u64));
        Ok(())
    }
}

impl Write for Output {
    /// 文件故障只向控制台提示一次，避免日志递归和反复访问故障磁盘。
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut stderr = io::stderr().lock();
        let _ = stderr.write_all(buf);
        if self
            .retry
            .is_none_or(|t| t.elapsed() >= Duration::from_secs(10))
        {
            match self.append(buf) {
                Ok(()) => {
                    if self.retry.take().is_some() {
                        let _ = stderr
                            .write_all(line("INFO", "logging", "File logging restored").as_bytes());
                    }
                }
                Err(e) => {
                    if self.retry.replace(Instant::now()).is_none() {
                        let _ = stderr.write_all(
                            line(
                                "WARN",
                                "logging",
                                &format!("File logging unavailable: {}", e.kind()),
                            )
                            .as_bytes(),
                        );
                    }
                }
            }
        }
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rotates_whole_lines_and_keeps_five_archives() {
        let dir = std::env::temp_dir().join(format!(
            "veydeck-log-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_micros()
        ));
        fs::create_dir(&dir).unwrap();
        let mut output = Output::new(dir.join("agent.log"));
        output.limit = 3;
        for n in 0..9 {
            output.append(format!("{n}\n").as_bytes()).unwrap();
        }
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 6);
        assert_eq!(fs::read_to_string(&output.path).unwrap(), "8\n");
        for i in 1..=5 {
            assert_eq!(
                fs::read_to_string(dir.join(format!("agent.log.{i}"))).unwrap(),
                format!("{}\n", 8 - i)
            );
        }
        fs::remove_dir_all(dir).unwrap();
    }
}
