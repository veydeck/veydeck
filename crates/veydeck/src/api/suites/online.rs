//! 官方套件目录。只有经过签名验证的索引能指定待下载的发布资产。
use super::*;
use crate::services::release_channels::LatestChannels;
use std::time::Duration;
use tokio::sync::Mutex;

const PUBLIC_KEY: &str = "65MSMgMRbNrE3Bl6D4m0ibD+xujV0LUFY26C6n+uJ0Q=";
const ORIGIN: &str = match option_env!("VEYDECK_SUITE_INDEX_ORIGIN") {
    Some(origin) => origin,
    None => "https://veydeck.github.io/veydeck-suites",
};
const MAX_INDEX: usize = 16 * 1024 * 1024;
static REFRESH: Mutex<()> = Mutex::const_new(());
static DOWNLOADS: [Mutex<()>; 32] = [const { Mutex::const_new(()) }; 32];

/// 每个版本携带原始清单，便于与本地包使用同一兼容性和语言规则。
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Release {
    pub manifest: SuiteManifest,
    pub sha256: String,
    pub size_bytes: i64,
    tag: String,
    asset: String,
    pub published_at: String,
}
/// 图标随索引签名，客户端无需直接访问外部站点。
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Group {
    pub suite_id: String,
    pub icon: String,
    pub versions: Vec<Release>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Index {
    schema_version: u32,
    suites: Vec<Group>,
}

/// 签名覆盖原始字节，校验通过后才解释清单和资源路径。
fn verify(body: &[u8], signature: &[u8]) -> ApiResult<Vec<Group>> {
    let invalid = || ApiError::BadRequest("Invalid official suite index or signature".into());
    ring::signature::UnparsedPublicKey::new(
        &ring::signature::ED25519,
        STANDARD.decode(PUBLIC_KEY).map_err(|_| invalid())?,
    )
    .verify(body, signature)
    .map_err(|_| invalid())?;
    validate_index(serde_json::from_slice(body).map_err(|_| invalid())?)
}

/// 历史签名索引可能包含全部版本。目录与下载接口共用筛选结果，避免按旧摘要下载。
fn validate_index(mut index: Index) -> ApiResult<Vec<Group>> {
    let invalid = || ApiError::BadRequest("Invalid official suite index or signature".into());
    if index.schema_version != 1 || index.suites.is_empty() {
        return Err(invalid());
    }
    let mut seen = BTreeSet::new();
    for group in &mut index.suites {
        validate_id("suiteId", &group.suite_id)?;
        if !seen.insert(group.suite_id.clone())
            || group.versions.is_empty()
            || !group.icon.starts_with("data:image/png;base64,iVBOR")
        {
            return Err(invalid());
        }
        let mut versions = Vec::new();
        let mut tags = BTreeSet::new();
        for release in std::mem::take(&mut group.versions) {
            let meta = &release.manifest.metadata;
            let version = semver::Version::parse(&meta.version).map_err(|_| invalid())?;
            if meta.suite_id != group.suite_id
                || !tags.insert(release.tag.clone())
                || release.tag != format!("{}-{}", meta.suite_id, meta.version)
                || release.asset != format!("{}.vsp", release.tag)
                || !(1..=MAX_SUITE_PACKAGE_BYTES as i64).contains(&release.size_bytes)
                || release.sha256.len() != 64
                || !release.sha256.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return Err(invalid());
            }
            versions.push((version, release));
        }
        versions.sort_by(|(a, _), (b, _)| b.cmp_precedence(a));
        let mut channels = LatestChannels::default();
        group.versions = versions
            .into_iter()
            .filter(|(version, _)| channels.take(version))
            .map(|(_, release)| release)
            .collect();
    }
    Ok(index.suites)
}

/// 禁止任意跨域跳转，限制下载时间和解压前实际收到的字节数。
async fn fetch(url: String, limit: usize) -> ApiResult<Vec<u8>> {
    let failed = |err: reqwest::Error| {
        ApiError::Internal(format!("Suite download failed: {}", err.without_url()))
    };
    let client = reqwest::Client::builder()
        .https_only(true)
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(120))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() < 3
                && attempt.url().scheme() == "https"
                && attempt.url().port().is_none()
                && matches!(
                    attempt.url().host_str(),
                    Some("release-assets.githubusercontent.com" | "objects.githubusercontent.com")
                )
            {
                attempt.follow()
            } else {
                attempt.error("Unexpected suite redirect")
            }
        }))
        .build()
        .map_err(failed)?;
    let mut response = client
        .get(url)
        .send()
        .await
        .map_err(failed)?
        .error_for_status()
        .map_err(failed)?;
    let mut data = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(failed)? {
        if data.len() + chunk.len() > limit {
            return Err(ApiError::BadRequest("Suite download too large".into()));
        }
        data.extend_from_slice(&chunk);
    }
    Ok(data)
}

