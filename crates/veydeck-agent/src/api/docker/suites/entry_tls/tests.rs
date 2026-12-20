//! 使用临时目录、独立 CA 和隔离 Compose 项目测试 HTTPS 入口。
use super::*;
use std::os::unix::fs::PermissionsExt;

/// 所有资源只使用随机项目名；断言失败也回收测试容器和私钥。
struct Fixture(PathBuf);
impl Drop for Fixture {
    fn drop(&mut self) {
        if self.0.join(SUITE_METADATA_FILE).is_file() {
            let _ = std::process::Command::new("docker")
                .arg("compose")
                .arg("-f")
                .arg(self.0.join(COMPOSE_FILE_NAME))
                .arg("-p")
                .arg(self.0.file_name().unwrap())
                .args(["down", "--remove-orphans"])
                .status();
        }
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// 只包含一个 Web 服务的安装请求。
fn payload(project: &str, compose: &str) -> SuiteInstallRequest {
    serde_json::from_value(json!({
        "instanceId":Uuid::new_v4().to_string(),"suiteId":"veydeck.test","version":"1","composeProjectName":project,
        "composeFile":"compose.yaml","files":[{"path":"compose.yaml","contentBase64":STANDARD.encode(compose)}],
        "appEntries":[{"id":"main","title":"Test","type":"proxied_web","service":"web","port":8080}]
    })).unwrap()
}

/// 创建测试凭据，不依赖 Docker。
async fn fixture() -> Fixture {
    let root = std::env::temp_dir().join(format!("vey-tls-{}", Uuid::new_v4()));
    let fixture = Fixture(root.clone());
    fs::create_dir(&root).await.unwrap();
    let compose = "services:\n  web:\n    image: test\n  db:\n    image: db\n";
    fs::write(root.join(COMPOSE_FILE_NAME), compose)
        .await
        .unwrap();
    let mut install_request = payload("example", compose);
    install_request.instance_id = "test".into();
    install(&install_request, &root).await.unwrap();
    fixture
}

/// 使用容器 curl 所依赖的 OpenSSL 校验真实签发链，防止同名证书被判为自签名。
fn verify_openssl_chain(dir: &FsPath, name: &str) {
    let result = std::process::Command::new("openssl")
        .current_dir(dir.join("public"))
        .args([
            "verify",
            "-CAfile",
            "ca.pem",
            "-purpose",
            "sslserver",
            "-verify_hostname",
            name,
            "active/cert.pem",
        ])
        .output()
        .expect("需要 openssl 验证套件证书链");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[tokio::test]
async fn service_material_and_renewal_are_isolated() {
    let f = fixture().await;
    let dir = f.0.join(ROOT).join("web");
    let overlay: Value =
        serde_json::from_slice(&fs::read(f.0.join(OVERLAY)).await.unwrap()).unwrap();
    assert!(overlay["services"].get("db").is_none());
    let mounts = overlay["services"]["web"]["volumes"].as_array().unwrap();
    assert!(mounts.iter().all(|m| m["read_only"] == true));
    assert!(!overlay.to_string().contains("issuer.key"));
    for file in ["issuer.key", "public/active/key.pem", "token"] {
        assert_eq!(
            fs::metadata(dir.join(file))
                .await
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o400
        );
    }
    let now = OffsetDateTime::now_utc();
    assert!(!renewal_due(&dir, now).await.unwrap());
    assert!(renewal_due(&dir, now + Lifetime::days(80)).await.unwrap());
    let old = fs::read(dir.join("public/active/cert.pem")).await.unwrap();
    verify_openssl_chain(&dir, &identity("test", "web"));
    let next = issue(&dir, &identity("test", "web"), None, now)
        .await
        .unwrap();
    activate(&dir, &next).await.unwrap();
    verify_openssl_chain(&dir, &identity("test", "web"));
    assert_ne!(
        old,
        fs::read(dir.join("public/active/cert.pem")).await.unwrap()
    );
    assert_ne!(identity("test", "web"), identity("other", "web"));
    for path in [
        ".entry-tls/web/token",
        "compose.entry-tls.yaml",
        "suite-agent.json",
    ] {
        assert!(validate_package_path(FsPath::new(path)).is_err());
    }
}

/// 使用本机 TLS 服务器验证错误身份、私有信任根、证书有效期和重定向策略。
#[tokio::test]
async fn tls_identity_and_transport_are_mandatory() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let f = fixture().await;
    let other = fixture().await;
    let dir = f.0.join(ROOT).join("web");
    let name = identity("test", "web");
    for expired in [false, true] {
        if expired {
            let generation = issue(
                &dir,
                &name,
                None,
                OffsetDateTime::now_utc() - Lifetime::days(100),
            )
            .await
            .unwrap();
            activate(&dir, &generation).await.unwrap();
        }
        let tls = axum_server::tls_rustls::RustlsConfig::from_pem_file(
            dir.join("public/active/cert.pem"),
            dir.join("public/active/key.pem"),
        )
        .await
        .unwrap();
        let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        socket.set_nonblocking(true).unwrap();
        let addr = socket.local_addr().unwrap();
        let app = axum::Router::new().route(
            "/health",
            axum::routing::get(|| async { axum::response::Redirect::temporary("/other") }),
        );
        let server = tokio::spawn(async move {
            axum_server::from_tcp_rustls(socket, tls)
                .serve(app.into_make_service())
                .await
                .unwrap()
        });
        let valid = client(&dir, &name, addr).await.unwrap();
        let url = format!("https://{name}:{}/health", addr.port());
        let response = valid.get(&url).send().await;
        if expired {
            assert!(response.is_err());
        } else {
            assert_eq!(response.unwrap().status(), 307);
            assert!(
                valid
                    .get(format!("http://{addr}/health"))
                    .send()
                    .await
                    .is_err()
            );
            assert!(
                client(&other.0.join(ROOT).join("web"), &name, addr)
                    .await
                    .unwrap()
                    .get(&url)
                    .send()
                    .await
                    .is_err()
            );
            let wrong = identity("other", "web");
            assert!(
                client(&dir, &wrong, addr)
                    .await
                    .unwrap()
                    .get(format!("https://{wrong}:{}/health", addr.port()))
                    .send()
                    .await
                    .is_err()
            );
        }
        server.abort();
    }
}

/// 即使目标端口能接收 TCP，也不向明文服务发送请求体。
#[tokio::test]
async fn plain_http_listener_is_not_a_ready_service() {
    let f = fixture().await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let app = axum::Router::new().route("/health", axum::routing::get(|| async { "ok" }));
        axum::serve(listener, app).await.unwrap();
    });
    let name = identity("test", "web");
    let result = client(&f.0.join(ROOT).join("web"), &name, addr)
        .await
        .unwrap()
        .get(format!("https://{name}:{}/health", addr.port()))
        .send()
        .await;
    assert!(result.is_err());
    server.abort();
}

