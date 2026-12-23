//! 统一控制台输出。操作按本地时间记录，查询结果只在标题显示时间。

use chrono::Local;
use std::fmt::Display;
use std::io::{self, IsTerminal, Write};

const DIM: &str = "2";
const BOLD: &str = "1";
const CYAN: &str = "36";
const GREEN: &str = "32";
const RED: &str = "31";
const YELLOW: &str = "33";
const TITLE: &str = "1;36";
const ERROR: &str = "1;31";
const URL: &str = "1;32";

/// 区分未安装和已安装但未运行的服务。
pub enum ServiceStatus {
    Running,
    Stopped,
    NotInstalled,
}

/// 标准输出和错误输出可以独立重定向，按实际写入的终端决定是否着色。
struct Style(bool);

impl Style {
    /// 非空 NO_COLOR 优先于终端检测。
    fn for_stream(stream: impl IsTerminal) -> Self {
        Self(stream.is_terminal() && std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty()))
    }

    /// 每次着色后立即复位，避免颜色延续到用户输入或原生命令输出。
    fn paint(&self, code: &str, text: impl Display) -> String {
        if self.0 {
            format!("\x1b[{code}m{text}\x1b[0m")
        } else {
            text.to_string()
        }
    }

    /// 只给多行诊断的首行加时间戳，保留节点清单等内容的缩进。
    fn line(&self, code: &str, message: impl Display) -> String {
        let time = Local::now().format("[%Y-%m-%d %H:%M:%S]").to_string();
        format!("{} {}", self.paint(DIM, time), self.paint(code, message))
    }

    /// 在着色前补齐字段宽度，保证重定向和终端中的列对齐。
    fn field(&self, label: &str, value: &str, code: &str) -> String {
        let label = self.paint(CYAN, format_args!("{label:<14} :"));
        format!("    {label} {}", self.paint(code, value))
    }

    /// 让状态文字和标志使用同一颜色，纯文本也能独立辨识状态。
    fn service(&self, name: &str, status: ServiceStatus) -> String {
        let (symbol, value, code) = match status {
            ServiceStatus::Running => ("●", "Running", GREEN),
            ServiceStatus::Stopped => ("●", "Stopped", RED),
            ServiceStatus::NotInstalled => ("○", "Not Installed", DIM),
        };
        let symbol = self.paint(code, symbol);
        let name = self.paint(BOLD, format_args!("{name:<15}"));
        format!("    {symbol}  {name} : {}", self.paint(code, value))
    }
}

/// 操作阶段与安装脚本沿用同一标题样式。
pub fn section(message: &str) {
    println!("{}", Style::for_stream(io::stdout()).line(TITLE, message));
}

/// 查询标题与明细之间留一行，明细无需重复时间。
pub fn heading(message: &str) {
    section(message);
    println!();
}

/// 在耗时操作执行前提示当前目标。
pub fn info(message: impl Display) {
    println!("{}", Style::for_stream(io::stdout()).line(CYAN, message));
}

/// 仅在操作完成后输出成功提示。
pub fn success(message: impl Display) {
    println!("{}", Style::for_stream(io::stdout()).line(GREEN, message));
}

/// 将可恢复的异常单独写入错误流。
pub fn warning(message: impl Display) {
    eprintln!(
        "{}",
        Style::for_stream(io::stderr()).line(YELLOW, format_args!("Warning: {message}"))
    );
}

/// 统一权限、初始化和命令执行失败的诊断前缀。
pub fn error(message: impl Display) {
    eprintln!(
        "{}",
        Style::for_stream(io::stderr()).line(ERROR, format_args!("Error: {message}"))
    );
}

/// 仅在交互终端等待用户回车换行，管道和重定向需要自行分隔提示。
pub fn prompt(message: &str) -> io::Result<()> {
    let mut stdout = io::stdout();
    let line = Style::for_stream(io::stdout()).line(CYAN, message.trim_end());
    if io::stdin().is_terminal() && stdout.is_terminal() {
        write!(stdout, "{line} ")?;
    } else {
        writeln!(stdout, "{line}")?;
    }
    stdout.flush()
}

/// 弱化不可用的字段，保留实际值的默认前景色。
pub fn field(label: &str, value: &str) {
    let code = if matches!(value, "N/A" | "unknown" | "disabled") {
        DIM
    } else {
        BOLD
    };
    println!(
        "{}",
        Style::for_stream(io::stdout()).field(label, value, code)
    );
}

/// 登录地址采用与安装脚本一致的绿色强调。
pub fn login_url(value: &str) {
    println!(
        "{}",
        Style::for_stream(io::stdout()).field("Login URL", value, URL)
    );
}

/// 服务列表共享标题时间，行内只展示名称和状态。
pub fn service(name: &str, status: ServiceStatus) {
    println!("{}", Style::for_stream(io::stdout()).service(name, status));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 文件输出保留本地时间和多行诊断，不写入终端控制序列。
    #[test]
    fn plain_diagnostic_keeps_one_timestamp_and_indentation() {
        let line = Style(false).line(ERROR, "Error: blocked\n  - node");
        let (time, message) = line.split_once("] ").unwrap();
        chrono::NaiveDateTime::parse_from_str(time, "[%Y-%m-%d %H:%M:%S").unwrap();
        assert_eq!(message, "Error: blocked\n  - node");
    }

    /// 用户名和登录地址长度不同，值的起始列仍应一致。
    #[test]
    fn fields_align_before_adding_color() {
        assert_eq!(
            Style(false).field("Admin username", "admin", BOLD),
            "    Admin username : admin"
        );
        assert_eq!(
            Style(true).field("Login URL", "https://example.test", URL),
            "    \x1b[36mLogin URL      :\x1b[0m \x1b[1;32mhttps://example.test\x1b[0m"
        );
    }

    /// 关闭颜色后，服务状态仍有明确的文字标识。
    #[test]
    fn service_states_are_readable_without_color() {
        for (status, expected) in [
            (ServiceStatus::Running, "    ●  veydeck         : Running"),
            (ServiceStatus::Stopped, "    ●  veydeck         : Stopped"),
            (
                ServiceStatus::NotInstalled,
                "    ○  veydeck         : Not Installed",
            ),
        ] {
            assert_eq!(Style(false).service("veydeck", status), expected);
        }
    }
}
