//! Web 入口使用独立的服务身份。只有 Agent 保管签发密钥，容器仅获得自身的只读材料。
use super::*;
use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, KeyPair,
    KeyUsagePurpose,
};
use std::net::SocketAddr;
use time::{Duration as Lifetime, OffsetDateTime};
use tokio::fs;

pub(super) const OVERLAY: &str = "compose.entry-tls.yaml";
const ROOT: &str = ".entry-tls";
const TARGET: &str = "/run/veydeck-entry";
const VALIDITY: Lifetime = Lifetime::days(90);
const RENEW_BEFORE: Lifetime = Lifetime::days(15);

impl SuiteAgentMetadata {
    /// 即使没有申请 Runtime 能力，Web 服务也需要跟随生命周期执行证书续签。
    pub(super) fn managed(&self) -> bool {
        self.agent_access.is_some() || self.entry_https
    }
}

/// 限制套件包写入平台保留路径，避免伪造挂载、签发材料或实例身份。
pub(super) fn validate_package_path(path: &FsPath) -> ApiResult<()> {
    if matches!(
        path.iter().next().and_then(|v| v.to_str()),
        Some(
            ROOT | OVERLAY
                | SUITE_METADATA_FILE
                | SUITE_RUNTIME_DIR_NAME
                | SUITE_RUNTIME_OVERRIDE_FILE
                | "compose.resources.yaml"
                | "entry-token"
        )
    ) {
        return Err(ApiError::BadRequest("套件包含平台保留路径".into()));
    }
    Ok(())
}

/// 通过安装身份和服务名派生稳定 DNS 名称，容器 IP 只负责寻址。
fn identity(instance: &str, service: &str) -> String {
    let digest = hash_access_token(&format!("{instance}:{service}"));
    format!("s-{}.suite.invalid", &digest[..40])
}

/// 统一错误中不携带上游地址、请求参数、密钥路径或远端响应。
pub(super) fn unavailable() -> ApiError {
    ApiError::bad_gateway(
        ErrorCode::ExternalRequestFailed,
        "套件 HTTPS 入口不可用，请检查套件版本、服务和证书",
    )
}

/// 以受限权限直接创建秘密，避免写入后修改权限的时间窗口。
async fn secret(path: &FsPath, bytes: &[u8], uid: Option<u32>) -> ApiResult<()> {
    use tokio::io::AsyncWriteExt;
    let mut file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o400)
        .open(path)
        .await?;
    file.write_all(bytes).await?;
    file.sync_all().await?;
    if let Some(uid) = uid {
        std::os::unix::fs::chown(path, Some(uid), None)?;
    }
    Ok(())
}

/// 每个服务独享一个安装级 CA，签发私钥位于容器挂载目录之外。
async fn create_authority(dir: &FsPath, name: &str) -> ApiResult<()> {
    let key = KeyPair::generate().map_err(|_| unavailable())?;
    let mut params = CertificateParams::default();
    // 根证书与服务证书必须有不同的主体，否则 OpenSSL 会把服务证书当作自签名证书。
    params
        .distinguished_name
        .push(DnType::CommonName, format!("CA {name}"));
    params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    let ca = params.self_signed(&key).map_err(|_| unavailable())?;
    secret(
        &dir.join("issuer.key"),
        key.serialize_pem().as_bytes(),
        None,
    )
    .await?;
    fs::write(dir.join("public/ca.pem"), ca.pem()).await?;
    Ok(())
}

/// 先写完整的新一代证书与私钥，再通过相对符号链接原子切换。
async fn issue(
    dir: &FsPath,
    name: &str,
    uid: Option<u32>,
    now: OffsetDateTime,
) -> ApiResult<PathBuf> {
    let ca_key = KeyPair::from_pem(&fs::read_to_string(dir.join("issuer.key")).await?)
        .map_err(|_| unavailable())?;
    let ca =
        CertificateParams::from_ca_cert_pem(&fs::read_to_string(dir.join("public/ca.pem")).await?)
            .and_then(|p| p.self_signed(&ca_key))
            .map_err(|_| unavailable())?;
    let leaf = KeyPair::generate().map_err(|_| unavailable())?;
    let mut params = CertificateParams::new(vec![name.into()]).map_err(|_| unavailable())?;
    params.distinguished_name.push(DnType::CommonName, name);
    params.use_authority_key_identifier_extension = true;
    params.not_before = now - Lifetime::minutes(5);
    params.not_after = now + VALIDITY;
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    let certificate = params
        .signed_by(&leaf, &ca, &ca_key)
        .map_err(|_| unavailable())?;
    let generation = PathBuf::from(Uuid::new_v4().to_string());
    let path = dir.join("public").join(&generation);
    fs::create_dir(&path).await?;
    secret(&path.join("key.pem"), leaf.serialize_pem().as_bytes(), uid).await?;
    fs::write(path.join("cert.pem"), certificate.pem()).await?;
    Ok(generation)
}