/// 用网站管理镜像内的 curl 验证 Agent 的只读挂载及证书链，不接触现有实例。
#[tokio::test]
#[ignore = "requires Docker Compose and a local VEYDECK_TEST_WEBSITE_IMAGE"]
async fn website_manager_healthcheck_accepts_agent_certificate() {
    let f = fixture().await;
    let compose = r#"services:
  web:
    image: ${VEYDECK_TEST_WEBSITE_IMAGE}
    network_mode: none
    tmpfs: [/data]
    stop_grace_period: 1s
    environment:
      VEYDECK_WEBSITES_DEV: "1"
    healthcheck:
      test:
        - CMD-SHELL
        - >-
          test "$$(curl --noproxy '*' --silent --show-error --output /dev/null --write-out '%{http_code}'
          --cacert "$${VEYDECK_ENTRY_TLS_CA_FILE}"
          --resolve "$${VEYDECK_ENTRY_TLS_SERVER_NAME}:8080:127.0.0.1"
          "https://$${VEYDECK_ENTRY_TLS_SERVER_NAME}:8080/health")" = 200
      interval: 1s
      timeout: 3s
      retries: 10
"#;
    fs::write(f.0.join(COMPOSE_FILE_NAME), compose)
        .await
        .unwrap();
    let run = |args: &[&str]| {
        std::process::Command::new("docker")
            .current_dir(&f.0)
            .args(["compose", "-f", COMPOSE_FILE_NAME, "-f", OVERLAY])
            .args(args)
            .status()
    };
    let result = run(&["up", "--pull", "never", "--wait", "--wait-timeout", "25"]);
    assert!(run(&["down"]).unwrap().success());
    assert!(result.unwrap().success());
}

