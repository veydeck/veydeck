//! 服务入口：加载配置、初始化依赖并启动 HTTP 服务。

use api::routes::create_router;
use clap::{Parser, Subcommand};
use rustls::crypto::ring::default_provider;
use shadow_rs::{formatcp, shadow};
use std::io;
use std::net::SocketAddr;
use std::time::Duration;
use tokio::signal;
use tokio_util::sync::CancellationToken;

pub mod acceptor;
pub mod api;
pub mod config;
pub mod crypto;
pub mod db;
pub mod errors;
pub mod models;
pub mod runtime_config;
pub mod security;
pub mod services;
mod shutdown;
pub mod state;
#[cfg(test)]
mod test_support;
pub mod types;

shadow!(build);

const VERSION_INFO: &str = formatcp!(
    r#"{}
commit_hash: {}
build_time: {}
rustc: {}
target: {}"#,
    build::PKG_VERSION,
    build::SHORT_COMMIT,
    build::BUILD_TIME,
    build::RUST_VERSION,
    build::BUILD_TARGET
);
const GRACEFUL_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Parser, Debug)]
#[command(name = "Veydeck", version = VERSION_INFO)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// 在临时数据库副本上检查配置及迁移，避免影响现有服务。
    Preflight,
    /// 启动控制台服务
    Start {
        #[arg(short = 'p', long = "port")]
        http_port: Option<u16>,

        /// 服务监听的 IP 地址或主机名。例如：127.0.0.1 或 0.0.0.0。
        #[arg(long)]
        host: Option<String>,
    },
    /// 初始化运行时配置
    InitRuntimeConfig {
        /// 服务监听的 IP 地址或主机名。例如：127.0.0.1 或 0.0.0.0。
        #[arg(long, default_value = "0.0.0.0")]
        host: String,
        #[arg(short = 'p', long = "port", default_value = crate::config::DEFAULT_CONTROLLER_PORT_STR)]
        http_port: u16,
        /// 默认访问主机名或 IP，用于生成节点默认回连地址。
        #[arg(long)]
        public_host: Option<String>,
    },
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    if let Err(err) = veydeck_upgrade::signature::validate_release_key() {
        eprintln!("{err}");
        return std::process::ExitCode::FAILURE;
    }
    let args = Cli::parse();
    if !matches!(args.command, Commands::Preflight) {
        load_env();
    }
    let _log_guard = (!matches!(args.command, Commands::Preflight))
        .then(|| veydeck_api::logging::init("master"));
    if let Err(err) = config::init() {
        eprintln!("{err}");
        return std::process::ExitCode::FAILURE;
    }
    if default_provider().install_default().is_err() {
        tracing::error!("Failed to install TLS provider");
        return std::process::ExitCode::FAILURE;
    }

    let (listen_host, listen_port, runtime_listen) = match args.command {
        Commands::Preflight => {
            if let Err(err) = runtime_config::validate_existing() {
                eprintln!("{err}");
                return std::process::ExitCode::FAILURE;
            }
            let path = veydeck_contracts::paths::db_dir().join(veydeck_contracts::paths::MASTER_DB);
            if let Err(err) =
                veydeck_api::preflight::check_database(&path, &sqlx::migrate!("./migrations")).await
            {
                eprintln!("{err}");
                return std::process::ExitCode::FAILURE;
            }
            return std::process::ExitCode::SUCCESS;
        }
        Commands::InitRuntimeConfig {
            host,
            http_port,
            public_host,
        } => {
            let public_host = match normalize_public_host(public_host.as_deref()) {
                Ok(value) => value,
                Err(_) => {
                    tracing::error!("Invalid public host");
                    return std::process::ExitCode::FAILURE;
                }
            };
            let cfg = runtime_config::ListenConfig {
                host,
                port: http_port,
                public_host,
            };
            if let Err(err) = runtime_config::save(&cfg) {
                tracing::error!(error = %err, "Failed to save listener configuration");
                return std::process::ExitCode::FAILURE;
            }
            tracing::info!(port = cfg.port, "Listener configured");
            return std::process::ExitCode::SUCCESS;
        }
        Commands::Start { http_port, host } => {
            let runtime_listen = runtime_config::load_or_default();
            let listen_host = host.unwrap_or(runtime_listen.host.clone());
            let listen_port = http_port.unwrap_or(runtime_listen.port);
            (listen_host, listen_port, runtime_listen)
        }
    };

    runtime_config::set_active_config(runtime_config::ListenConfig {
        host: listen_host.clone(),
        port: listen_port,
        public_host: runtime_listen.public_host.clone(),
    });

    let (app, db_for_shutdown) = match create_router().await {
        Ok(app) => app,
        Err(err) => {
            let root_cause = err.root_cause();
            if let Some(io_error) = root_cause.downcast_ref::<io::Error>()
                && io_error.kind() == io::ErrorKind::PermissionDenied
            {
                tracing::error!("Startup failed: permission denied");
                return std::process::ExitCode::FAILURE;
            }
            tracing::error!(error = %err, "Veydeck startup failed");
            return std::process::ExitCode::FAILURE;
        }
    };

    let sans = build_controller_cert_sans(runtime_listen.public_host.as_deref());

    let certs_dir = crate::config::certs_dir();
    let cert_path = certs_dir.join("server.crt");
    let key_path = certs_dir.join("server.key");

    let (cert_pem, key_pem) = if cert_path.exists() && key_path.exists() {
        tracing::debug!("Loading TLS certificate");
        let cert_pem = std::fs::read(&cert_path).expect("Failed to read server certificate");
        let key_pem = std::fs::read(&key_path).expect("Failed to read server private key");
        (cert_pem, key_pem)
    } else {
        tracing::debug!("Generating TLS certificate");
        let issued = veydeck_security::certs::issue_server_cert("veydeck-controller", &sans)
            .expect("Failed to issue TLS certificate for controller");

        if let Err(err) = std::fs::create_dir_all(&certs_dir) {
            tracing::error!(error = %err, "Failed to create certificate directory");
            return std::process::ExitCode::FAILURE;
        }
        if let Err(err) = std::fs::write(&cert_path, &issued.cert_pem) {
            tracing::error!(error = %err, "Failed to save TLS certificate");
            return std::process::ExitCode::FAILURE;
        }
        if let Err(err) = std::fs::write(&key_path, &issued.key_pem) {
            tracing::error!(error = %err, "Failed to save TLS private key");
            return std::process::ExitCode::FAILURE;
        }
        (issued.cert_pem, issued.key_pem)
    };

    let tls_config = axum_server::tls_rustls::RustlsConfig::from_pem(cert_pem, key_pem)
        .await
        .unwrap();

    use std::net::ToSocketAddrs;
    let addr = format!("{}:{}", listen_host, listen_port)
        .to_socket_addrs()
        .expect("Invalid listen address")
        .next()
        .expect("No socket addresses resolved");

    let handle = axum_server::Handle::new();
    let shutdown = CancellationToken::new();
    let app = shutdown::cancel_event_streams_on_shutdown(app, shutdown.clone());

    let listener = match std::net::TcpListener::bind(addr) {
        Ok(l) => {
            tracing::info!(port = listen_port, "HTTPS listener ready");
            l
        }
        Err(err) => {
            if err.kind() == std::io::ErrorKind::AddrInUse {
                tracing::error!(
                    port = listen_port,
                    "Failed to start server: address already in use"
                );
            } else {
                tracing::error!(port = listen_port, error = %err, "Failed to bind server");
            }
            return std::process::ExitCode::FAILURE;
        }
    };

    let acceptor = self::acceptor::HttpOrHttpsAcceptor::new(tls_config, shutdown.clone());
    let mut server = axum_server::Server::from_tcp(listener)
        .acceptor(acceptor)
        .handle(handle.clone());
    // 单个 8 MiB 分块可完整进入流控窗口，连接允许两份分块并行推进。
    server
        .http_builder()
        .http2()
        .initial_stream_window_size(8 * 1024 * 1024)
        .initial_connection_window_size(16 * 1024 * 1024);
    let serving = server.serve(app.into_make_service_with_connect_info::<SocketAddr>());
    tokio::pin!(serving);
    let result = tokio::select! {
        result = &mut serving => result,
        _ = shutdown_signal() => {
            let started = std::time::Instant::now();
            tracing::info!(active_connections = handle.connection_count(), "Server shutting down");
            handle.graceful_shutdown(Some(GRACEFUL_SHUTDOWN_TIMEOUT));
            shutdown.cancel();
            let result = serving.await;
            tracing::info!(
                elapsed_ms = started.elapsed().as_millis() as u64,
                remaining_connections = handle.connection_count(),
                "HTTP server stopped"
            );
            result
        }
    };
    if let Err(error) = result {
        tracing::error!(%error, "Server stopped unexpectedly");
        return std::process::ExitCode::FAILURE;
    }

    db_for_shutdown.close().await;
    tracing::info!("Database connection pool closed");
    std::process::ExitCode::SUCCESS
}