/// 关闭源时保留最后有效副本，禁止继续通过该源下载。
pub(crate) async fn enabled(pool: &DbPool) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT COALESCE((SELECT suite_online_enabled FROM system_config WHERE id=1),1)",
    )
    .fetch_one(pool)
    .await
}
/// 缓存损坏时仍允许管理本地套件。
pub(crate) async fn cached(
    pool: impl sqlx::Executor<'_, Database = sqlx::Sqlite>,
) -> sqlx::Result<(Vec<Group>, Option<i64>)> {
    let row = sqlx::query_as::<_, (Vec<u8>, Vec<u8>, i64)>(
        "SELECT body,signature,refreshed_at FROM suite_index WHERE id=1",
    )
    .fetch_optional(pool)
    .await?;
    if let Some((body, sig, at)) = row
        && let Ok(groups) = verify(&body, &sig)
    {
        return Ok((groups, Some(at)));
    }
    Ok((vec![], None))
}

/// 在实际预留写事务中重新检查官方摘要，防止目录刷新与提交交错。
pub(crate) async fn ensure_consistent_package(
    db: &mut sqlx::SqliteConnection,
    package_id: &str,
) -> ApiResult<()> {
    let local=sqlx::query_as::<_,(String,String,String)>("SELECT suite_id,version,checksum FROM suite_packages WHERE package_id=? AND EXISTS(SELECT 1 FROM system_config WHERE id=1 AND suite_online_enabled=1)")
        .bind(package_id).fetch_optional(&mut *db).await?;
    if let Some((id, version, checksum)) = local
        && cached(db)
            .await?
            .0
            .into_iter()
            .flat_map(|g| g.versions)
            .any(|v| {
                v.manifest.metadata.suite_id == id
                    && v.manifest.metadata.version == version
                    && v.sha256 != checksum
            })
    {
        return Err(ApiError::conflict(
            ErrorCode::SuiteVersionAlreadyExists,
            "local and official suite checksums differ",
        ));
    }
    Ok(())
}

#[derive(Deserialize)]
pub(super) struct Settings {
    enabled: bool,
}
/// 官方源设置在所有节点间共享。
pub(super) async fn settings(
    State(state): State<Arc<AppState>>,
    admin: AuthenticatedAdmin,
    ConnectInfo(conn): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(input): Json<Settings>,
) -> ApiResult<Response> {
    sqlx::query("INSERT INTO system_config(id,suite_online_enabled) VALUES(1,?) ON CONFLICT(id) DO UPDATE SET suite_online_enabled=excluded.suite_online_enabled").bind(input.enabled).execute(&state.metadata_db).await?;
    let ctx = SuiteAuditContext::from_request(&admin, &headers, conn);
    finish_suite_platform_log(
        &state,
        &ctx,
        SuitePlatformLog {
            event: "suite_source_changed",
            method: "PUT",
            request_path: "/api/v1/suites/online",
            target_type: "suite_catalog",
            target_id: "official",
            metadata: serde_json::json!({"enabled":input.enabled}),
            error: None,
        },
    );
    Ok(ApiResponse::ok("Updated").into_response())
}
#[derive(Deserialize)]
pub(super) struct Refresh {
    force: bool,
}
/// 请求失败不触碰原索引。重复的自动刷新在锁内再次判断缓存时效。
pub(super) async fn refresh(
    State(state): State<Arc<AppState>>,
    _admin: AuthenticatedAdmin,
    Json(input): Json<Refresh>,
) -> ApiResult<Response> {
    let pool = &state.metadata_db;
    let _guard = REFRESH.lock().await;
    if !enabled(pool).await? {
        return Err(ApiError::BadRequest("Official source disabled".into()));
    }
    if input.force
        || cached(pool)
            .await?
            .1
            .is_none_or(|at| chrono::Utc::now().timestamp() - at >= 86400)
    {
        let (body, raw) = tokio::try_join!(
            fetch(format!("{ORIGIN}/index.json"), MAX_INDEX),
            fetch(format!("{ORIGIN}/index.json.sig"), 256)
        )?;
        let sig = STANDARD
            .decode(String::from_utf8_lossy(&raw).trim())
            .map_err(|_| ApiError::BadRequest("Invalid index signature".into()))?;
        verify(&body, &sig)?;
        sqlx::query("INSERT OR REPLACE INTO suite_index(id,body,signature,refreshed_at) VALUES(1,?,?,unixepoch())").bind(body).bind(sig).execute(pool).await?;
    }
    Ok(ApiResponse::ok("Refreshed").into_response())
}
#[derive(Deserialize)]
pub(super) struct Download {
    checksum: String,
}
/// 同一摘要的并发请求在锁内复用已验证的本地包，下载中断不写入半成品。
pub(super) async fn download(
    State(state): State<Arc<AppState>>,
    _admin: AuthenticatedAdmin,
    Json(input): Json<Download>,
) -> ApiResult<Response> {
    let id = resolve_package(&state.metadata_db, &input.checksum).await?;
    Ok(
        ApiResponse::success_with_raw("Downloaded", serde_json::json!({"packageId":id}))
            .into_response(),
    )
}