/// 真实 Compose 容器只对测试项目内部提供 HTTPS，不发布主机端口。
#[tokio::test]
#[ignore = "requires isolated VEYDECK_DEV_HOME, Docker and python:3.12-slim"]
async fn real_suite_https_lifecycle() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let home = PathBuf::from(std::env::var("VEYDECK_DEV_HOME").unwrap());
    assert!(home.starts_with(std::env::temp_dir()));
    let project = format!("vey-tls-{}", Uuid::new_v4().simple());
    let root = suite_project_dir(&project);
    assert!(root.starts_with(&home));
    let _guard = Fixture(root.clone());
    let state = Arc::new(crate::test_support::setup_test_state().await);
    let compose = r#"services:
  web:
    image: python:3.12-slim
    stop_grace_period: 1s
    networks: [veydeck-suite-network]
    command:
      - python
      - -c
      - |
        import os, ssl, http.server
        env = os.environ
        token = open(env['VEYDECK_ENTRY_TOKEN_FILE']).read()
        class Handler(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                authenticated = self.headers.get_all('x-veydeck-entry-token') == [token]
                leaked = 'Authorization' in self.headers or 'Cookie' in self.headers
                self.send_response(200 if authenticated and not leaked else 403)
                self.send_header('X-Veydeck-Entry-Token', 'must-not-escape')
                self.send_header('Set-Cookie', 'must-not-escape=1')
                self.send_header('Content-Length', str(len(self.path.encode())))
                self.end_headers()
                self.wfile.write(self.path.encode())
        server = http.server.HTTPServer(('0.0.0.0',8080), Handler)
        ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        ctx.load_cert_chain(env['VEYDECK_ENTRY_TLS_CERT_FILE'],env['VEYDECK_ENTRY_TLS_KEY_FILE'])
        server.socket = ctx.wrap_socket(server.socket,server_side=True)
        server.serve_forever()
networks:
  veydeck-suite-network:
    external: true
"#;
    let install_request = payload(&project, compose);
    install_suite_inner(&state, &install_request, &root)
        .await
        .unwrap();
    let metadata = read_suite_metadata(&project).await.unwrap();
    set_desired_state(&state, &project, true).await.unwrap();
    apply_managed_suite(&state, &project).await.unwrap();
    let entry = &metadata.app_entries[0];
    let uri = format!("/api/v1/agent/docker/suite/{project}/https/proxy/main/path?q=test");
    let mut headers = HeaderMap::new();
    for key in ["x-veydeck-entry-token", "authorization", "cookie"] {
        headers.insert(key, "untrusted".parse().unwrap());
    }
    let response = proxy_suite_entry(
        State(state.clone()),
        DockerOperationContext::system("test"),
        OriginalUri(uri.parse().unwrap()),
        Path(SuiteProxyPath {
            project: project.clone(),
            entry_id: "main".into(),
        }),
        Method::GET,
        headers,
        Body::empty(),
    )
    .await
    .unwrap();
    assert_eq!(response.status(), 200);
    assert!(!response.headers().contains_key("x-veydeck-entry-token"));
    assert!(!response.headers().contains_key(header::SET_COOKIE));
    assert_eq!(
        axum::body::to_bytes(response.into_body(), 1024)
            .await
            .unwrap(),
        "/path?q=test"
    );
    let dir = root.join(ROOT).join("web");
    let name = identity(&metadata.instance_id, "web");
    let ip = resolve_service_ip(&state, &project, "web")
        .await
        .unwrap()
        .parse()
        .unwrap();
    let direct = client(&dir, &name, SocketAddr::new(ip, 8080))
        .await
        .unwrap()
        .get(format!("https://{name}:8080/path"))
        .send()
        .await
        .unwrap();
    assert_eq!(direct.status(), 403);
    let near = issue(
        &dir,
        &name,
        None,
        OffsetDateTime::now_utc() - Lifetime::days(80),
    )
    .await
    .unwrap();
    activate(&dir, &near).await.unwrap();
    // 虽然旧证书仍在有效期内，探测也必须识别尚未重新加载的服务。
    assert!(probe(&state, &metadata, entry).await.is_err());
    apply_managed_suite(&state, &project).await.unwrap();
    assert!(!renewal_due(&dir, OffsetDateTime::now_utc()).await.unwrap());
    probe(&state, &metadata, entry).await.unwrap();
    set_desired_state(&state, &project, false).await.unwrap();
    apply_managed_suite(&state, &project).await.unwrap();
    assert!(probe(&state, &metadata, entry).await.is_err());
    let action = SuiteActionRequest {
        suite_id: metadata.suite_id,
        suite_instance_id: metadata.instance_id,
        compose_project_name: project.clone(),
        remove_data: false,
    };
    uninstall_suite(
        State(state),
        DockerOperationContext::system("test"),
        Path(project),
        Json(action),
    )
    .await
    .unwrap();
    assert!(!root.exists());
}