/// 容器挂载整个目录，切换链接后重启服务即可加载同一代文件。
async fn activate(dir: &FsPath, generation: &FsPath) -> ApiResult<()> {
    let public = dir.join("public");
    let temp = public.join(format!("next-{}", Uuid::new_v4()));
    fs::symlink(generation, &temp).await?;
    fs::rename(temp, public.join("active")).await?;
    Ok(())
}

/// 同一服务的多个入口复用一组证书和入口令牌。
fn services(entries: &[SuiteAppEntry]) -> ApiResult<BTreeSet<&str>> {
    entries
        .iter()
        .filter(|e| e.entry_type == "proxied_web")
        .map(|e| {
            let service = e.service.as_deref().ok_or_else(unavailable)?;
            validate_id("service", service)?;
            if service.starts_with('-') || e.port.unwrap_or_default() == 0 {
                return Err(unavailable());
            }
            Ok(service)
        })
        .collect()
}

/// 旧安装缺少受信材料时拒绝启用，不能只靠契约版本推断可用性。
pub(super) fn check_installation(metadata: &SuiteAgentMetadata) -> ApiResult<()> {
    let project = suite_project_dir(&metadata.compose_project_name);
    for service in services(&metadata.app_entries)? {
        let root = project.join(ROOT).join(service);
        if !metadata.entry_https
            || !project.join(OVERLAY).is_file()
            || !root.join("public/active/cert.pem").is_file()
            || !root.join("token").is_file()
        {
            return Err(ApiError::BadRequest(
                "套件缺少 HTTPS 入口材料，请迁移并重新安装套件".into(),
            ));
        }
    }
    Ok(())
}

/// 安装时生成 Compose 覆盖文件，秘密只以只读文件提供给所属服务。
pub(super) async fn install(payload: &SuiteInstallRequest, project: &FsPath) -> ApiResult<()> {
    let web = services(&payload.app_entries)?;
    if web.is_empty() {
        return Ok(());
    }
    let compose: serde_yaml::Value =
        serde_yaml::from_str(&fs::read_to_string(project.join(COMPOSE_FILE_NAME)).await?)
            .map_err(|_| ApiError::BadRequest("套件 Compose 配置无效".into()))?;
    let root = project.join(ROOT);
    fs::DirBuilder::new().mode(0o700).create(&root).await?;
    let mut overrides = serde_json::Map::new();
    for service in web {
        let config = compose["services"].get(service).ok_or_else(unavailable)?;
        let uid = match &config["user"] {
            serde_yaml::Value::Null => None,
            value => {
                let user = value
                    .as_str()
                    .map(str::to_owned)
                    .or_else(|| value.as_u64().map(|n| n.to_string()))
                    .unwrap_or_default();
                let id = user.split(':').next().unwrap_or_default();
                if id == "root" {
                    None
                } else {
                    Some(
                        id.parse::<u32>()
                            .ok()
                            .filter(|v| *v != u32::MAX)
                            .ok_or_else(|| {
                                ApiError::BadRequest("套件 Web 服务请使用数字 UID".into())
                            })?,
                    )
                }
            }
        };
        let dir = root.join(service);
        let public = dir.join("public");
        fs::create_dir_all(&public).await?;
        let name = identity(&payload.instance_id, service);
        create_authority(&dir, &name).await?;
        let generation = issue(&dir, &name, uid, OffsetDateTime::now_utc()).await?;
        activate(&dir, &generation).await?;
        let token = dir.join("token");
        secret(&token, generate_suite_access_token()?.as_bytes(), uid).await?;
        overrides.insert(service.into(),json!({
            "volumes":[
                {"type":"bind","source":public,"target":TARGET,"read_only":true,"bind":{"create_host_path":false}},
                {"type":"bind","source":token,"target":"/run/veydeck-entry-token","read_only":true,"bind":{"create_host_path":false}}
            ],
            "environment":{
                "VEYDECK_ENTRY_TLS_CERT_FILE":format!("{TARGET}/active/cert.pem"),
                "VEYDECK_ENTRY_TLS_KEY_FILE":format!("{TARGET}/active/key.pem"),
                "VEYDECK_ENTRY_TLS_CA_FILE":format!("{TARGET}/ca.pem"),
                "VEYDECK_ENTRY_TLS_SERVER_NAME":name,
                "VEYDECK_ENTRY_TOKEN_FILE":"/run/veydeck-entry-token"
            }
        }));
    }
    atomic_write(
        &project.join(OVERLAY),
        json!({"services":overrides}).to_string().as_bytes(),
    )
    .await
}

/// 构建独立信任池，禁止环境代理、公共 CA 和任何自动跳转。
async fn client(dir: &FsPath, name: &str, address: SocketAddr) -> ApiResult<reqwest::Client> {
    let ca = fs::read(dir.join("public/ca.pem"))
        .await
        .map_err(|_| unavailable())?;
    reqwest::Client::builder()
        .use_rustls_tls()
        .https_only(true)
        .tls_info(true)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .tls_built_in_root_certs(false)
        .add_root_certificate(reqwest::Certificate::from_pem(&ca).map_err(|_| unavailable())?)
        .resolve(name, address)
        .connect_timeout(SUITE_ENTRY_CONNECT_TIMEOUT)
        .build()
        .map_err(|_| unavailable())
}

