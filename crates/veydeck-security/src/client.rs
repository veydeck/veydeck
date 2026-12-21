//! Agent 访问主控时校验证书链、有效期和主机名。
use crate::certs::AGENT_CA_CERT_PEM;
use reqwest::{Certificate, Client, ClientBuilder};

/// 创建带有 CA 根证书配置的单向 TLS `ClientBuilder`。
///
/// 默认配置：
/// - 使用 rustls-tls
/// - 禁用系统代理 (no_proxy)
///
/// # 错误
/// 如果 CA 根证书解析失败，将返回错误。
pub fn tls_client_builder() -> anyhow::Result<ClientBuilder> {
    let ca = Certificate::from_pem(AGENT_CA_CERT_PEM)?;

    Ok(Client::builder()
        .add_root_certificate(ca)
        .use_rustls_tls()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none()))
}

/// 创建带有 CA 根证书配置的单向 TLS `reqwest::Client`。
///
/// # 错误
/// 如果客户端构建失败或证书处理失败，将返回错误。
pub fn build_tls_client() -> anyhow::Result<Client> {
    Ok(tls_client_builder()?
        .connect_timeout(std::time::Duration::from_secs(5))
        .timeout(std::time::Duration::from_secs(20))
        .build()?)
}