fn load_env() {
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    for dir in cwd.ancestors() {
        let path = dir.join(".env");
        if path.is_file() {
            let _ = dotenvy::from_path(path);
            return;
        }
    }
    let _ = dotenvy::dotenv();
}

/// 规范化默认访问主机，避免首次安装阶段写入 URL、端口或路径。
fn normalize_public_host(value: Option<&str>) -> Result<Option<String>, String> {
    let Some(trimmed) = value.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    if trimmed.contains("://") {
        return Err("public-host must be an IP or domain, without scheme".to_string());
    }
    if trimmed.contains('/') {
        return Err("public-host must not include path".to_string());
    }
    if trimmed.contains(':') {
        return Err("public-host must not include port".to_string());
    }
    Ok(Some(trimmed.to_string()))
}

/// 构造主控服务端证书 SAN，覆盖本地访问、主机名和默认回连地址。
fn build_controller_cert_sans(public_host: Option<&str>) -> Vec<String> {
    let mut sans = Vec::new();
    push_unique_san(&mut sans, "127.0.0.1");
    push_unique_san(&mut sans, "::1");
    push_unique_san(&mut sans, "localhost");

    if let Some(hostname) = detect_hostname() {
        push_unique_san(&mut sans, &hostname);
        push_unique_san(&mut sans, &format!("{hostname}.lan"));
    }
    if let Some(public_host) = public_host.map(str::trim).filter(|value| !value.is_empty()) {
        push_unique_san(&mut sans, public_host);
    }
    sans
}

