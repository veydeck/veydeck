//! Master、Agent 与运维工具共享的安装目录约定。单项覆盖仅影响对应资源。
use std::{
    env,
    path::{Path, PathBuf},
};

const DEFAULT_PRODUCTION_HOME: &str = "/opt/veydeck";
const DEFAULT_DEV_DATA_DIR: &str = ".veydeck";
pub const MASTER_DB: &str = "master.db";
pub const AGENT_DB: &str = "agent.db";
pub const DB_SUBDIR: &str = "data/db";

/// 保留开发根目录环境变量的含义，data 是该根目录下的业务数据子目录。
fn root() -> PathBuf {
    if use_production_layout() {
        production_home()
    } else {
        dev_base_dir()
    }
}

/// 套件、网站和抓包等持久化数据的共同父目录。
pub fn data_dir() -> PathBuf {
    root().join("data")
}

/// 工具可传入从安装标记检测到的根目录，数据库覆盖路径不再拼接子目录。
pub fn db_dir_under(home: &Path) -> PathBuf {
    env::var_os("VEYDECK_DB_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(DB_SUBDIR))
}

/// 主服务与本地 Agent 使用同一目录中的独立 SQLite 文件。
pub fn db_dir() -> PathBuf {
    db_dir_under(&root())
}

/// 两个服务共用一个日志根目录，文件名由服务角色决定。
pub fn log_dir() -> PathBuf {
    env::var_os("VEYDECK_LOG_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| root().join("logs"))
}

/// 临时资源与持久化业务数据分别管理。
pub fn run_dir() -> PathBuf {
    env::var_os("VEYDECK_RUN_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| root().join("run"))
}

/// Agent 通信目录会挂载给套件，仅允许存放通信资源。
pub fn agent_socket_path() -> PathBuf {
    agent_socket_path_under(&run_dir())
}

/// 运维工具使用检测到的运行目录，服务和工具都允许显式指定完整路径。
pub fn agent_socket_path_under(run: &Path) -> PathBuf {
    env::var_os("VEYDECK_AGENT_SOCKET")
        .map(PathBuf::from)
        .unwrap_or_else(|| run.join("socket/agent/agent.sock"))
}

/// 生命周期锁放在套件不可见的运行目录下。
pub fn agent_lifecycle_lock_path() -> PathBuf {
    run_dir().join(".agent-lifecycle.lock")
}

/// 生产环境的安装根目录。
fn production_home() -> PathBuf {
    env::var_os("VEYDECK_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_PRODUCTION_HOME))
}

/// 开发环境从显式目录或工作区根定位产物。
fn dev_base_dir() -> PathBuf {
    if let Some(value) = env::var_os("VEYDECK_DATA_DIR") {
        return PathBuf::from(value);
    }
    if let Some(value) = env::var_os("VEYDECK_DEV_HOME") {
        return PathBuf::from(value);
    }
    let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("/tmp"));
    let root = find_workspace_root(&cwd).unwrap_or(cwd);
    root.join(DEFAULT_DEV_DATA_DIR)
}

/// 从当前目录向上查找仓库。
fn find_workspace_root(start: &Path) -> Option<PathBuf> {
    for ancestor in start.ancestors() {
        if ancestor.join("crates").is_dir() && ancestor.join("frontend").is_dir() {
            return Some(ancestor.to_path_buf());
        }
    }
    None
}

/// 显式开发目录优先于安装根，其他情况按构建配置决定。
fn use_production_layout() -> bool {
    if env::var_os("VEYDECK_DATA_DIR").is_some() {
        return false;
    }
    if env::var_os("VEYDECK_DEV_HOME").is_some() {
        return false;
    }
    // 如果存在系统基准目录环境变量，即便处于 debug 模式也强制使用生产环境路径布局，保持路径行为的全局一致
    if env::var_os("VEYDECK_HOME").is_some() {
        return true;
    }
    !cfg!(debug_assertions)
}

/// 套件只允许挂载这一目录，避免容器接触主控命令套接字。
pub fn runtime_socket_path() -> PathBuf {
    run_dir().join("socket/runtime/runtime.sock")
}