/// 实际连接只使用 Docker 解析结果，身份校验只使用本地受信安装信息。
pub(super) async fn request(
    state: &Arc<AppState>,
    metadata: &SuiteAgentMetadata,
    entry: &SuiteAppEntry,
    method: Method,
    suffix: &str,
) -> ApiResult<reqwest::RequestBuilder> {
    let service = entry.service.as_deref().ok_or_else(unavailable)?;
    validate_id("service", service)?;
    let port = entry.port.ok_or_else(unavailable)?;
    let project = &metadata.compose_project_name;
    let ip = resolve_service_ip(state, project, service)
        .await?
        .parse()
        .map_err(|_| unavailable())?;
    let name = identity(&metadata.instance_id, service);
    let dir = suite_project_dir(project).join(ROOT).join(service);
    let client = client(&dir, &name, SocketAddr::new(ip, port)).await?;
    let token = fs::read_to_string(dir.join("token"))
        .await
        .map_err(|_| unavailable())?;
    if token.is_empty() || !suffix.starts_with('/') {
        return Err(unavailable());
    }
    let mut credential =
        reqwest::header::HeaderValue::from_str(&token).map_err(|_| unavailable())?;
    credential.set_sensitive(true);
    Ok(client
        .request(method, format!("https://{name}:{port}{suffix}"))
        .header("x-veydeck-entry-token", credential))
}

/// HTTPS 健康检查与业务请求使用相同的证书、服务身份与令牌。
pub(super) async fn probe(
    state: &Arc<AppState>,
    metadata: &SuiteAgentMetadata,
    entry: &SuiteAppEntry,
) -> ApiResult<()> {
    let response = request(state, metadata, entry, Method::GET, "/health")
        .await?
        .timeout(SUITE_ENTRY_CONNECT_TIMEOUT)
        .send()
        .await
        .map_err(|_| unavailable())?;
    // 同一 CA 下的旧证书仍可能有效，必须确认服务确实载入了当前代。
    let service = entry.service.as_deref().ok_or_else(unavailable)?;
    let path = suite_project_dir(&metadata.compose_project_name)
        .join(ROOT)
        .join(service)
        .join("public/active/cert.pem");
    let pem = fs::read(path).await?;
    let expected = rustls_pemfile::certs(&mut pem.as_slice())
        .next()
        .ok_or_else(unavailable)??;
    let actual = response
        .extensions()
        .get::<reqwest::tls::TlsInfo>()
        .and_then(|v| v.peer_certificate());
    if response.status() != reqwest::StatusCode::OK || actual != Some(expected.as_ref()) {
        return Err(unavailable());
    }
    Ok(())
}

/// 检查叶证书自身的到期时间，不能依赖目录时间或修改时间。
async fn renewal_due(dir: &FsPath, now: OffsetDateTime) -> ApiResult<bool> {
    let pem = fs::read_to_string(dir.join("public/active/cert.pem")).await?;
    let params = CertificateParams::from_ca_cert_pem(&pem).map_err(|_| unavailable())?;
    Ok(params.not_after <= now + RENEW_BEFORE)
}

/// 持有项目锁时轮换。新身份未通过真实 HTTPS 探测则恢复上一代并重新加载。
pub(super) async fn renew(
    state: &Arc<AppState>,
    metadata: &SuiteAgentMetadata,
    running: &BTreeSet<&str>,
) -> ApiResult<()> {
    use std::os::unix::fs::MetadataExt;
    let project = &metadata.compose_project_name;
    let root = suite_project_dir(project);
    let compose = root.join(COMPOSE_FILE_NAME);
    for service in services(&metadata.app_entries)? {
        let dir = root.join(ROOT).join(service);
        let now = OffsetDateTime::now_utc();
        if !renewal_due(&dir, now).await? {
            continue;
        }
        let old = fs::read_link(dir.join("public/active")).await?;
        if old.components().count() != 1
            || Uuid::parse_str(old.to_str().unwrap_or_default()).is_err()
        {
            return Err(unavailable());
        }
        let uid = fs::metadata(dir.join("token")).await?.uid();
        let next = issue(
            &dir,
            &identity(&metadata.instance_id, service),
            Some(uid),
            now,
        )
        .await?;
        activate(&dir, &next).await?;
        if running.contains(service) {
            let reload = async {
                run_compose_command(project, &compose, &["restart", service]).await?;
                for entry in metadata.app_entries.iter().filter(|entry| {
                    entry.entry_type == "proxied_web" && entry.service.as_deref() == Some(service)
                }) {
                    wait_for_entry(state, metadata, entry).await?;
                }
                Ok::<(), ApiError>(())
            }
            .await;
            if let Err(error) = reload {
                activate(&dir, &old).await?;
                run_compose_command(project, &compose, &["restart", service]).await?;
                fs::remove_dir_all(dir.join("public").join(next)).await?;
                return Err(error);
            }
        }
        fs::remove_dir_all(dir.join("public").join(old)).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