/// 客户端只能选择已签名的摘要，不能指定远程下载地址。
async fn resolve_package(pool: &DbPool, checksum: &str) -> ApiResult<String> {
    let _guard = DOWNLOADS
        [usize::from(checksum.bytes().next().unwrap_or_default()) % DOWNLOADS.len()]
    .lock()
    .await;
    let release = cached(pool)
        .await?
        .0
        .into_iter()
        .flat_map(|g| g.versions)
        .find(|v| v.sha256 == checksum)
        .ok_or(ApiError::NotFound)?;
    let meta = &release.manifest.metadata;
    if !enabled(pool).await?
        || (!crate::models::suites::test_channel_enabled(pool).await?
            && semver::Version::parse(&meta.version).is_ok_and(|v| !v.pre.is_empty()))
    {
        return Err(ApiError::BadRequest(
            "Suite source or channel disabled".into(),
        ));
    }
    validate_min_veydeck_version(&meta.min_veydeck_version)?;
    validate_platform_contract_version(release.manifest.compatibility.platform_contract_version)?;
    let existing = sqlx::query_scalar::<_, String>(
        "SELECT package_id FROM suite_packages WHERE suite_id=? AND version=? AND checksum=?",
    )
    .bind(&meta.suite_id)
    .bind(&meta.version)
    .bind(&release.sha256)
    .fetch_optional(pool)
    .await?;
    let id = if let Some(id) = existing {
        id
    } else {
        let bytes = fetch(
            format!(
                "https://github.com/veydeck/veydeck-suites/releases/download/{}/{}",
                release.tag, release.asset
            ),
            release.size_bytes as usize,
        )
        .await?;
        if bytes.len() != release.size_bytes as usize
            || hex::encode(digest::digest(&digest::SHA256, &bytes)) != release.sha256
        {
            return Err(ApiError::BadRequest("Suite checksum mismatch".into()));
        }
        let (manifest, package) = parse_suite_package(&bytes)?;
        if manifest.metadata.suite_id != meta.suite_id || manifest.metadata.version != meta.version
        {
            return Err(ApiError::BadRequest("Suite identity mismatch".into()));
        }
        store_package(pool, &manifest, &package, &release.sha256)
            .await?
            .0
    };
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 旧索引乱序返回多个版本时也只保留最新候选，仍须检查被淘汰版本的资产路径。
    #[test]
    fn historical_index_filters_only_after_validation() {
        let mut versions = Vec::new();
        for version in [
            "1.0.0",
            "2.0.0-beta.2",
            "1.1.0",
            "1.1.0-rc.1",
            "2.0.0-beta.10",
        ] {
            versions.push(serde_json::json!({
                "manifest": {
                    "kind":"ComposeSuite",
                    "metadata":{"suiteId":"demo","version":version,"name":"demo","slug":"demo",
                        "icon":"icon.png","minVeydeckVersion":"0.1.0"},
                    "compatibility":{"platformContractVersion":1},
                    "runtime":{"type":"compose","composeFile":"compose.yaml"}
                },
                "tag":format!("demo-{version}"),"asset":format!("demo-{version}.vsp"),
                "publishedAt":"", "sha256":"a".repeat(64),"sizeBytes":100
            }));
        }
        let mut data = serde_json::json!({"schemaVersion":1, "suites":[{
            "suiteId":"demo","icon":"data:image/png;base64,iVBOR","versions":versions
        }]});
        let groups = validate_index(serde_json::from_value(data.clone()).unwrap()).unwrap();
        assert_eq!(
            groups[0]
                .versions
                .iter()
                .map(|v| v.manifest.metadata.version.as_str())
                .collect::<Vec<_>>(),
            ["2.0.0-beta.10", "1.1.0"]
        );
        data["suites"][0]["versions"][0]["asset"] = serde_json::json!("invalid.vsp");
        assert!(validate_index(serde_json::from_value(data).unwrap()).is_err());
    }

    /// 发布后直接用生产验签、下载与导入解析器检查所有版本。
    #[tokio::test]
    #[ignore = "requires the published official index and network"]
    async fn verify_published_suites() {
        let body = fetch(format!("{ORIGIN}/index.json"), MAX_INDEX)
            .await
            .unwrap();
        let sig = fetch(format!("{ORIGIN}/index.json.sig"), 256)
            .await
            .unwrap();
        let sig = STANDARD
            .decode(String::from_utf8_lossy(&sig).trim())
            .unwrap();
        let groups = verify(&body, &sig).unwrap();
        assert!(verify(&body[1..], &sig).is_err());
        let pool = crate::test_support::setup_test_db().await;
        sqlx::query("INSERT INTO suite_index VALUES(1,?,?,unixepoch())")
            .bind(&body)
            .bind(&sig)
            .execute(&pool)
            .await
            .unwrap();
        let stable = list_catalog(&pool, None, Some("local"), false)
            .await
            .unwrap();
        assert!(
            stable
                .catalog
                .iter()
                .flat_map(|s| &s.versions)
                .all(|v| !v.prerelease)
        );
        for release in groups.iter().flat_map(|g| &g.versions) {
            if !semver::Version::parse(&release.manifest.metadata.version)
                .unwrap()
                .pre
                .is_empty()
            {
                assert!(resolve_package(&pool, &release.sha256).await.is_err());
            }
        }
        sqlx::query("UPDATE system_config SET suite_test_channel=1")
            .execute(&pool)
            .await
            .unwrap();
        let catalog = list_catalog(&pool, Some("zh-CN"), Some("local"), false)
            .await
            .unwrap();
        assert_eq!(catalog.catalog.len(), groups.len());
        for release in groups.into_iter().flat_map(|group| group.versions) {
            let (first, second) = tokio::join!(
                resolve_package(&pool, &release.sha256),
                resolve_package(&pool, &release.sha256)
            );
            let id = first.unwrap();
            assert_eq!(id, second.unwrap());
            let (manifest, _) = fetch_package_payload(&pool, &id).await.unwrap().unwrap();
            assert_eq!(
                manifest.metadata.suite_id,
                release.manifest.metadata.suite_id
            );
            assert_eq!(manifest.metadata.version, release.manifest.metadata.version);
        }
        let merged = list_catalog(&pool, None, Some("local"), false)
            .await
            .unwrap();
        assert!(
            merged
                .catalog
                .iter()
                .flat_map(|s| &s.versions)
                .all(|v| !v.online)
        );
        // 模拟管理员先导入了同版本不同内容的包，再打开官方源。
        let first = &merged.catalog[0].versions[0];
        let (manifest, package) = fetch_package_payload(&pool, &first.package_id)
            .await
            .unwrap()
            .unwrap();
        delete_packages(&pool, &manifest.metadata.suite_id, Some(&first.package_id))
            .await
            .unwrap();
        let id = import_package(&pool, &manifest, &package, "different-content")
            .await
            .unwrap();
        for library in [true, false] {
            let list = list_catalog(&pool, None, Some("local"), library)
                .await
                .unwrap();
            let local = list
                .catalog
                .iter()
                .flat_map(|s| &s.versions)
                .find(|v| v.package_id == id)
                .unwrap();
            assert_eq!(local.conflicting_checksum.as_ref(), Some(&first.checksum));
            assert!(!local.installable && !local.upgradeable);
        }
        let mut tx = pool.begin().await.unwrap();
        assert!(ensure_consistent_package(&mut tx, &id).await.is_err());
        sqlx::query("UPDATE system_config SET suite_online_enabled=0")
            .execute(&mut *tx)
            .await
            .unwrap();
        ensure_consistent_package(&mut tx, &id).await.unwrap();
    }
}