fn push_unique_san(sans: &mut Vec<String>, value: &str) {
    let trimmed = value.trim();
    if trimmed.is_empty() || sans.iter().any(|item| item == trimmed) {
        return;
    }
    sans.push(trimmed.to_string());
}

fn detect_hostname() -> Option<String> {
    std::env::var("HOSTNAME")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .or_else(|| {
            std::process::Command::new("hostname")
                .output()
                .ok()
                .filter(|output| output.status.success())
                .and_then(|output| String::from_utf8(output.stdout).ok())
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
        })
}

async fn shutdown_signal() {
    let ctrl_c = async {
        signal::ctrl_c()
            .await
            .expect("failed to install Ctrl+C handler");
    };

    #[cfg(unix)]
    let terminate = async {
        signal::unix::signal(signal::unix::SignalKind::terminate())
            .expect("failed to install signal handler")
            .recv()
            .await;
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}

#[test]
fn parse_veydeck_cli_args() {
    let args = Cli::try_parse_from(["app", "start", "-p", "80", "--host", "192.168.1.1"])
        .expect("failed to parse cli args");

    match args.command {
        Commands::Start { http_port, host } => {
            assert_eq!(http_port, Some(80));
            assert_eq!(host.as_deref(), Some("192.168.1.1"));
        }
        _ => panic!("expected Start command"),
    }
}

#[test]
fn parse_veydeck_cli_init_command() {
    let args = Cli::try_parse_from([
        "app",
        "init-runtime-config",
        "--host",
        "0.0.0.0",
        "-p",
        "9000",
        "--public-host",
        "controller.example.com",
    ])
    .expect("failed to parse init command");

    match args.command {
        Commands::InitRuntimeConfig {
            host,
            http_port,
            public_host,
        } => {
            assert_eq!(host, "0.0.0.0");
            assert_eq!(http_port, 9000);
            assert_eq!(public_host.as_deref(), Some("controller.example.com"));
        }
        _ => panic!("expected InitRuntimeConfig command"),
    }
}

#[test]
fn normalize_public_host_accepts_ip_or_domain() {
    assert_eq!(
        normalize_public_host(Some(" 192.168.1.1 ")).unwrap(),
        Some("192.168.1.1".to_string())
    );
    assert_eq!(
        normalize_public_host(Some("controller.example.com")).unwrap(),
        Some("controller.example.com".to_string())
    );
    assert_eq!(normalize_public_host(Some("")).unwrap(), None);
}

#[test]
fn normalize_public_host_rejects_url_port_or_path() {
    assert!(normalize_public_host(Some("https://controller.example.com")).is_err());
    assert!(normalize_public_host(Some("controller.example.com:7310")).is_err());
    assert!(normalize_public_host(Some("controller.example.com/path")).is_err());
}

#[test]
fn build_controller_cert_sans_contains_fixed_local_names() {
    let sans = build_controller_cert_sans(None);
    assert!(sans.contains(&"127.0.0.1".to_string()));
    assert!(sans.contains(&"::1".to_string()));
    assert!(sans.contains(&"localhost".to_string()));
}

#[test]
fn build_controller_cert_sans_adds_public_host_once() {
    let sans = build_controller_cert_sans(Some("127.0.0.1"));
    let count = sans
        .iter()
        .filter(|item| item.as_str() == "127.0.0.1")
        .count();
    assert_eq!(count, 1);

    let sans = build_controller_cert_sans(Some("controller.example.com"));
    assert!(sans.contains(&"controller.example.com".to_string()));
}
