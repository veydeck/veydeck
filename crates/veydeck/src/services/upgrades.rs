//! 在线升级服务：同步发布版本、创建计划并驱动目标状态。

mod packages;
pub(crate) use packages::deployment_binaries;
mod preflight;
use crate::models::node_provisioning::get_node_provisioning_by_node_id;
use crate::models::node_runtime_client::NodeRuntimeClient;
use crate::models::node_sessions::get_active_session_by_node_id;
use crate::models::nodes::list_nodes;
use crate::models::system_config;
use crate::models::upgrades::{
    UpgradeArtifactTokenRecord, UpgradeAsset, UpgradeEventRecord, UpgradePlanRecord,
    UpgradeReleaseRecord, UpgradeTargetRecord, count_targets_by_plan, count_targets_by_plan_status,
    get_artifact_token_by_hash, get_plan, get_release_by_version, insert_artifact_token,
    insert_event, insert_plan, insert_target, list_events_by_plan, list_releases,
    list_schedulable_targets, list_targets_by_plan, mark_target_failed, update_plan_status,
    update_target_status, update_targets_status, upsert_release,
};
use crate::services::release_channels::LatestChannels;
use crate::state::DbPool;
use crate::types::{ApiError, ApiResult, new_uuid_v7};
use axum::extract::Multipart;
use chrono::Utc;
use flate2::read::GzDecoder;
pub use preflight::preflight_plan;
use semver::Version;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use tokio::io::AsyncWriteExt;

use veydeck_api::response::ApiResponse as RuntimeApiResponse;
use veydeck_upgrade::{
    COMPONENT_AGENT, COMPONENT_CONTROLLER, component_artifact_names, compute_file_sha256,
    compute_sha256_hex, current_target_triple, extract_named_file_from_tar_gz,
    normalize_target_triple, normalize_version as normalize_semver_version, parse_checksum_text,
    release_package_names, running_executable_sha256, verify_release_signature, verify_sha256,
};

/// 区分主控进程实例，防止同版本覆盖时将发起重启的进程判定为新进程。
static CONTROLLER_PROCESS_TOKEN: LazyLock<String> = LazyLock::new(new_uuid_v7);

/// 串行化计划启动与版本包变更，保证执行期间读取的签名包不会被替换。
static RELEASE_ARTIFACT_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// 创建升级计划的入参。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpgradePlanCreatePayload {
    pub target_version: String,
    pub component: String,
    pub node_ids: Option<Vec<String>>,
    pub include_offline: Option<bool>,
    pub max_concurrency: Option<u32>,
    pub failure_threshold_percent: Option<u32>,
}

/// 套件兼容性检测范围。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SuiteCompatibilityCheckPayload {
    pub node_ids: Option<Vec<String>>,
}

/// 已安装套件实例与目标版本的兼容状态。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SuiteCompatibilityInstance {
    pub instance_id: String,
    pub suite_id: String,
    pub suite_name: String,
    pub node_id: String,
    pub node_name: String,
    pub platform_contract_version: u32,
    pub status: String,
    pub reason: String,
}

/// 目标升级版本与已安装套件的兼容性报告。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SuiteCompatibilityReport {
    pub release_version: String,
    pub supported_suite_contract_versions: Vec<u32>,
    pub compatible: bool,
    pub summary: SuiteCompatibilitySummary,
    pub instances: Vec<SuiteCompatibilityInstance>,
}

/// 套件兼容性检测汇总。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SuiteCompatibilitySummary {
    pub total: usize,
    pub compatible: usize,
    pub incompatible: usize,
}

#[derive(Debug, sqlx::FromRow)]
struct SuiteCompatibilityInstanceRow {
    instance_id: String,
    suite_id: String,
    suite_name: String,
    node_id: String,
    platform_contract_version: i64,
    web_entry: bool,
    migrated: bool,
}

/// 升级操作的可信审计上下文。
#[derive(Debug, Clone)]
pub struct UpgradeAuditContext {
    pub user_id: i64,
    pub username: String,
    pub client_ip: String,
    pub trace_id: String,
}

/// 升级计划详情视图。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpgradePlanDetail {
    pub plan: UpgradePlanRecord,
    pub targets: Vec<UpgradeTargetRecord>,
    pub events: Vec<UpgradeEventRecord>,
    pub node_names: HashMap<String, String>,
}

/// 发布版本列表视图，包含后端权威升级可用性判断。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpgradeReleaseView {
    #[serde(flatten)]
    pub release: UpgradeReleaseRecord,
    pub upgrade_eligible: bool,
    pub node_sync_eligible: bool,
    pub upgrade_block_reason: Option<String>,
}

/// 主控本地缓存后的升级制品。
#[derive(Debug, Clone)]
pub struct CachedUpgradeArtifact {
    pub path: PathBuf,
    pub file_name: String,
    pub sha256: String,
    pub binary_sha256: String,
    pub signature: String,
}

/// Agent 升级 API 请求。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct AgentUpgradePrepareRequest {
    plan_id: String,
    target_id: String,
    target_version: String,
    asset_url: String,
    sha256: String,
    target_triple: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct AgentUpgradeApplyRequest {
    target_id: String,
}

/// Agent 升级状态响应。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AgentUpgradeState {
    current_version: String,
    target_id: Option<String>,
    target_version: Option<String>,
    status: String,
    error_detail: Option<String>,
}

/// 完成替换后的运行指纹；仅在新版 Agent 已经启动后用于最终确认。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AgentUpgradeStatus {
    #[serde(flatten)]
    state: AgentUpgradeState,
    current_binary_sha256: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AgentSystemSummary {
    veydeck_url: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GithubRelease {
    draft: bool,
    tag_name: String,
    html_url: String,
    prerelease: bool,
    published_at: Option<String>,
    assets: Vec<GithubAsset>,
}

#[derive(Debug, Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
    size: Option<i64>,
    content_type: Option<String>,
}

/// 同时返回通道与匹配的版本，避免界面分别读取时出现不一致。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseCatalog {
    pub include_prerelease: bool,
    pub releases: Vec<UpgradeReleaseView>,
}

/// 查询可见版本，保留隐藏版本供已创建的计划继续执行。
pub async fn list_synced_releases(pool: &DbPool) -> ApiResult<ReleaseCatalog> {
    let include_prerelease = system_config::include_prerelease(pool).await?;
    let mut candidates = list_releases(pool)
        .await?
        .into_iter()
        .filter(|release| include_prerelease || release.channel == "stable")
        .filter_map(|release| {
            let version = Version::parse(&release.version).ok()?;
            let view = release_view(release, &version);
            (view.upgrade_eligible || view.node_sync_eligible).then_some((version, view))
        })
        .collect::<Vec<_>>();
    candidates.sort_by(|(a, _), (b, _)| b.cmp_precedence(a));
    // 手动上传和供节点同步的同版包不占在线升级名额。
    let mut channels = LatestChannels::default();
    let releases = candidates
        .into_iter()
        .filter(|(version, view)| {
            view.node_sync_eligible || view.release.source != "github" || channels.take(version)
        })
        .map(|(_, view)| view)
        .collect();
    Ok(ReleaseCatalog {
        include_prerelease,
        releases,
    })
}

/// 与同步入库串行执行，避免关闭通道后仍导入预发布版本。
pub async fn update_release_channel(pool: &DbPool, include: bool) -> ApiResult<ReleaseCatalog> {
    let _guard = RELEASE_ARTIFACT_LOCK.lock().await;
    system_config::set_include_prerelease(pool, include).await?;
    list_synced_releases(pool).await
}

/// 检测目标版本与当前已安装套件实例的平台契约兼容性。
pub async fn check_suite_compatibility(
    pool: &DbPool,
    version: &str,
    payload: SuiteCompatibilityCheckPayload,
) -> ApiResult<SuiteCompatibilityReport> {
    let _guard = RELEASE_ARTIFACT_LOCK.lock().await;
    check_compatibility_locked(pool, version, payload).await
}

/// 预检已持有制品锁，避免首次获取兼容性声明时重复加锁。
async fn check_compatibility_locked(
    pool: &DbPool,
    version: &str,
    payload: SuiteCompatibilityCheckPayload,
) -> ApiResult<SuiteCompatibilityReport> {
    let version = normalize_version(version)?;
    let release = get_release_by_version(pool, &version)
        .await?
        .ok_or_else(|| ApiError::BadRequest(format!("release {version} is not synced")))?;
    let release = if release.supported_suite_contract_versions == "[]" && release.source == "github"
    {
        prepare_platform(pool, &version, current_target_triple()).await?
    } else {
        release
    };
    let supported = serde_json::from_str::<Vec<u32>>(&release.supported_suite_contract_versions)
        .map_err(|err| ApiError::Internal(err.to_string()))?;
    let https = release.suite_entry_https;
    validate_supported_suite_contract_versions(&supported)?;

    let requested_nodes = payload
        .node_ids
        .map(|values| values.into_iter().collect::<HashSet<_>>());
    let node_names = list_nodes(pool)
        .await?
        .into_iter()
        .map(|node| (node.node_id, node.name))
        .collect::<HashMap<_, _>>();
    let rows = sqlx::query_as::<_, SuiteCompatibilityInstanceRow>(
        r#"
        SELECT
            instance.instance_id,
            instance.suite_id,
            catalog.name AS suite_name,
            instance.node_id,
            instance.platform_contract_version,
            EXISTS(SELECT 1 FROM json_each(catalog.manifest_json, '$.appEntries') e
                   WHERE json_extract(e.value,'$.type')='proxied_web') AS web_entry,
            NOT EXISTS(SELECT 1 FROM json_each(catalog.manifest_json, '$.appEntries') e
                WHERE json_extract(e.value,'$.type')='proxied_web' AND NOT EXISTS(
                    SELECT 1 FROM json_each(catalog.manifest_json, '$.services') s
                    WHERE json_extract(s.value,'$.name')=json_extract(e.value,'$.service')
                      AND json_extract(s.value,'$.health.type')='https'
                      AND json_extract(s.value,'$.health.path')='/health'
                      AND json_extract(s.value,'$.health.port')=json_extract(e.value,'$.port')
                )) AS migrated
        FROM suite_instances AS instance
        INNER JOIN suite_packages AS catalog ON catalog.package_id = instance.package_id
        WHERE instance.uninstalled_at IS NULL
        ORDER BY catalog.name, instance.node_id
        "#,
    )
    .fetch_all(pool)
    .await?;

    let instances = rows
        .into_iter()
        .filter(|row| {
            requested_nodes
                .as_ref()
                .is_none_or(|node_ids| node_ids.contains(&row.node_id))
        })
        .map(|row| {
            let contract_version = u32::try_from(row.platform_contract_version).unwrap_or(0);
            let reason = if !supported.contains(&contract_version) {
                "contractVersionNotSupported"
            } else if row.web_entry && !https {
                "suiteEntryHttpsNotSupported"
            } else if row.web_entry && !row.migrated {
                "suiteEntryMigrationRequired"
            } else {
                "supported"
            };
            let compatible = reason == "supported";
            SuiteCompatibilityInstance {
                instance_id: row.instance_id,
                suite_id: row.suite_id,
                suite_name: row.suite_name,
                node_name: node_names
                    .get(&row.node_id)
                    .cloned()
                    .unwrap_or_else(|| row.node_id.clone()),
                node_id: row.node_id,
                platform_contract_version: contract_version,
                status: if compatible {
                    "compatible"
                } else {
                    "incompatible"
                }
                .to_string(),
                reason: reason.into(),
            }
        })
        .collect::<Vec<_>>();
    let compatible_count = instances
        .iter()
        .filter(|instance| instance.status == "compatible")
        .count();
    let incompatible_count = instances.len() - compatible_count;

    Ok(SuiteCompatibilityReport {
        release_version: version,
        supported_suite_contract_versions: supported,
        compatible: incompatible_count == 0,
        summary: SuiteCompatibilitySummary {
            total: instances.len(),
            compatible: compatible_count,
            incompatible: incompatible_count,
        },
        instances,
    })
}

/// 目录同步和单个版本查询共用仓库设置、认证及请求时限。
fn github_release_request(
    client: &reqwest::Client,
    suffix: &str,
) -> ApiResult<reqwest::RequestBuilder> {
    let config = &crate::config::get().upgrade;
    let repository = config.release_repository.trim();
    if repository.is_empty() || !repository.contains('/') {
        return Err(ApiError::BadRequest(
            "upgrade.releaseRepository must use owner/repo format".into(),
        ));
    }
    let mut request = client
        .get(format!(
            "https://api.github.com/repos/{repository}/releases{suffix}"
        ))
        .timeout(Duration::from_secs(30))
        .header(reqwest::header::USER_AGENT, "veydeck-upgrade-manager");
    if let Some(token) = config
        .github_token
        .as_deref()
        .filter(|value| !value.is_empty())
    {
        request = request.bearer_auth(token);
    }
    Ok(request)
}

/// 从 GitHub 同步发布版本元数据。
pub async fn sync_github_releases(pool: &DbPool) -> ApiResult<ReleaseCatalog> {
    // 发布时间与 SemVer 优先级无关，同版节点包也可能在后续页。整批读完再入库。
    let client = reqwest::Client::new();
    let mut releases = Vec::new();
    for page in 1_u32.. {
        let request = github_release_request(&client, &format!("?per_page=100&page={page}"))?;
        let batch = request
            .send()
            .await
            .map_err(|err| ApiError::Internal(format!("failed to sync GitHub releases: {err}")))?
            .error_for_status()
            .map_err(|err| ApiError::BadRequest(format!("GitHub release request failed: {err}")))?
            .json::<Vec<GithubRelease>>()
            .await
            .map_err(|err| ApiError::Internal(format!("failed to parse GitHub releases: {err}")))?;
        let last = batch.len() < 100;
        releases.extend(batch);
        if last {
            break;
        }
    }

    merge_github_releases(pool, releases).await
}

/// 网络请求结束后再读取当前通道，应用请求期间管理员保存的选择。
async fn merge_github_releases(
    pool: &DbPool,
    releases: Vec<GithubRelease>,
) -> ApiResult<ReleaseCatalog> {
    let synced_at = Utc::now().to_rfc3339();
    let _guard = RELEASE_ARTIFACT_LOCK.lock().await;
    let include_prerelease = system_config::include_prerelease(pool).await?;
    let mut candidates = Vec::new();
    for release in releases {
        if release.draft || (release.prerelease && !include_prerelease) {
            continue;
        }
        let tag = release
            .tag_name
            .strip_prefix('v')
            .unwrap_or(&release.tag_name);
        let Ok(target) = Version::parse(tag) else {
            continue;
        };
        if release.prerelease == target.pre.is_empty()
            || (!target.cmp_precedence(&CURRENT_VERSION).is_gt() && target != *CURRENT_VERSION)
        {
            continue;
        }
        candidates.push((target, release));
    }
    candidates.sort_by(|(a, _), (b, _)| b.cmp_precedence(a));
    let mut channels = LatestChannels::default();
    let existing_releases = list_releases(pool)
        .await?
        .into_iter()
        .map(|r| (r.version.clone(), r))
        .collect::<HashMap<_, _>>();
    for (target, release) in candidates {
        let version = target.to_string();
        let channel = if release.prerelease {
            "prerelease"
        } else {
            "stable"
        };

        let raw_assets = release.assets;
        let mut assets = collect_release_package_assets(&version, raw_assets);
        let mut suite_entry_https = false;
        let mut supported_suite_contract_versions = "[]".to_owned();
        let existing = existing_releases.get(&version);
        // 先检查本机三件套，再占用通道名额。同版仅供节点同步，允许只有其他架构。
        let available = if target == *CURRENT_VERSION {
            !assets.is_empty()
        } else {
            assets
                .iter()
                .any(|a| a.target_triple.as_deref() == Some(current_target_triple()))
        };
        if available {
            if target != *CURRENT_VERSION && !channels.take(&target) {
                continue;
            }
        } else if existing.is_none() {
            // 已登记的缺件记录仍需刷新，避免远端撤下附件后继续可选。
            continue;
        }
        if let Some(existing) = existing {
            // 已验证版本锁定内容。同步可以补充新架构，不允许覆盖上传版或已验证平台。
            if existing.source == "upload" {
                continue;
            }
            let previous = packages::assets(existing)?;
            let pinned: HashSet<_> = previous
                .iter()
                .filter(|a| a.component.is_none() && a.signature_sha256.is_some())
                .filter_map(|a| a.target_triple.clone())
                .collect();
            if !pinned.is_empty() {
                if ensure_release_not_running(pool, &version).await.is_err() {
                    continue;
                }
                suite_entry_https = existing.suite_entry_https;
                supported_suite_contract_versions =
                    existing.supported_suite_contract_versions.clone();
                let pinned_names: HashSet<_> = previous
                    .iter()
                    .filter(|a| a.target_triple.as_ref().is_some_and(|p| pinned.contains(p)))
                    .flat_map(|a| {
                        [
                            a.name.clone(),
                            format!("{}.sha256", a.name),
                            format!("{}.sig", a.name),
                        ]
                    })
                    .collect();
                assets.retain(|a| !pinned_names.contains(&a.name));
                assets.extend(
                    previous
                        .into_iter()
                        .filter(|a| pinned_names.contains(&a.name)),
                );
            }
        }
        let checksum_status = packages::status(&assets);
        let signature_status = checksum_status.clone();
        upsert_release(
            pool,
            &UpgradeReleaseRecord {
                release_id: new_uuid_v7(),
                version,
                tag_name: release.tag_name,
                channel: channel.to_string(),
                source: "github".to_string(),
                release_url: release.html_url,
                assets: serde_json::to_string(&assets)
                    .map_err(|err| ApiError::Internal(err.to_string()))?,
                checksum_status: checksum_status.to_string(),
                signature_status: signature_status.to_string(),
                supported_suite_contract_versions,
                suite_entry_https,
                synced_at: synced_at.clone(),
                published_at: release.published_at,
                created_at: synced_at.clone(),
                updated_at: synced_at.clone(),
            },
        )
        .await?;
    }

    list_synced_releases(pool).await
}

/// 主控运行版本是系统升级和节点同步的共同基准。
static CURRENT_VERSION: LazyLock<Version> =
    LazyLock::new(|| Version::parse(env!("CARGO_PKG_VERSION")).expect("Cargo SemVer"));

/// 已验签的整包以缓存摘要为依据，未下载的 GitHub 包必须有同名的两个附件。
fn available_platforms(release: &UpgradeReleaseRecord) -> Vec<String> {
    let Ok(assets) = packages::assets(release) else {
        return vec![];
    };
    assets
        .iter()
        .filter(|asset| asset.component.is_none())
        .filter_map(|asset| {
            let platform = asset.target_triple.as_deref()?;
            let names = release_package_names(&release.version, platform).ok()?;
            if asset.name != names.package {
                return None;
            }
            let available = match asset.signature_status.as_deref() {
                Some("verified") => asset.sha256.is_some() && asset.signature_sha256.is_some(),
                Some("unknown") if release.source == "github" => {
                    [&names.package, &names.checksum, &names.signature]
                        .into_iter()
                        .all(|name| {
                            assets.iter().any(|a| {
                                &a.name == name
                                    && !a.download_url.trim().is_empty()
                                    && a.size.is_none_or(|size| size > 0)
                            })
                        })
                }
                _ => false,
            };
            available.then_some(names.target_triple)
        })
        .collect()
}

/// 仅向设置页提供更高版本，当前版本只允许节点同步。具体目标架构在预检时复核。
fn release_view(release: UpgradeReleaseRecord, target: &Version) -> UpgradeReleaseView {
    let platforms = available_platforms(&release);
    let valid_channel = release.channel
        == if target.pre.is_empty() {
            "stable"
        } else {
            "prerelease"
        };
    let node_sync_eligible = valid_channel && target == &*CURRENT_VERSION && !platforms.is_empty();
    let upgrade_block_reason = if !valid_channel {
        Some("invalidReleaseChannel")
    } else if !target.cmp_precedence(&CURRENT_VERSION).is_gt() {
        Some("targetVersionMustBeHigherThanCurrent")
    } else if !platforms
        .iter()
        .any(|platform| platform == current_target_triple())
    {
        Some("missingControllerPackage")
    } else {
        None
    };
    UpgradeReleaseView {
        node_sync_eligible,
        upgrade_eligible: upgrade_block_reason.is_none(),
        upgrade_block_reason: upgrade_block_reason.map(str::to_owned),
        release,
    }
}

/// 上传入口也使用相同的资格判断。
pub fn build_release_view(release: UpgradeReleaseRecord) -> ApiResult<UpgradeReleaseView> {
    let version =
        Version::parse(&release.version).map_err(|err| ApiError::BadRequest(err.to_string()))?;
    Ok(release_view(release, &version))
}

/// 创建升级计划并展开目标。
pub async fn create_plan(
    pool: &DbPool,
    payload: UpgradePlanCreatePayload,
    audit: &UpgradeAuditContext,
) -> ApiResult<UpgradePlanDetail> {
    create_with(pool, payload, audit, prepare_platform).await
}

/// 将一次预检得到的范围与目标一起写入，失败时整笔回滚。
async fn create_with(
    pool: &DbPool,
    payload: UpgradePlanCreatePayload,
    audit: &UpgradeAuditContext,
    prepare: impl AsyncFn(&DbPool, &str, &str) -> ApiResult<UpgradeReleaseRecord>,
) -> ApiResult<UpgradePlanDetail> {
    let _guard = RELEASE_ARTIFACT_LOCK.lock().await;
    let report = preflight::check(pool, &payload, prepare).await?;
    report.require_ready()?;
    let target_version = normalize_version(&payload.target_version)?;
    let component = payload.component.clone();
    let include_controller = component == "cluster";
    let plan_id = new_uuid_v7();
    let include_offline = payload.include_offline.unwrap_or(true);
    let scope = json!({
        "nodeIds": payload.node_ids.clone().unwrap_or_default(),
        "includeOffline": include_offline,
        "platforms":report.platforms(),
    });
    let strategy = json!({
        "maxConcurrency": payload.max_concurrency.unwrap_or(3).clamp(1, 100),
        "failureThresholdPercent": payload.failure_threshold_percent.unwrap_or(20).clamp(1, 100),
    });
    let now = Utc::now().to_rfc3339();
    let plan = UpgradePlanRecord {
        plan_id: plan_id.clone(),
        target_version: target_version.clone(),
        component: component.clone(),
        scope: scope.to_string(),
        strategy: strategy.to_string(),
        status: "draft".to_string(),
        requested_by_user_id: audit.user_id,
        requested_by: audit.username.clone(),
        client_ip: Some(audit.client_ip.clone()),
        trace_id: Some(audit.trace_id.clone()),
        started_at: None,
        finished_at: None,
        created_at: now.clone(),
        updated_at: now.clone(),
    };
    let mut tx = pool.begin().await?;
    insert_plan(&mut *tx, &plan).await?;

    if include_controller {
        insert_target(
            &mut *tx,
            &UpgradeTargetRecord {
                target_id: new_uuid_v7(),
                plan_id: plan_id.clone(),
                target_type: "controller".to_string(),
                node_id: None,
                current_version: Some(env!("CARGO_PKG_VERSION").to_string()),
                target_version: target_version.clone(),
                status: "pending".to_string(),
                sub_status: None,
                retry_count: 0,
                error_detail: None,
                started_at: None,
                finished_at: None,
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await?;
    }

    for node in report.nodes {
        insert_target(
            &mut *tx,
            &UpgradeTargetRecord {
                target_id: new_uuid_v7(),
                plan_id: plan_id.clone(),
                target_type: "agent".into(),
                node_id: Some(node.node_id),
                current_version: node.version,
                target_version: target_version.clone(),
                status: if node.online { "pending" } else { "deferred" }.into(),
                sub_status: None,
                retry_count: 0,
                error_detail: None,
                started_at: None,
                finished_at: None,
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await?;
    }
    tx.commit().await?;
    record_event(
        pool,
        &plan_id,
        None,
        "plan_created",
        "Upgrade plan created",
        json!({}),
    )
    .await?;
    detail(pool, &plan_id).await
}

/// 显式区分系统升级和节点版本同步，禁止隐式扩大操作范围。
fn validate_plan_scope(
    component: &str,
    node_ids: Option<&[String]>,
    target_version: &Version,
    controller_version: &Version,
) -> ApiResult<bool> {
    match component {
        "cluster" if node_ids.is_none() => {
            if !target_version.cmp_precedence(controller_version).is_gt() {
                return Err(ApiError::BadRequest("system upgrade requires a newer version".to_string())
                    .with_message_key("api.upgrades.newerVersionRequired"));
            }
            Ok(true)
        }
        "agent" if node_ids.is_some_and(|ids| !ids.is_empty() && ids.iter().all(|id| id != "local")) => {
            if target_version != controller_version {
                return Err(ApiError::BadRequest("node sync target must equal the running controller version".to_string()));
            }
            Ok(false)
        }
        _ => Err(ApiError::BadRequest("use cluster without nodeIds for system upgrades, or agent with external nodeIds for version sync".to_string())),
    }
}

/// 平台只信任注册流程写入的值，离线节点沿用最后一次有效注册结果。
async fn node_target_triple(pool: &DbPool, node_id: &str) -> ApiResult<String> {
    if node_id == "local" {
        return Ok(current_target_triple().into());
    }
    let value: Option<String> =
        sqlx::query_scalar("SELECT upgrade_platform FROM nodes WHERE node_id=?")
            .bind(node_id)
            .fetch_optional(pool)
            .await?
            .flatten();
    normalize_target_triple(value.as_deref().unwrap_or_default())
        .map_err(|_| ApiError::BadRequest(format!("节点 {node_id} 未上报有效平台")))
}

/// 启动前复核预检快照，任何平台变化都要求重新建立计划。
pub async fn start_plan(
    pool: &DbPool,
    plan_id: &str,
    audit: &UpgradeAuditContext,
) -> ApiResult<UpgradePlanDetail> {
    start_with(pool, plan_id, audit, prepare_platform).await
}

/// 重新解析草稿范围并验证互斥条件。
async fn start_with(
    pool: &DbPool,
    plan_id: &str,
    audit: &UpgradeAuditContext,
    prepare: impl AsyncFn(&DbPool, &str, &str) -> ApiResult<UpgradeReleaseRecord>,
) -> ApiResult<UpgradePlanDetail> {
    let _artifact_guard = RELEASE_ARTIFACT_LOCK.lock().await;
    let plan = get_plan(pool, plan_id).await?.ok_or(ApiError::NotFound)?;
    if plan.status != "draft" && plan.status != "paused" {
        return Err(ApiError::BadRequest(
            "only draft or paused upgrade plan can be started".to_string(),
        ));
    }
    let scope: serde_json::Value = serde_json::from_str(&plan.scope)
        .map_err(|err| ApiError::Internal(format!("invalid upgrade scope: {err}")))?;
    let node_ids: Vec<String> =
        serde_json::from_value(scope.get("nodeIds").cloned().unwrap_or(json!([])))
            .map_err(|err| ApiError::Internal(format!("invalid upgrade nodeIds: {err}")))?;
    let payload = UpgradePlanCreatePayload {
        target_version: plan.target_version.clone(),
        component: plan.component.clone(),
        node_ids: (plan.component == "agent").then_some(node_ids),
        include_offline: scope["includeOffline"].as_bool(),
        max_concurrency: None,
        failure_threshold_percent: None,
    };
    let report = preflight::check(pool, &payload, prepare).await?;
    report.require_ready()?;
    let targets = list_targets_by_plan(pool, plan_id).await?;
    let ids: HashSet<_> = targets
        .iter()
        .filter_map(|t| t.node_id.as_deref())
        .collect();
    if scope["platforms"] != json!(report.platforms())
        || ids != report.platforms().keys().copied().collect()
    {
        return Err(ApiError::BadRequest(
            "升级目标或平台已变化，请重新创建计划".into(),
        ));
    }
    let now = Utc::now().to_rfc3339();
    update_plan_audit_context(pool, plan_id, audit).await?;
    let started = sqlx::query("UPDATE upgrade_plans SET status='running',started_at=?,finished_at=NULL WHERE plan_id=? AND status IN ('draft','paused') AND NOT EXISTS (SELECT 1 FROM upgrade_plans WHERE status='running') AND NOT EXISTS (SELECT 1 FROM upgrade_targets WHERE status='running' AND plan_id != ?)")
        .bind(&now).bind(plan_id).bind(plan_id).execute(pool).await?;
    if started.rows_affected() != 1 {
        return Err(ApiError::BadRequest(
            "another upgrade plan is running or this plan has already started".to_string(),
        ));
    }
    record_event(
        pool,
        plan_id,
        None,
        "plan_started",
        "Upgrade plan started",
        json!({ "executor": "upgrade-scheduler" }),
    )
    .await?;
    detail(pool, plan_id).await
}

/// 取消升级计划中尚未执行的目标。
pub async fn cancel_plan(
    pool: &DbPool,
    plan_id: &str,
    audit: &UpgradeAuditContext,
) -> ApiResult<UpgradePlanDetail> {
    let plan = get_plan(pool, plan_id).await?.ok_or(ApiError::NotFound)?;
    if matches!(plan.status.as_str(), "succeeded" | "failed" | "canceled") {
        return Err(ApiError::BadRequest(
            "finished upgrade plan cannot be canceled".to_string(),
        ));
    }
    let affected =
        update_targets_status(pool, plan_id, &["pending", "deferred"], "canceled").await?;
    update_plan_audit_context(pool, plan_id, audit).await?;
    let now = Utc::now().to_rfc3339();
    update_plan_status(pool, plan_id, "canceled", None, Some(&now)).await?;
    // 遵循用户规则：不再于取消计划时自动删除版本包文件，交由用户在升级页面手动按需管理和清理
    record_event(
        pool,
        plan_id,
        None,
        "plan_canceled",
        "Upgrade plan canceled",
        json!({ "canceledTargets": affected }),
    )
    .await?;
    detail(pool, plan_id).await
}

async fn update_plan_audit_context(
    pool: &DbPool,
    plan_id: &str,
    audit: &UpgradeAuditContext,
) -> ApiResult<()> {
    sqlx::query(
        "UPDATE upgrade_plans SET requested_by_user_id=?,requested_by=?,client_ip=?,trace_id=? WHERE plan_id=?",
    )
    .bind(audit.user_id)
    .bind(&audit.username)
    .bind(&audit.client_ip)
    .bind(&audit.trace_id)
    .bind(plan_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// 启动在线升级后台调度器。
pub fn spawn_upgrade_scheduler(state: Arc<crate::state::AppState>) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(10));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut run_scheduler_tick_state = veydeck_api::logging::FailureState::default();
        loop {
            interval.tick().await;
            veydeck_api::observe_job!(
                run_scheduler_tick_state,
                run_scheduler_tick(&state.metadata_db).await,
                "Upgrade scheduling failed",
                "Upgrade scheduling restored"
            );
        }
    });
}

async fn run_scheduler_tick(pool: &DbPool) -> ApiResult<()> {
    let targets = list_schedulable_targets(pool).await?;
    for target in targets {
        if !target_dependencies_ready(pool, &target).await? {
            continue;
        }
        if target.target_type == "controller" {
            if let Err(err) = reconcile_controller_target(pool, &target).await {
                tracing::warn!(
                    target_id = %target.target_id,
                    error = %err,
                    "Failed to reconcile local upgrade"
                );
                let _ = mark_target_failed(pool, &target.target_id, &format!("{err:?}")).await;
                let _ = record_event(
                    pool,
                    &target.plan_id,
                    Some(&target.target_id),
                    "target_failed",
                    "Controller upgrade target failed",
                    json!({ "error": format!("{err:?}") }),
                )
                .await;
                let _ = refresh_plan_terminal_status(pool, &target.plan_id).await;
            }
            continue;
        }

        let result = if target.node_id.as_deref() == Some("local") {
            reconcile_local_agent_target(pool, &target).await
        } else {
            reconcile_agent_target(pool, &target).await
        };
        if let Err(err) = result {
            tracing::warn!(
                target_id = %target.target_id,
                error = %err,
                "Failed to reconcile node upgrade"
            );
            let _ = mark_target_failed(pool, &target.target_id, &format!("{err:?}")).await;
            let _ = record_event(
                pool,
                &target.plan_id,
                Some(&target.target_id),
                "target_failed",
                "Agent upgrade target failed",
                json!({ "error": format!("{err:?}") }),
            )
            .await;
            let _ = refresh_plan_terminal_status(pool, &target.plan_id).await;
        }
    }
    Ok(())
}

/// 按计划执行主控、本地节点 Agent、其他节点，失败后立即停止后续目标。
async fn target_dependencies_ready(pool: &DbPool, target: &UpgradeTargetRecord) -> ApiResult<bool> {
    let Some(plan) = get_plan(pool, &target.plan_id).await? else {
        return Ok(false);
    };
    let targets = list_targets_by_plan(pool, &target.plan_id).await?;
    let Some(current) = targets
        .iter()
        .find(|item| item.target_id == target.target_id)
    else {
        return Ok(false);
    };
    if current.status == "running" {
        return Ok(matches!(
            plan.status.as_str(),
            "running" | "paused" | "failed" | "canceled"
        ));
    }
    if plan.status != "running" || !matches!(current.status.as_str(), "pending" | "deferred") {
        return Ok(false);
    }
    Ok(targets.iter().all(|other| {
        let dependency = if target.target_type == "controller" {
            false
        } else if target.node_id.as_deref() == Some("local") {
            other.target_type == "controller"
        } else {
            other.target_type == "controller" || other.node_id.as_deref() == Some("local")
        };
        !dependency || other.status == "succeeded"
    }))
}

async fn reconcile_controller_target(pool: &DbPool, target: &UpgradeTargetRecord) -> ApiResult<()> {
    if target.status == "running" {
        reconcile_running_controller_target(pool, target).await?;
        return Ok(());
    }
    let target_triple = current_target_triple();
    let artifact =
        ensure_artifact_cached(pool, &target.target_version, "controller", target_triple).await?;
    let running_hash = read_running_binary_sha256().await?;
    if binary_matches_target(
        target,
        env!("CARGO_PKG_VERSION"),
        &running_hash,
        &artifact.binary_sha256,
    ) {
        let now = Utc::now().to_rfc3339();
        update_target_status(
            pool,
            &target.target_id,
            "succeeded",
            None,
            None,
            None,
            Some(&now),
        )
        .await?;
        record_event(
            pool,
            &target.plan_id,
            Some(&target.target_id),
            "target_succeeded",
            "Controller upgrade target succeeded (version and executable SHA-256 match)",
            json!({
                "currentVersion": env!("CARGO_PKG_VERSION"),
                "targetVersion": target.target_version,
                "binarySha256": artifact.binary_sha256,
                "skipped": true
            }),
        )
        .await?;
        refresh_plan_terminal_status(pool, &target.plan_id).await?;
        return Ok(());
    }
    let now = Utc::now().to_rfc3339();
    update_target_status(
        pool,
        &target.target_id,
        "running",
        Some("downloading"),
        None,
        Some(&now),
        None,
    )
    .await?;
    record_event(
        pool,
        &target.plan_id,
        Some(&target.target_id),
        "target_started",
        "Controller upgrade target started",
        json!({}),
    )
    .await?;

    update_target_status(
        pool,
        &target.target_id,
        "running",
        Some("applying"),
        None,
        None,
        None,
    )
    .await?;
    let current = std::env::current_exe().map_err(ApiError::Io)?;
    apply_controller_artifact(&artifact).await?;

    let restart_started_at = Utc::now().to_rfc3339();
    update_target_status(
        pool,
        &target.target_id,
        "running",
        Some("restarting"),
        None,
        Some(&restart_started_at),
        None,
    )
    .await?;
    record_event(
        pool,
        &target.plan_id,
        Some(&target.target_id),
        "target_apply_submitted",
        "Controller binary replaced and restart submitted",
        json!({
            "artifact": artifact.file_name,
            "controllerProcessToken": CONTROLLER_PROCESS_TOKEN.as_str(),
            "binarySha256": artifact.binary_sha256,
            "restartUnit": format!("veydeck-upgrade-restart-{}", target.target_id),
        }),
    )
    .await?;
    if should_restart_controller(&current) && crate::config::get().upgrade.controller_auto_restart {
        schedule_controller_restart(&target.target_id).await?;
    }
    Ok(())
}

async fn reconcile_running_controller_target(
    pool: &DbPool,
    target: &UpgradeTargetRecord,
) -> ApiResult<()> {
    if target.sub_status.as_deref() != Some("restarting") {
        return Ok(());
    }
    let expected_hash = target_binary_sha256(pool, target).await?;
    reconcile_running_controller_with_hash(pool, target, &expected_hash).await
}

/// 使用已验签目标内容确认进程切换，不从审计字段重建升级目标。
async fn reconcile_running_controller_with_hash(
    pool: &DbPool,
    target: &UpgradeTargetRecord,
    expected_hash: &str,
) -> ApiResult<()> {
    let event = list_events_by_plan(pool, &target.plan_id)
        .await?
        .into_iter()
        .rev()
        .find(|event| {
            event.target_id.as_deref() == Some(&target.target_id)
                && event.event_type == "target_apply_submitted"
        })
        .ok_or_else(|| ApiError::Internal("controller restart event is missing".to_string()))?;
    let metadata: serde_json::Value = serde_json::from_str(&event.metadata)
        .map_err(|err| ApiError::Internal(format!("invalid controller restart metadata: {err}")))?;
    let restarted = controller_restart_observed(&metadata)?;
    let running_hash = read_running_binary_sha256().await?;
    if !controller_target_restarted_on_target_version(
        target,
        restarted,
        expected_hash,
        &running_hash,
    ) {
        if crate::config::get().upgrade.controller_auto_restart && upgrade_restart_timed_out(target)
        {
            return Err(ApiError::Internal(
                "controller did not restart on the target version within 300 seconds".to_string(),
            ));
        }
        return Ok(());
    }

    let now = Utc::now().to_rfc3339();
    update_target_status(
        pool,
        &target.target_id,
        "succeeded",
        None,
        None,
        None,
        Some(&now),
    )
    .await?;
    record_event(
        pool,
        &target.plan_id,
        Some(&target.target_id),
        "target_succeeded",
        "Controller upgrade target succeeded after restart",
        json!({
            "currentVersion": env!("CARGO_PKG_VERSION"),
            "targetVersion": target.target_version,
            "recovered": true
        }),
    )
    .await?;
    refresh_plan_terminal_status(pool, &target.plan_id).await?;
    Ok(())
}

/// 对已验签组件包内的可执行文件取摘要，压缩时间戳等包元数据不参与比较。
fn artifact_binary_sha256(bytes: &[u8], component: &str) -> ApiResult<String> {
    let binary_name = match component {
        "controller" => "veydeck",
        "agent" => "veydeck-agent",
        _ => {
            return Err(ApiError::BadRequest(
                "unknown upgrade component".to_string(),
            ));
        }
    };
    let binary = extract_named_file_from_tar_gz(bytes, binary_name)
        .map_err(|err| ApiError::BadRequest(err.to_string()))?;
    Ok(compute_sha256_hex(&binary))
}

/// 运行版本与可执行文件内容同时一致才允许跳过或完成升级。
fn binary_matches_target(
    target: &UpgradeTargetRecord,
    current_version: &str,
    current_hash: &str,
    expected_hash: &str,
) -> bool {
    current_version == target.target_version && current_hash == expected_hash
}

/// 在阻塞线程读取进程映像摘要，原子替换后仍能辨别尚未重启的旧进程。
async fn read_running_binary_sha256() -> ApiResult<String> {
    tokio::task::spawn_blocking(running_executable_sha256)
        .await
        .map_err(|err| ApiError::Internal(format!("failed to hash running controller: {err}")))?
        .map_err(ApiError::Io)
}

/// 目标内容以已验签升级包为准，审计事件只记录执行过程。
async fn target_binary_sha256(pool: &DbPool, target: &UpgradeTargetRecord) -> ApiResult<String> {
    let component = if target.target_type == "controller" {
        "controller"
    } else {
        "agent"
    };
    let triple =
        if target.target_type == "controller" || target.node_id.as_deref() == Some("local") {
            current_target_triple().to_string()
        } else {
            node_target_triple(
                pool,
                target.node_id.as_deref().ok_or_else(|| {
                    ApiError::Internal("agent target node is missing".to_string())
                })?,
            )
            .await?
        };
    Ok(
        ensure_artifact_cached(pool, &target.target_version, component, &triple)
            .await?
            .binary_sha256,
    )
}

/// 进程标识必须存在，避免仅凭事件时间误判重启完成。
fn controller_restart_observed(metadata: &serde_json::Value) -> ApiResult<bool> {
    let token = metadata
        .get("controllerProcessToken")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError::Internal("controller restart process token is invalid".into()))?;
    Ok(token != CONTROLLER_PROCESS_TOKEN.as_str())
}

/// 只有其他主控进程实例运行目标版本时，才确认本次重启完成。
fn controller_target_restarted_on_target_version(
    target: &UpgradeTargetRecord,
    restarted: bool,
    expected_hash: &str,
    running_hash: &str,
) -> bool {
    target.target_type == "controller"
        && target.status == "running"
        && target.sub_status.as_deref() == Some("restarting")
        && binary_matches_target(
            target,
            env!("CARGO_PKG_VERSION"),
            running_hash,
            expected_hash,
        )
        && restarted
}

async fn apply_controller_artifact(artifact: &CachedUpgradeArtifact) -> ApiResult<()> {
    let current = std::env::current_exe()
        .map_err(|err| ApiError::Internal(format!("failed to resolve current binary: {err}")))?;
    replace_local_binary(&artifact.path, &current, "veydeck", &artifact.binary_sha256).await
}

/// 将已校验制品中的二进制暂存到目标目录，并保留备份后原子替换。
async fn replace_local_binary(
    artifact_path: &Path,
    current: &Path,
    name: &str,
    expected_hash: &str,
) -> ApiResult<()> {
    let archive_bytes = tokio::fs::read(artifact_path).await.map_err(ApiError::Io)?;
    let binary = extract_named_file_from_tar_gz(&archive_bytes, name)
        .map_err(|err| ApiError::BadRequest(err.to_string()))?;
    verify_sha256(&binary, expected_hash)
        .map_err(|err| ApiError::BadRequest(format!("staged executable {err}")))?;
    let staged = current.with_file_name(format!(".{name}.{}", new_uuid_v7()));
    let mut staged_file = tokio::fs::File::create_new(&staged)
        .await
        .map_err(ApiError::Io)?;
    let result = async {
        staged_file.write_all(&binary).await.map_err(ApiError::Io)?;
        staged_file.sync_all().await.map_err(ApiError::Io)?;
        drop(staged_file);

        let mut permissions = tokio::fs::metadata(&staged)
            .await
            .map_err(ApiError::Io)?
            .permissions();
        permissions.set_mode(0o755);
        tokio::fs::set_permissions(&staged, permissions)
            .await
            .map_err(ApiError::Io)?;
        veydeck_api::preflight::check_staged_binary(&staged)
            .await
            .map_err(ApiError::Io)?;
        let backup_dir = PathBuf::from(&crate::config::get().upgrade.download_cache_dir)
            .join("controller-backup");
        tokio::fs::create_dir_all(&backup_dir)
            .await
            .map_err(ApiError::Io)?;
        let backup = backup_dir.join(format!("{name}.prev"));
        if backup.is_file() {
            tokio::fs::remove_file(&backup)
                .await
                .map_err(ApiError::Io)?;
        }
        tokio::fs::copy(&current, &backup)
            .await
            .map_err(ApiError::Io)?;

        tokio::fs::rename(&staged, &current)
            .await
            .map_err(ApiError::Io)?;

        Ok(())
    }
    .await;
    if result.is_err() {
        let _ = tokio::fs::remove_file(&staged).await;
    }
    result
}

fn should_restart_controller(current: &Path) -> bool {
    std::env::var_os("VEYDECK_HOME").is_some() || current.starts_with("/opt/veydeck")
}

/// 将主控重启交给独立的 systemd 定时任务，先返回提交结果再停止当前服务。
async fn schedule_controller_restart(target_id: &str) -> ApiResult<()> {
    let output = tokio::process::Command::new("systemd-run")
        .args([
            "--quiet",
            "--collect",
            &format!("--unit=veydeck-upgrade-restart-{target_id}"),
            "--on-active=2s",
            "--timer-property=AccuracySec=100ms",
            "--property=Type=exec",
            "--",
            "systemctl",
            "restart",
            "veydeck",
        ])
        .output()
        .await
        .map_err(ApiError::Io)?;
    if !output.status.success() {
        return Err(ApiError::Internal(format!(
            "failed to schedule veydeck restart: {}; {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim(),
        )));
    }
    Ok(())
}

/// 本地 Agent 属于独立服务，主控可等待其重启命令完成并检查退出状态。
async fn restart_upgrade_service(service: &str) -> ApiResult<()> {
    let output = tokio::process::Command::new("systemctl")
        .args(["restart", service])
        .output()
        .await
        .map_err(ApiError::Io)?;
    if !output.status.success() {
        return Err(ApiError::Internal(format!(
            "failed to restart {service}: {}; {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim(),
        )));
    }
    Ok(())
}

/// 使用持久化的开始时间限制重启等待，允许调度器跨主控重启恢复。
fn upgrade_restart_timed_out(target: &UpgradeTargetRecord) -> bool {
    target
        .started_at
        .as_ref()
        .and_then(|started| chrono::DateTime::parse_from_rfc3339(started).ok())
        .is_some_and(|started| Utc::now().signed_duration_since(started).num_seconds() > 300)
}

/// 同版本覆盖必须确认新会话，避免把仍在运行的旧进程误判为升级完成。
fn agent_target_running_version_ready(
    target: &UpgradeTargetRecord,
    state: Option<&AgentUpgradeStatus>,
    registered_at: Option<&str>,
    expected_hash: &str,
) -> bool {
    if state.is_none_or(|state| {
        !binary_matches_target(
            target,
            &state.state.current_version,
            &state.current_binary_sha256,
            expected_hash,
        )
    }) {
        return false;
    }
    if target.status != "running" {
        return true;
    }
    match (registered_at, target.started_at.as_deref()) {
        (Some(registered), Some(started)) => {
            match (
                chrono::DateTime::parse_from_rfc3339(registered),
                chrono::DateTime::parse_from_rfc3339(started),
            ) {
                (Ok(registered), Ok(started)) => registered > started,
                _ => false,
            }
        }
        _ => false,
    }
}

/// 查询本地 Agent 服务的实际主进程，拒绝将磁盘安装文件当作运行映像。
async fn local_agent_main_pid() -> ApiResult<u32> {
    let output = tokio::process::Command::new("systemctl")
        .args([
            "show",
            "veydeck-agent.service",
            "--property=MainPID",
            "--value",
        ])
        .output()
        .await
        .map_err(ApiError::Io)?;
    if !output.status.success() {
        return Err(ApiError::Internal(format!(
            "failed to read local Agent PID: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse::<u32>()
        .ok()
        .filter(|pid| *pid > 0)
        .ok_or_else(|| {
            ApiError::Internal("local Agent service has no running main process".to_string())
        })
}

/// 主控直接读取本机 Agent 进程文件，避免升级前依赖 Agent 的新增状态字段。
async fn read_process_binary_sha256(pid: u32) -> ApiResult<String> {
    tokio::task::spawn_blocking(move || {
        compute_file_sha256(&PathBuf::from(format!("/proc/{pid}/exe")))
    })
    .await
    .map_err(|err| ApiError::Internal(format!("failed to hash Agent process: {err}")))?
    .map_err(ApiError::Io)
}

/// 同一次观测内保持 PID 稳定，版本读取沿用基本状态协议。
async fn local_agent_status(client: &NodeRuntimeClient) -> ApiResult<AgentUpgradeStatus> {
    let pid = local_agent_main_pid().await?;
    let response = client
        .get_json::<RuntimeApiResponse<AgentUpgradeState>>("/api/v1/agent/upgrade/status")
        .await
        .map_err(|err| ApiError::Internal(format!("local Agent status request failed: {err}")))?;
    let state = unwrap_runtime_api_response(response)?;
    let hash = read_process_binary_sha256(pid).await?;
    if local_agent_main_pid().await? != pid {
        return Err(ApiError::Internal(
            "local Agent process changed while reading its fingerprint".to_string(),
        ));
    }
    Ok(AgentUpgradeStatus {
        state,
        current_binary_sha256: hash,
    })
}

/// 本地节点由主控直接替换 Agent，并通过本地会话确认重启后的运行版本。
async fn reconcile_local_agent_target(
    pool: &DbPool,
    target: &UpgradeTargetRecord,
) -> ApiResult<()> {
    let session = get_active_session_by_node_id(pool, "local").await?;
    let state = async {
        let client = NodeRuntimeClient::from_node_route(pool, Some("local")).await?;
        local_agent_status(&client).await
    }
    .await;
    let state = match state {
        Ok(state) => Some(state),
        Err(_) if target.status == "running" && !upgrade_restart_timed_out(target) => None,
        Err(err) => return Err(err),
    };
    let artifact = if target.status == "running" {
        None
    } else {
        Some(
            ensure_artifact_cached(
                pool,
                &target.target_version,
                "agent",
                current_target_triple(),
            )
            .await?,
        )
    };
    let expected_hash = match &artifact {
        Some(artifact) => artifact.binary_sha256.clone(),
        None => target_binary_sha256(pool, target).await?,
    };
    if agent_target_running_version_ready(
        target,
        state.as_ref(),
        session
            .as_ref()
            .map(|session| session.registered_at.as_str()),
        &expected_hash,
    ) {
        let now = Utc::now().to_rfc3339();
        update_target_status(
            pool,
            &target.target_id,
            "succeeded",
            None,
            None,
            None,
            Some(&now),
        )
        .await?;
        record_event(
            pool,
            &target.plan_id,
            Some(&target.target_id),
            "target_succeeded",
            "Local node Agent is running the target version",
            json!({"nodeId": "local", "currentVersion": target.target_version, "binarySha256": expected_hash, "skipped": target.status != "running"}),
        )
        .await?;
        refresh_plan_terminal_status(pool, &target.plan_id).await?;
        return Ok(());
    }
    if target.status == "running" {
        if upgrade_restart_timed_out(target) {
            return Err(ApiError::Internal(
                "local node Agent did not restart on the target version within 300 seconds"
                    .to_string(),
            ));
        }
        return Ok(());
    }
    let artifact = artifact
        .ok_or_else(|| ApiError::Internal("local Agent upgrade artifact is missing".to_string()))?;
    let current = tokio::fs::canonicalize(&crate::config::get().agent_binary)
        .await
        .map_err(ApiError::Io)?;
    replace_local_binary(
        &artifact.path,
        &current,
        "veydeck-agent",
        &artifact.binary_sha256,
    )
    .await?;
    let now = Utc::now().to_rfc3339();
    update_target_status(
        pool,
        &target.target_id,
        "running",
        Some("restarting"),
        None,
        Some(&now),
        None,
    )
    .await?;
    record_event(
        pool,
        &target.plan_id,
        Some(&target.target_id),
        "target_apply_submitted",
        "Local node Agent binary replaced and restart submitted",
        json!({"nodeId": "local", "binarySha256": artifact.binary_sha256}),
    )
    .await?;
    restart_upgrade_service("veydeck-agent").await
}

async fn reconcile_agent_target(pool: &DbPool, target: &UpgradeTargetRecord) -> ApiResult<()> {
    let node_id = target
        .node_id
        .as_deref()
        .ok_or_else(|| ApiError::BadRequest("agent upgrade target has no nodeId".to_string()))?;
    let Some(_) = get_active_session_by_node_id(pool, node_id).await? else {
        if target.status == "running" {
            if upgrade_restart_timed_out(target) {
                return Err(ApiError::Internal(
                    "agent did not reconnect within 300 seconds".to_string(),
                ));
            }
            return Ok(());
        }
        if target.status != "deferred" {
            update_target_status(pool, &target.target_id, "deferred", None, None, None, None)
                .await?;
            record_event(
                pool,
                &target.plan_id,
                Some(&target.target_id),
                "target_deferred",
                "Agent node is offline; upgrade deferred",
                json!({ "nodeId": node_id }),
            )
            .await?;
        }
        return Ok(());
    };

    let client = match NodeRuntimeClient::from_node_route(pool, Some(node_id)).await {
        Ok(client) => client,
        Err(_)
            if target.status == "running"
                && target.sub_status.as_deref() == Some("restart_scheduled")
                && !upgrade_restart_timed_out(target) =>
        {
            return Ok(());
        }
        Err(err) => return Err(err),
    };
    if target.status == "running" {
        reconcile_running_agent_target(pool, target, &client).await?;
        return Ok(());
    }
    let target_triple = node_target_triple(pool, node_id).await?;
    let plan = get_plan(pool, &target.plan_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let scope: serde_json::Value =
        serde_json::from_str(&plan.scope).map_err(|e| ApiError::Internal(e.to_string()))?;
    if scope["platforms"][node_id].as_str() != Some(&target_triple) {
        return Err(ApiError::BadRequest(format!(
            "节点 {node_id} 注册平台已改变"
        )));
    }
    let artifact =
        ensure_artifact_cached(pool, &target.target_version, "agent", &target_triple).await?;
    let now = Utc::now().to_rfc3339();
    update_target_status(
        pool,
        &target.target_id,
        "running",
        None,
        None,
        Some(&now),
        None,
    )
    .await?;
    record_event(
        pool,
        &target.plan_id,
        Some(&target.target_id),
        "target_started",
        "Agent upgrade target started",
        json!({ "nodeId": node_id }),
    )
    .await?;

    let token = issue_artifact_download_token(
        pool,
        &target.plan_id,
        &target.target_id,
        Some(node_id),
        &target.target_version,
        "agent",
        &target_triple,
    )
    .await?;
    let asset_url = build_agent_artifact_url(
        pool,
        node_id,
        &client,
        &target.target_version,
        &target_triple,
        &token,
    )
    .await?;

    tracing::debug!(
        plan_id = %target.plan_id,
        target_id = %target.target_id,
        node_id,
        "Preparing node upgrade"
    );

    let prepare: RuntimeApiResponse<AgentUpgradeState> = match client
        .post_json(
            "/api/v1/agent/upgrade/prepare",
            &AgentUpgradePrepareRequest {
                plan_id: target.plan_id.clone(),
                target_id: target.target_id.clone(),
                target_version: target.target_version.clone(),
                asset_url: asset_url.clone(),
                sha256: artifact.sha256,
                target_triple: target_triple.clone(),
            },
        )
        .await
    {
        Ok(response) => response,
        Err(err) => {
            let mut detail = format!("agent prepare request failed: {err}");
            if let Ok(RuntimeApiResponse {
                data: Some(state), ..
            }) = client
                .get_json::<RuntimeApiResponse<AgentUpgradeState>>("/api/v1/agent/upgrade/status")
                .await
                && let Some(agent_error) = state.error_detail
            {
                detail = format!(
                    "{detail}; agentStatus={}; agentError={agent_error}",
                    state.status
                );
            }
            tracing::error!(
                plan_id = %target.plan_id,
                target_id = %target.target_id,
                node_id,
                "Node upgrade preparation failed"
            );
            return Err(ApiError::Internal(detail));
        }
    };
    let prepared = unwrap_runtime_api_response(prepare)?;
    if prepared_target_is_unchanged(target, &prepared)? {
        let now = Utc::now().to_rfc3339();
        update_target_status(
            pool,
            &target.target_id,
            "succeeded",
            None,
            None,
            None,
            Some(&now),
        )
        .await?;
        record_event(
            pool,
            &target.plan_id,
            Some(&target.target_id),
            "target_succeeded",
            "Agent verified matching executable content; replacement skipped",
            json!({"nodeId": node_id, "binarySha256": artifact.binary_sha256, "skipped": true}),
        )
        .await?;
        refresh_plan_terminal_status(pool, &target.plan_id).await?;
        return Ok(());
    }
    record_event(
        pool,
        &target.plan_id,
        Some(&target.target_id),
        "target_prepared",
        "Agent upgrade binary prepared",
        json!({ "nodeId": node_id }),
    )
    .await?;

    let apply: RuntimeApiResponse<AgentUpgradeState> = client
        .post_json(
            "/api/v1/agent/upgrade/apply",
            &AgentUpgradeApplyRequest {
                target_id: target.target_id.clone(),
            },
        )
        .await
        .map_err(|err| ApiError::Internal(format!("agent apply request failed: {err}")))?;
    let state = unwrap_runtime_api_response(apply)?;
    let now = Utc::now().to_rfc3339();
    update_target_status(
        pool,
        &target.target_id,
        "running",
        Some(&state.status),
        None,
        Some(&now),
        None,
    )
    .await?;
    record_event(
        pool,
        &target.plan_id,
        Some(&target.target_id),
        "target_apply_submitted",
        "Agent upgrade apply submitted",
        json!({ "nodeId": node_id, "agentStatus": state.status, "binarySha256": artifact.binary_sha256 }),
    )
    .await?;
    Ok(())
}

/// 准备阶段由执行端确认是否需要替换；此时尚不要求升级后进程的指纹响应。
fn prepared_target_is_unchanged(
    target: &UpgradeTargetRecord,
    prepared: &AgentUpgradeState,
) -> ApiResult<bool> {
    if prepared.target_id.as_deref() != Some(&target.target_id)
        || prepared.target_version.as_deref() != Some(&target.target_version)
    {
        return Err(ApiError::BadRequest(
            "agent prepare state does not match target scope".to_string(),
        ));
    }
    match prepared.status.as_str() {
        "unchanged" if prepared.current_version == target.target_version => Ok(true),
        "prepared" => Ok(false),
        _ => Err(ApiError::BadRequest(format!(
            "agent did not prepare upgrade: {}",
            prepared.status
        ))),
    }
}

async fn reconcile_running_agent_target(
    pool: &DbPool,
    target: &UpgradeTargetRecord,
    client: &NodeRuntimeClient,
) -> ApiResult<()> {
    let status = client
        .get_json::<RuntimeApiResponse<AgentUpgradeStatus>>("/api/v1/agent/upgrade/status")
        .await;
    let fingerprint = match status {
        Ok(response) => unwrap_runtime_api_response(response)?,
        Err(_)
            if target.sub_status.as_deref() == Some("restart_scheduled")
                && !upgrade_restart_timed_out(target) =>
        {
            return Ok(());
        }
        Err(err) => {
            return Err(ApiError::Internal(format!(
                "agent status request failed: {err}"
            )));
        }
    };
    let state = &fingerprint.state;
    if state.target_id.as_deref() != Some(&target.target_id)
        || state.target_version.as_deref() != Some(&target.target_version)
    {
        return Err(ApiError::BadRequest(
            "agent upgrade state does not match target scope".to_string(),
        ));
    }
    let expected_hash = target_binary_sha256(pool, target).await?;
    let session =
        get_active_session_by_node_id(pool, target.node_id.as_deref().unwrap_or_default()).await?;
    let succeeded = agent_target_running_version_ready(
        target,
        Some(&fingerprint),
        session
            .as_ref()
            .map(|session| session.registered_at.as_str()),
        &expected_hash,
    );
    if upgrade_restart_timed_out(target) && !succeeded {
        return Err(ApiError::Internal(
            "agent is not running the target version after 300 seconds".to_string(),
        ));
    }
    if succeeded {
        let now = Utc::now().to_rfc3339();
        update_target_status(
            pool,
            &target.target_id,
            "succeeded",
            None,
            None,
            None,
            Some(&now),
        )
        .await?;
        record_event(
            pool,
            &target.plan_id,
            Some(&target.target_id),
            "target_succeeded",
            "Agent upgrade target succeeded",
            json!({
                "currentVersion": state.current_version,
                "targetVersion": target.target_version
            }),
        )
        .await?;
        refresh_plan_terminal_status(pool, &target.plan_id).await?;
    } else if matches!(state.status.as_str(), "failed" | "rollbacked_no_restart") {
        let detail = state
            .error_detail
            .clone()
            .unwrap_or_else(|| "agent reported upgrade failure".to_string());
        mark_target_failed(pool, &target.target_id, &detail).await?;
        record_event(
            pool,
            &target.plan_id,
            Some(&target.target_id),
            "target_failed",
            "Agent upgrade target failed",
            json!({ "error": detail }),
        )
        .await?;
        refresh_plan_terminal_status(pool, &target.plan_id).await?;
    } else if Some(&state.status) != target.sub_status.as_ref() {
        update_target_status(
            pool,
            &target.target_id,
            "running",
            Some(&state.status),
            None,
            None,
            None,
        )
        .await?;
        record_event(
            pool,
            &target.plan_id,
            Some(&target.target_id),
            "target_progress",
            &format!("Agent upgrade target status: {}", state.status),
            json!({ "status": state.status, "nodeId": target.node_id }),
        )
        .await?;
    }
    Ok(())
}

/// 原子结束计划并取消尚未执行的目标；已经开始的目标继续独立收敛。
async fn refresh_plan_terminal_status(pool: &DbPool, plan_id: &str) -> ApiResult<()> {
    let mut transaction = pool.begin_with("BEGIN IMMEDIATE").await?;
    let status: String = sqlx::query_scalar("SELECT status FROM upgrade_plans WHERE plan_id=?")
        .bind(plan_id)
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or(ApiError::NotFound)?;
    if matches!(status.as_str(), "succeeded" | "failed" | "canceled") {
        return Ok(());
    }
    let total = count_targets_by_plan(&mut *transaction, plan_id).await?;
    if total == 0 {
        return Ok(());
    }
    let succeeded = count_targets_by_plan_status(&mut *transaction, plan_id, "succeeded").await?;
    let failed = count_targets_by_plan_status(&mut *transaction, plan_id, "failed").await?;
    let mut canceled = count_targets_by_plan_status(&mut *transaction, plan_id, "canceled").await?;
    let terminal_status = if succeeded == total {
        "succeeded"
    } else if failed > 0 || failed + canceled == total {
        "failed"
    } else {
        return Ok(());
    };
    let now = Utc::now().to_rfc3339();
    sqlx::query("UPDATE upgrade_plans SET status=?,finished_at=? WHERE plan_id=?")
        .bind(terminal_status)
        .bind(&now)
        .bind(plan_id)
        .execute(&mut *transaction)
        .await?;
    if terminal_status == "failed" {
        let result = sqlx::query("UPDATE upgrade_targets SET status='canceled',sub_status=NULL,finished_at=? WHERE plan_id=? AND status IN ('pending','deferred')")
            .bind(&now).bind(plan_id).execute(&mut *transaction).await?;
        canceled += result.rows_affected() as i64;
    }
    transaction.commit().await?;
    record_event(
        pool,
        plan_id,
        None,
        &format!("plan_{terminal_status}"),
        &format!("Upgrade plan {terminal_status}"),
        json!({"result": terminal_status, "targetCount": total, "succeededCount": succeeded,
            "failedCount": failed, "canceledCount": canceled}),
    )
    .await?;
    Ok(())
}

fn unwrap_runtime_api_response<T>(response: RuntimeApiResponse<T>) -> ApiResult<T> {
    if !response.success {
        return Err(ApiError::BadRequest(response.message));
    }
    response
        .data
        .ok_or_else(|| ApiError::Internal("agent upgrade response is empty".to_string()))
}

async fn build_agent_artifact_url(
    pool: &DbPool,
    node_id: &str,
    client: &NodeRuntimeClient,
    version: &str,
    target_triple: &str,
    token: &str,
) -> ApiResult<String> {
    let base_url = resolve_agent_artifact_base_url(pool, node_id, client).await?;
    Ok(build_controller_artifact_url(
        &base_url,
        version,
        "agent",
        target_triple,
        token,
    ))
}

async fn resolve_agent_artifact_base_url(
    pool: &DbPool,
    node_id: &str,
    client: &NodeRuntimeClient,
) -> ApiResult<String> {
    let configured = get_node_provisioning_by_node_id(pool, node_id)
        .await?
        .and_then(|record| record.veydeck_url)
        .map(|value| value.trim().trim_end_matches('/').to_string())
        .filter(|value| !value.is_empty());
    if let Some(url) = configured {
        return Ok(url);
    }

    if let Ok(RuntimeApiResponse {
        data: Some(summary),
        ..
    }) = client
        .get_json::<RuntimeApiResponse<AgentSystemSummary>>("/api/v1/agent/system/summary")
        .await
        && let Some(url) = summary
            .veydeck_url
            .map(|value| value.trim().trim_end_matches('/').to_string())
            .filter(|value| !value.is_empty())
    {
        let _ =
            crate::services::node_provisioning::update_node_veydeck_url(pool, node_id, &url).await;
        return Ok(url);
    }

    Ok(crate::services::node_deploy::resolve_veydeck_url())
}

fn build_controller_artifact_url(
    base_url: &str,
    version: &str,
    component: &str,
    target_triple: &str,
    token: &str,
) -> String {
    format!(
        "{}/api/v1/runtime/upgrades/artifacts/{}/{}/{}/download?token={}",
        base_url.trim_end_matches('/'),
        version,
        component,
        target_triple,
        token
    )
}

/// 查询升级计划详情。
pub async fn detail(pool: &DbPool, plan_id: &str) -> ApiResult<UpgradePlanDetail> {
    let plan = get_plan(pool, plan_id).await?.ok_or(ApiError::NotFound)?;
    let targets = list_targets_by_plan(pool, plan_id).await?;
    let events = list_events_by_plan(pool, plan_id).await?;
    let node_names = list_nodes(pool)
        .await?
        .into_iter()
        .map(|node| (node.node_id, node.name))
        .collect();
    Ok(UpgradePlanDetail {
        plan,
        targets,
        events,
        node_names,
    })
}

/// 获取最近创建的升级计划及其详情。
pub async fn get_latest_plan(pool: &DbPool) -> ApiResult<Option<UpgradePlanDetail>> {
    let plan = sqlx::query_as::<_, UpgradePlanRecord>(
        "SELECT * FROM upgrade_plans ORDER BY created_at DESC LIMIT 1",
    )
    .fetch_optional(pool)
    .await?;
    if let Some(p) = plan {
        let detail = detail(pool, &p.plan_id).await?;
        Ok(Some(detail))
    } else {
        Ok(None)
    }
}

/// 生成 agent 从主控下载制品的短期令牌。
pub async fn issue_artifact_download_token(
    pool: &DbPool,
    plan_id: &str,
    target_id: &str,
    node_id: Option<&str>,
    version: &str,
    component: &str,
    target_triple: &str,
) -> ApiResult<String> {
    if !matches!(component, "controller" | "agent") {
        return Err(ApiError::BadRequest(
            "component must be controller or agent".to_string(),
        ));
    }
    let raw = new_uuid_v7();
    let now = Utc::now();
    insert_artifact_token(
        pool,
        &UpgradeArtifactTokenRecord {
            token_id: new_uuid_v7(),
            token_hash: token_hash(&raw),
            plan_id: plan_id.to_string(),
            target_id: target_id.to_string(),
            node_id: node_id.map(str::to_string),
            version: normalize_version(version)?,
            component: component.to_string(),
            target_triple: target_triple.to_string(),
            expires_at: (now + chrono::Duration::minutes(30)).to_rfc3339(),
            used_at: None,
            created_at: now.to_rfc3339(),
        },
    )
    .await?;
    Ok(raw)
}

/// 校验下载令牌，确保 agent 只能下载主控授权的制品。
pub async fn validate_artifact_download_token(
    pool: &DbPool,
    raw_token: &str,
    version: &str,
    component: &str,
    target_triple: &str,
) -> ApiResult<()> {
    let token = get_artifact_token_by_hash(pool, &token_hash(raw_token))
        .await?
        .ok_or_else(|| ApiError::BadRequest("invalid artifact download token".to_string()))?;
    let expires_at = chrono::DateTime::parse_from_rfc3339(&token.expires_at)
        .map_err(|_| ApiError::BadRequest("invalid artifact token expiry".to_string()))?
        .with_timezone(&Utc);
    if expires_at <= Utc::now() {
        return Err(ApiError::BadRequest(
            "artifact download token is expired".to_string(),
        ));
    }
    if token.version != normalize_version(version)?
        || token.component != component
        || token.target_triple != target_triple
    {
        return Err(ApiError::BadRequest(
            "artifact download token scope mismatch".to_string(),
        ));
    }
    let active: bool = sqlx::query_scalar(
        "SELECT EXISTS(
        SELECT 1 FROM upgrade_targets t
        JOIN upgrade_plans p ON p.plan_id=t.plan_id
        JOIN nodes n ON n.node_id=t.node_id
        WHERE p.plan_id=? AND t.target_id=? AND t.node_id=?
          AND p.status='running' AND t.status='running'
          AND t.target_type=? AND t.target_version=? AND n.upgrade_platform=?)",
    )
    .bind(token.plan_id)
    .bind(token.target_id)
    .bind(token.node_id)
    .bind(component)
    .bind(version)
    .bind(target_triple)
    .fetch_one(pool)
    .await?;
    if !active {
        return Err(ApiError::BadRequest(
            "inactive upgrade download scope".into(),
        ));
    }
    Ok(())
}

/// 确保主控本地已缓存指定升级制品；缓存缺失时由主控从 GitHub 下载。
pub async fn ensure_artifact_cached(
    pool: &DbPool,
    version: &str,
    component: &str,
    target_triple: &str,
) -> ApiResult<CachedUpgradeArtifact> {
    let version = normalize_version(version)?;
    if !matches!(component, COMPONENT_CONTROLLER | COMPONENT_AGENT) {
        return Err(ApiError::BadRequest(
            "component must be controller or agent".to_string(),
        ));
    }
    let target_triple = normalize_target_triple(target_triple)
        .map_err(|err| ApiError::BadRequest(err.to_string()))?;
    let release = get_release_by_version(pool, &version)
        .await?
        .ok_or_else(|| ApiError::BadRequest(format!("release {version} is not synced")))?;
    match read_component(&release, component, &target_triple).await {
        Err(_) if release.source == "github" => {
            let _guard = RELEASE_ARTIFACT_LOCK.lock().await;
            let release = prepare_platform(pool, &version, &target_triple).await?;
            read_component(&release, component, &target_triple).await
        }
        result => result,
    }
}

/// 只接受与对应平台已验证组件摘要一致的缓存。
async fn verified_component_bytes(
    release: &UpgradeReleaseRecord,
    component: &str,
    platform: &str,
) -> ApiResult<(Vec<u8>, String, String)> {
    let version = &release.version;
    let names = component_artifact_names(component, platform)
        .map_err(|err| ApiError::BadRequest(err.to_string()))?;
    let asset = packages::assets(release)?
        .into_iter()
        .find(|a| {
            a.component.as_deref() == Some(component)
                && a.target_triple.as_deref() == Some(platform)
                && a.name == names.artifact
                && a.signature_status.as_deref() == Some("verified")
        })
        .ok_or_else(|| ApiError::BadRequest(format!("缺少已验证的 {platform} {component} 制品")))?;
    let path = component_artifact_path(version, component, platform);
    let checksum_path = path.with_file_name(&names.checksum);
    let signature_path = path.with_file_name(&names.signature);
    let bytes = tokio::fs::read(&path).await.map_err(ApiError::Io)?;
    let checksum_text = tokio::fs::read_to_string(&checksum_path)
        .await
        .map_err(ApiError::Io)?;
    let expected = parse_checksum_text(&checksum_text, &names.artifact)
        .map_err(|err| ApiError::BadRequest(err.to_string()))?;
    let sha256 =
        verify_sha256(&bytes, &expected).map_err(|err| ApiError::BadRequest(err.to_string()))?;
    if asset.sha256.as_deref() != Some(&sha256) {
        return Err(ApiError::BadRequest(
            "cached component differs from registered digest".into(),
        ));
    }
    let signature = tokio::fs::read_to_string(&signature_path)
        .await
        .map_err(ApiError::Io)?;
    verify_release_signature(&bytes, &signature)
        .map_err(|err| ApiError::BadRequest(err.to_string()))?;
    if asset.signature_sha256.as_deref() != Some(&compute_sha256_hex(signature.as_bytes())) {
        return Err(ApiError::BadRequest("cached signature changed".into()));
    }
    Ok((bytes, sha256, signature))
}

/// 升级计划使用已校验的压缩包及其中二进制文件的摘要。
async fn read_component(
    release: &UpgradeReleaseRecord,
    component: &str,
    platform: &str,
) -> ApiResult<CachedUpgradeArtifact> {
    let (bytes, sha256, signature) = verified_component_bytes(release, component, platform).await?;
    let path = component_artifact_path(&release.version, component, platform);
    let names = component_artifact_names(component, platform)
        .map_err(|err| ApiError::BadRequest(err.to_string()))?;
    let component_name = component.to_string();
    let binary_sha256 =
        tokio::task::spawn_blocking(move || artifact_binary_sha256(&bytes, &component_name))
            .await
            .map_err(|err| {
                ApiError::Internal(format!("failed to inspect upgrade executable: {err}"))
            })??;
    Ok(CachedUpgradeArtifact {
        path,
        file_name: names.artifact,
        sha256,
        binary_sha256,
        signature,
    })
}

#[derive(Debug, Clone, Deserialize)]
struct ReleaseMetadata {
    version: String,
    channel: String,
    #[serde(rename = "targetTriple")]
    target_triple: String,
    #[serde(rename = "publishedAt")]
    published_at: Option<String>,
    compatibility: ReleaseCompatibilityMetadata,
}

/// 升级版本声明支持的套件平台契约版本。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReleaseCompatibilityMetadata {
    #[serde(default)]
    suite_entry_https: bool,
    supported_suite_contract_versions: Vec<u32>,
}

/// 读取当前构建版本的套件平台契约支持范围。
pub(crate) fn current_supported_suite_contract_versions() -> ApiResult<Vec<u32>> {
    let compatibility: ReleaseCompatibilityMetadata = serde_json::from_str(include_str!(
        "../../../../release-compatibility.json"
    ))
    .map_err(|err| ApiError::Internal(format!("invalid release compatibility config: {err}")))?;
    validate_supported_suite_contract_versions(&compatibility.supported_suite_contract_versions)?;
    Ok(compatibility.supported_suite_contract_versions)
}

/// 校验发布版本的套件平台契约支持范围。
fn validate_supported_suite_contract_versions(versions: &[u32]) -> ApiResult<()> {
    if versions.is_empty() || versions.contains(&0) {
        return Err(ApiError::BadRequest(
            "supportedSuiteContractVersions must contain positive integers".to_string(),
        ));
    }
    let unique = versions.iter().copied().collect::<HashSet<_>>();
    if unique.len() != versions.len() {
        return Err(ApiError::BadRequest(
            "supportedSuiteContractVersions must not contain duplicates".to_string(),
        ));
    }
    Ok(())
}

/// 上传完整包，先在暂存目录验证所有组件。
pub async fn upload_release_package(
    pool: &DbPool,
    multipart: &mut Multipart,
) -> ApiResult<UpgradeReleaseRecord> {
    packages::upload(pool, multipart).await
}

/// 目录只用于发现三件套，不代表实际校验结果。
fn collect_release_package_assets(version: &str, assets: Vec<GithubAsset>) -> Vec<UpgradeAsset> {
    let mut by_name = assets
        .into_iter()
        .filter(|asset| {
            !asset.browser_download_url.trim().is_empty() && asset.size.is_none_or(|size| size > 0)
        })
        .map(|asset| (asset.name.clone(), asset))
        .collect::<HashMap<_, _>>();
    let mut collected = Vec::new();
    for platform in ["linux-x86_64", "linux-aarch64"] {
        let Ok(names) = release_package_names(version, platform) else {
            continue;
        };
        let (Some(package), Some(checksum), Some(signature)) = (
            by_name.remove(&names.package),
            by_name.remove(&names.checksum),
            by_name.remove(&names.signature),
        ) else {
            continue;
        };
        for asset in [package, checksum, signature] {
            let is_package = asset.name == names.package;
            collected.push(UpgradeAsset {
                name: asset.name,
                download_url: asset.browser_download_url,
                size: asset.size,
                content_type: asset.content_type,
                component: None,
                target_triple: is_package.then(|| platform.to_string()),
                sha256: None,
                veydeckctl_sha256: None,
                signature_sha256: None,
                signature_name: is_package.then(|| names.signature.clone()),
                signature_status: is_package.then(|| "unknown".to_owned()),
            });
        }
    }
    collected
}

/// 在发布锁内按架构复核缓存，GitHub 可重新获取同一份三件套。
async fn prepare_platform(
    pool: &DbPool,
    version: &str,
    platform: &str,
) -> ApiResult<UpgradeReleaseRecord> {
    let release = get_release_by_version(pool, version)
        .await?
        .ok_or_else(|| ApiError::BadRequest(format!("release {version} is not synced")))?;
    for component in [COMPONENT_CONTROLLER, COMPONENT_AGENT] {
        if let Err(err) = read_component(&release, component, platform).await {
            if release.source == "github" {
                return packages::fetch(pool, release, platform).await;
            }
            return Err(err);
        }
    }
    Ok(release)
}

fn component_artifact_path(version: &str, component: &str, target_triple: &str) -> PathBuf {
    let names = component_artifact_names(component, target_triple)
        .expect("validated component and targetTriple should build artifact names");
    artifact_cache_dir(version, component, target_triple).join(names.artifact)
}

async fn record_event(
    pool: &DbPool,
    plan_id: &str,
    target_id: Option<&str>,
    event_type: &str,
    message: &str,
    metadata: serde_json::Value,
) -> ApiResult<()> {
    insert_event(
        pool,
        &UpgradeEventRecord {
            event_id: new_uuid_v7(),
            plan_id: plan_id.to_string(),
            target_id: target_id.map(str::to_string),
            event_type: event_type.to_string(),
            message: message.to_string(),
            metadata: metadata.to_string(),
            created_at: Utc::now().to_rfc3339(),
        },
    )
    .await?;

    if !matches!(
        event_type,
        "plan_created" | "plan_started" | "plan_canceled" | "plan_succeeded" | "plan_failed"
    ) {
        return Ok(());
    }

    let Some(plan) = get_plan(pool, plan_id).await.ok().flatten() else {
        tracing::error!(plan_id, event_type, "Upgrade audit context is unavailable");
        return Ok(());
    };
    let Some(client_ip) = plan
        .client_ip
        .as_deref()
        .and_then(|value| value.parse::<std::net::IpAddr>().ok())
    else {
        tracing::error!(
            plan_id,
            event_type,
            "Upgrade audit client IP is unavailable"
        );
        return Ok(());
    };
    let status = if event_type.contains("failed")
        || event_type.contains("error")
        || message.to_lowercase().contains("failed")
        || message.to_lowercase().contains("error")
    {
        crate::models::logging::LogStatus::Failed
    } else {
        crate::models::logging::LogStatus::Success
    };
    let outcome = if event_type == "plan_canceled" {
        veydeck_contracts::logging::OperationOutcome::Canceled
    } else if event_type == "plan_failed"
        && metadata
            .get("succeededCount")
            .and_then(serde_json::Value::as_i64)
            .unwrap_or_default()
            > 0
    {
        veydeck_contracts::logging::OperationOutcome::Partial
    } else if status == crate::models::logging::LogStatus::Failed {
        veydeck_contracts::logging::OperationOutcome::Failure
    } else {
        veydeck_contracts::logging::OperationOutcome::Success
    };

    let mut log_meta = serde_json::Map::new();
    log_meta.insert(
        "message".to_string(),
        serde_json::Value::String(message.to_string()),
    );
    log_meta.insert(
        "planId".to_string(),
        serde_json::Value::String(plan_id.to_string()),
    );
    if let Some(tid) = target_id {
        log_meta.insert(
            "targetId".to_string(),
            serde_json::Value::String(tid.to_string()),
        );
    }
    if let serde_json::Value::Object(map) = metadata {
        for (k, v) in map {
            log_meta.insert(k, v);
        }
    }

    let mut operation = crate::services::logging::OperationEventBuilder::new(
        &plan.requested_by,
        &format!("upgrade_{}", event_type),
        client_ip,
    )
    .user_id(plan.requested_by_user_id);
    if let Some(trace_id) = plan.trace_id.as_deref() {
        operation = operation.trace_id(trace_id);
    }
    crate::services::logging::persist_event(
        operation
            .module(crate::models::logging::LogModule::System)
            .target_type("upgrade_plan")
            .target_id(plan_id)
            .outcome(outcome)
            .metadata(serde_json::Value::Object(log_meta)),
        pool,
    )
    .await?;

    Ok(())
}

fn artifact_cache_dir(version: &str, component: &str, target_triple: &str) -> PathBuf {
    PathBuf::from(&crate::config::get().upgrade.download_cache_dir)
        .join(version)
        .join(component)
        .join(target_triple)
}

fn normalize_version(value: &str) -> ApiResult<String> {
    normalize_semver_version(value).map_err(|err| ApiError::BadRequest(err.to_string()))
}

fn token_hash(token: &str) -> String {
    compute_sha256_hex(token.as_bytes())
}

/// 运行中的计划使用已验签版本包作为内容依据，执行期间禁止替换或删除。
async fn ensure_release_not_running(pool: &DbPool, version: &str) -> ApiResult<()> {
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM upgrade_plans p WHERE p.target_version=? AND (p.status='running' OR EXISTS (SELECT 1 FROM upgrade_targets t WHERE t.plan_id=p.plan_id AND t.status='running'))",
    )
    .bind(version)
    .fetch_one(pool)
    .await?;
    if count > 0 {
        return Err(ApiError::BadRequest(format!(
            "release {version} is in use by a running upgrade plan"
        )));
    }
    Ok(())
}

/// 删除版本包及其在主控本地的二进制文件缓存目录。
pub async fn delete_release(pool: &DbPool, version: &str) -> ApiResult<()> {
    let _artifact_guard = RELEASE_ARTIFACT_LOCK.lock().await;
    let normalized = normalize_version(version)?;
    let version = normalized.as_str();
    ensure_release_not_running(pool, version).await?;
    crate::models::upgrades::delete_release_by_version(pool, version)
        .await
        .map_err(ApiError::from)?;

    let cache_dir = PathBuf::from(&crate::config::get().upgrade.download_cache_dir).join(version);
    if cache_dir.exists() {
        let _ = tokio::fs::remove_dir_all(&cache_dir).await;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::upgrades::{
        get_plan, insert_plan, insert_target, list_events_by_plan, list_targets_by_plan,
    };

    /// 调度用例只模拟本地制品存储，实际的阶段切换、平台和套件检查仍使用生产实现。
    async fn fixture_platform(
        pool: &DbPool,
        version: &str,
        platform: &str,
    ) -> ApiResult<UpgradeReleaseRecord> {
        assert_eq!(platform, current_target_triple());
        get_release_by_version(pool, version)
            .await?
            .ok_or(ApiError::NotFound)
    }

    async fn create_plan(
        pool: &DbPool,
        payload: UpgradePlanCreatePayload,
        audit: &UpgradeAuditContext,
    ) -> ApiResult<UpgradePlanDetail> {
        create_with(pool, payload, audit, fixture_platform).await
    }
    async fn start_plan(
        pool: &DbPool,
        id: &str,
        audit: &UpgradeAuditContext,
    ) -> ApiResult<UpgradePlanDetail> {
        start_with(pool, id, audit, fixture_platform).await
    }

    const NEXT_VERSION: &str = "99.0.0";

    /// 构造含本地节点、一个节点、当前版本和待升级版本的测试数据库。
    async fn upgrade_fixture() -> (DbPool, UpgradeAuditContext) {
        let pool = crate::test_support::setup_test_db().await;
        sqlx::query("INSERT INTO users (id, username, password_hash) VALUES (1, 'tester', 'hash')")
            .execute(&pool)
            .await
            .unwrap();
        crate::services::node_runtime::ensure_local_runtime_identity(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO nodes (node_id,name,normalized_name,group_name,status,metadata,upgrade_platform) VALUES ('node-1','node-1','node-1','default','registered','{}',?)").bind(current_target_triple())
            .execute(&pool).await.unwrap();
        let now = Utc::now().to_rfc3339();
        for version in [env!("CARGO_PKG_VERSION"), NEXT_VERSION] {
            upsert_release(
                &pool,
                &UpgradeReleaseRecord {
                    release_id: new_uuid_v7(),
                    version: version.to_string(),
                    tag_name: format!("v{version}"),
                    channel: if version.contains('-') {"prerelease"} else {"stable"}.to_string(),
                    source: "upload".to_string(),
                    release_url: "upload://fixture".to_string(),
                    assets: json!([{
                        "name": release_package_names(version,current_target_triple()).unwrap().package, "downloadUrl": "upload://fixture",
                        "targetTriple": current_target_triple(), "sha256": "fixture",
                        "signatureStatus": "verified", "signatureSha256": "fixture"
                    }])
                    .to_string(),
                    checksum_status: "verified".to_string(),
                    signature_status: "verified".to_string(),
                    supported_suite_contract_versions: "[1]".to_string(),
                    suite_entry_https: true,
                    synced_at: now.clone(),
                    published_at: Some(now.clone()),
                    created_at: now.clone(),
                    updated_at: now.clone(),
                },
            )
            .await
            .unwrap();
        }
        (
            pool,
            UpgradeAuditContext {
                user_id: 1,
                username: "tester".to_string(),
                client_ip: "127.0.0.1".to_string(),
                trace_id: "test-upgrade".to_string(),
            },
        )
    }

    /// 构造只有元数据的三件套，目录查询期间不得访问下载地址。
    fn github_assets(version: &str) -> Vec<GithubAsset> {
        let names = release_package_names(version, current_target_triple()).unwrap();
        [names.package, names.checksum, names.signature]
            .into_iter()
            .map(|name| GithubAsset {
                name,
                browser_download_url: "https://example.invalid/file".into(),
                size: Some(10),
                content_type: None,
            })
            .collect()
    }

    /// 使用同一批 GitHub 元数据检查实际入库结果，防止仅在列表隐藏不应同步的记录。
    #[tokio::test]
    async fn github_sync_filters_prereleases_and_excludes_drafts() {
        let pool = crate::test_support::setup_test_db().await;
        system_config::initialize_upgrade_channel(&pool, false)
            .await
            .unwrap();
        let batch = || {
            [
                ("1.0.0", false, false),
                ("1.1.0-rc.1", true, false),
                ("2.0.0", false, true),
            ]
            .into_iter()
            .map(|(tag, prerelease, draft)| GithubRelease {
                tag_name: tag.into(),
                html_url: format!("https://github.com/veydeck/veydeck/releases/tag/{tag}"),
                draft,
                prerelease,
                published_at: None,
                assets: github_assets(tag),
            })
            .collect()
        };
        let stable = merge_github_releases(&pool, batch()).await.unwrap();
        assert_eq!(stable.releases.len(), 1);
        assert_eq!(stable.releases[0].release.version, "1.0.0");
        assert_eq!(list_releases(&pool).await.unwrap().len(), 1);
        update_release_channel(&pool, true).await.unwrap();
        let all = merge_github_releases(&pool, batch()).await.unwrap();
        assert_eq!(all.releases.len(), 2);
        assert!(all.releases.iter().any(
            |item| item.release.version == "1.1.0-rc.1" && item.release.channel == "prerelease"
        ));
        assert!(
            get_release_by_version(&pool, "2.0.0")
                .await
                .unwrap()
                .is_none()
        );
    }

    /// 构造符合发布工作流命名规则的 GitHub 记录。
    fn github_release(tag: &str) -> GithubRelease {
        let version = tag.strip_prefix('v').unwrap_or(tag);
        GithubRelease {
            tag_name: tag.into(),
            html_url: format!("https://github.com/veydeck/veydeck/releases/tag/{tag}"),
            draft: false,
            prerelease: version.contains('-'),
            published_at: None,
            assets: github_assets(version),
        }
    }

    /// 同步只登记有效三件套，版本排序遵循 SemVer，当前版本只用于节点同步。
    #[tokio::test]
    async fn github_catalog_filters_invalid_old_and_incomplete_releases() {
        let pool = crate::test_support::setup_test_db().await;
        system_config::initialize_upgrade_channel(&pool, true)
            .await
            .unwrap();
        let current = env!("CARGO_PKG_VERSION");
        let mut batch = [
            "0.0.1",
            "v32.0.0",
            "31.0.0",
            "32.0.0-alpha.10",
            "32.1.0-alpha.2",
            "32.1.0-alpha.10",
            current,
        ]
        .into_iter()
        .map(github_release)
        .collect::<Vec<_>>();
        for tag in ["vv33.0.0", "invalid"] {
            let mut release = github_release("33.0.0");
            release.tag_name = tag.into();
            batch.push(release);
        }
        for index in 0..3 {
            let mut release = github_release(&format!("34.0.{index}"));
            release.assets.remove(index);
            batch.push(release);
        }
        // 较高版本只有其他架构时不能遮挡本机可用的正式版。
        let mut foreign = github_release("36.0.0");
        let other = if current_target_triple() == "linux-x86_64" {
            "linux-aarch64"
        } else {
            "linux-x86_64"
        };
        for asset in &mut foreign.assets {
            asset.name = asset.name.replace(current_target_triple(), other);
        }
        batch.push(foreign);
        let mut mismatch = github_release("35.0.0");
        mismatch.prerelease = true;
        batch.push(mismatch);
        let catalog = merge_github_releases(&pool, batch).await.unwrap();
        assert_eq!(list_releases(&pool).await.unwrap().len(), 3);
        assert_eq!(
            catalog
                .releases
                .iter()
                .map(|r| r.release.version.as_str())
                .collect::<Vec<_>>(),
            ["32.1.0-alpha.10", "32.0.0", current]
        );
        assert!(catalog.releases[..2].iter().all(|r| r.upgrade_eligible
            && !r.node_sync_eligible
            && r.release.signature_status == "unknown"));
        assert!(catalog.releases[2].node_sync_eligible && !catalog.releases[2].upgrade_eligible);
        let mut withdrawn = github_release("32.0.0");
        withdrawn.assets.clear();
        let refreshed = merge_github_releases(&pool, vec![withdrawn]).await.unwrap();
        assert_eq!(refreshed.releases.len(), 2);
        assert_eq!(list_releases(&pool).await.unwrap().len(), 3);
    }

    /// 正式版发布后覆盖旧预发布候选，历史记录、手动上传和已创建计划仍然可用。
    #[tokio::test]
    async fn github_latest_channels_preserve_uploads_and_plans() {
        let (pool, audit) = upgrade_fixture().await;
        update_release_channel(&pool, true).await.unwrap();
        let plan = create_plan(&pool, upgrade_payload(None), &audit)
            .await
            .unwrap();
        let batch = |versions: &[&str]| versions.iter().map(|v| github_release(v)).collect();
        merge_github_releases(&pool, batch(&["31.0.0", "32.0.0-rc.1"]))
            .await
            .unwrap();
        let catalog = merge_github_releases(
            &pool,
            batch(&["32.0.0-rc.1", "31.0.0", "32.0.0", "32.0.0+build.2"]),
        )
        .await
        .unwrap();
        assert_eq!(
            catalog
                .releases
                .iter()
                .filter(|v| v.upgrade_eligible)
                .map(|v| v.release.version.as_str())
                .collect::<Vec<_>>(),
            [NEXT_VERSION, "32.0.0"]
        );
        assert_eq!(list_releases(&pool).await.unwrap().len(), 5);
        assert_eq!(list_synced_releases(&pool).await.unwrap().releases.len(), 3);
        assert_eq!(
            detail(&pool, &plan.plan.plan_id)
                .await
                .unwrap()
                .plan
                .target_version,
            NEXT_VERSION
        );
    }

    /// 历史记录在本地刷新时重新判断，缺件记录保留在数据库中。
    #[tokio::test]
    async fn catalog_hides_incomplete_existing_records_without_deleting_them() {
        let (pool, _) = upgrade_fixture().await;
        let catalog = update_release_channel(&pool, true).await.unwrap();
        assert_eq!(catalog.releases.len(), 2);
        assert!(catalog.releases[1].node_sync_eligible && !catalog.releases[1].upgrade_eligible);
        sqlx::query("UPDATE upgrade_releases SET assets='[]',checksum_status='missing',signature_status='missing'")
            .execute(&pool).await.unwrap();
        assert!(
            list_synced_releases(&pool)
                .await
                .unwrap()
                .releases
                .is_empty()
        );
        assert_eq!(list_releases(&pool).await.unwrap().len(), 2);
    }

    /// 初始通道只写入一次，切换可见性不删除已缓存的版本。
    #[tokio::test]
    async fn release_channel_persists_without_deleting_hidden_packages() {
        let pool = crate::test_support::setup_test_db().await;
        system_config::initialize_upgrade_channel(&pool, true)
            .await
            .unwrap();
        let catalog = merge_github_releases(
            &pool,
            vec![github_release("32.0.0"), github_release("32.1.0-beta.1")],
        )
        .await
        .unwrap();
        assert_eq!(catalog.releases.len(), 2);
        let hidden = update_release_channel(&pool, false).await.unwrap();
        assert!(!hidden.include_prerelease);
        assert_eq!(hidden.releases.len(), 1);
        assert_eq!(hidden.releases[0].release.version, "32.0.0");
        system_config::initialize_upgrade_channel(&pool, true)
            .await
            .unwrap();
        assert!(
            !list_synced_releases(&pool)
                .await
                .unwrap()
                .include_prerelease
        );
        assert_eq!(list_releases(&pool).await.unwrap().len(), 2);
        assert_eq!(
            update_release_channel(&pool, true)
                .await
                .unwrap()
                .releases
                .len(),
            2
        );
    }

    /// 集群升级使用新版本，节点同步使用主控当前版本。
    fn upgrade_payload(node_ids: Option<Vec<String>>) -> UpgradePlanCreatePayload {
        UpgradePlanCreatePayload {
            target_version: if node_ids.is_some() {
                env!("CARGO_PKG_VERSION")
            } else {
                NEXT_VERSION
            }
            .to_string(),
            component: if node_ids.is_some() {
                "agent"
            } else {
                "cluster"
            }
            .to_string(),
            node_ids,
            include_offline: Some(true),
            max_concurrency: None,
            failure_threshold_percent: None,
        }
    }

    /// 远端没有有效平台时不得借用本机架构，也不得继续执行已有草稿。
    #[tokio::test]
    async fn missing_registration_platform_blocks_draft_and_start() {
        let (pool, audit) = upgrade_fixture().await;
        let plan = create_plan(&pool, upgrade_payload(None), &audit)
            .await
            .unwrap();
        sqlx::query("UPDATE nodes SET upgrade_platform=NULL WHERE node_id='node-1'")
            .execute(&pool)
            .await
            .unwrap();
        let report = preflight_plan(&pool, &upgrade_payload(None)).await.unwrap();
        assert!(
            report
                .blockers
                .iter()
                .any(|reason| reason.contains("node-1"))
        );
        assert!(start_plan(&pool, &plan.plan.plan_id, &audit).await.is_err());
        assert!(
            create_plan(&pool, upgrade_payload(None), &audit)
                .await
                .is_err()
        );
        assert_eq!(
            get_plan(&pool, &plan.plan.plan_id)
                .await
                .unwrap()
                .unwrap()
                .status,
            "draft"
        );
    }

    /// 即便数据库里曾标记已验证，也必须检查对应架构的两个实际组件。
    #[tokio::test]
    async fn incomplete_cache_rejected_before_creating_plan() {
        let (pool, audit) = upgrade_fixture().await;
        let result = super::create_plan(&pool, upgrade_payload(None), &audit).await;
        assert!(result.is_err());
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM upgrade_plans")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 0);
    }

    /// 短期授权只在对应计划和目标均在执行时有效。
    #[tokio::test]
    async fn cancelled_plan_invalidates_download_scope() {
        let (pool, audit) = upgrade_fixture().await;
        let detail = create_plan(&pool, upgrade_payload(Some(vec!["node-1".into()])), &audit)
            .await
            .unwrap();
        let plan = &detail.plan.plan_id;
        let target = &detail.targets[0].target_id;
        let version = &detail.plan.target_version;
        let platform = current_target_triple();
        start_plan(&pool, plan, &audit).await.unwrap();
        update_target_status(&pool, target, "running", None, None, None, None)
            .await
            .unwrap();
        let token = issue_artifact_download_token(
            &pool,
            plan,
            target,
            Some("node-1"),
            version,
            "agent",
            platform,
        )
        .await
        .unwrap();
        validate_artifact_download_token(&pool, &token, version, "agent", platform)
            .await
            .unwrap();
        assert!(
            validate_artifact_download_token(&pool, &token, version, "controller", platform)
                .await
                .is_err()
        );
        cancel_plan(&pool, plan, &audit).await.unwrap();
        assert!(
            validate_artifact_download_token(&pool, &token, version, "agent", platform)
                .await
                .is_err()
        );
    }

    /// 验证主控升级成功后仍须等待本地 Agent，并阻止失败后的节点升级。
    #[tokio::test]
    async fn system_upgrade_includes_local_agent_and_waits_for_its_completion() {
        let (pool, audit) = upgrade_fixture().await;
        let detail = create_plan(&pool, upgrade_payload(None), &audit)
            .await
            .unwrap();
        assert_eq!(detail.targets.len(), 3);
        let local = detail
            .targets
            .iter()
            .find(|target| target.node_id.as_deref() == Some("local"))
            .unwrap();
        assert_eq!(local.status, "pending");
        let controller = detail
            .targets
            .iter()
            .find(|target| target.target_type == "controller")
            .unwrap();
        let remote = detail
            .targets
            .iter()
            .find(|target| target.node_id.as_deref() == Some("node-1"))
            .unwrap();
        start_plan(&pool, &detail.plan.plan_id, &audit)
            .await
            .unwrap();
        assert!(!target_dependencies_ready(&pool, local).await.unwrap());
        assert!(!target_dependencies_ready(&pool, remote).await.unwrap());
        update_target_status(
            &pool,
            &controller.target_id,
            "succeeded",
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();
        refresh_plan_terminal_status(&pool, &detail.plan.plan_id)
            .await
            .unwrap();
        assert_eq!(
            get_plan(&pool, &detail.plan.plan_id)
                .await
                .unwrap()
                .unwrap()
                .status,
            "running"
        );
        assert!(target_dependencies_ready(&pool, local).await.unwrap());
        assert!(!target_dependencies_ready(&pool, remote).await.unwrap());
        update_target_status(&pool, &local.target_id, "succeeded", None, None, None, None)
            .await
            .unwrap();
        assert!(target_dependencies_ready(&pool, remote).await.unwrap());
        mark_target_failed(&pool, &local.target_id, "restart failed")
            .await
            .unwrap();
        refresh_plan_terminal_status(&pool, &detail.plan.plan_id)
            .await
            .unwrap();
        assert!(!target_dependencies_ready(&pool, remote).await.unwrap());
        assert_eq!(
            get_plan(&pool, &detail.plan.plan_id)
                .await
                .unwrap()
                .unwrap()
                .status,
            "failed"
        );
    }

    /// 验证节点同步不会扩展范围，非法版本和空范围不会创建计划。
    #[tokio::test]
    async fn node_sync_preserves_scope_and_rejects_other_versions() {
        let (pool, audit) = upgrade_fixture().await;
        let ids = Some(vec!["node-1".to_string()]);
        let detail = create_plan(&pool, upgrade_payload(ids.clone()), &audit)
            .await
            .unwrap();
        assert_eq!(detail.plan.component, "agent");
        assert_eq!(detail.targets.len(), 1);
        assert_eq!(detail.targets[0].node_id.as_deref(), Some("node-1"));
        for version in ["9.0.0", "0.0.1"] {
            let mut payload = upgrade_payload(ids.clone());
            payload.target_version = version.to_string();
            assert!(create_plan(&pool, payload, &audit).await.is_err());
        }
        for ids in [
            vec![],
            vec!["local".to_string()],
            vec!["missing".to_string()],
        ] {
            assert!(
                create_plan(&pool, upgrade_payload(Some(ids)), &audit)
                    .await
                    .is_err()
            );
        }
        let plans: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM upgrade_plans")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(plans, 1);
    }

    /// 验证计划互斥启动，终止计划的主控目标不会阻塞其他计划。
    #[tokio::test]
    async fn plans_start_exclusively_and_controller_failure_does_not_block_other_plans() {
        let (pool, audit) = upgrade_fixture().await;
        let first = create_plan(&pool, upgrade_payload(None), &audit)
            .await
            .unwrap();
        let second = create_plan(
            &pool,
            upgrade_payload(Some(vec!["node-1".to_string()])),
            &audit,
        )
        .await
        .unwrap();
        start_plan(&pool, &first.plan.plan_id, &audit)
            .await
            .unwrap();
        assert!(
            start_plan(&pool, &second.plan.plan_id, &audit)
                .await
                .is_err()
        );
        let controller = first
            .targets
            .iter()
            .find(|target| target.target_type == "controller")
            .unwrap();
        mark_target_failed(&pool, &controller.target_id, "failed")
            .await
            .unwrap();
        refresh_plan_terminal_status(&pool, &first.plan.plan_id)
            .await
            .unwrap();
        start_plan(&pool, &second.plan.plan_id, &audit)
            .await
            .unwrap();
        assert!(
            target_dependencies_ready(&pool, &second.targets[0])
                .await
                .unwrap()
        );
    }

    /// 验证超过调度数量上限时仍优先处理主控和本地节点。
    #[tokio::test]
    async fn scheduler_prioritizes_controller_and_local_agent_before_node_limit() {
        let (pool, _) = upgrade_fixture().await;
        let plan = upgrade_plan("priority-plan", env!("CARGO_PKG_VERSION"));
        insert_plan(&pool, &plan).await.unwrap();
        for index in 0..51 {
            let mut target = controller_target(
                &plan.plan_id,
                &format!("remote-{index}"),
                "pending",
                None,
                &plan.target_version,
            );
            target.target_type = "agent".to_string();
            target.node_id = Some("node-1".to_string());
            target.created_at = "2026-01-01T00:00:00Z".to_string();
            insert_target(&pool, &target).await.unwrap();
        }
        let controller = controller_target(
            &plan.plan_id,
            "controller-late",
            "pending",
            None,
            &plan.target_version,
        );
        insert_target(&pool, &controller).await.unwrap();
        let mut local = controller.clone();
        local.target_id = "local-late".into();
        local.target_type = "agent".into();
        local.node_id = Some("local".into());
        insert_target(&pool, &local).await.unwrap();
        let scheduled = list_schedulable_targets(&pool).await.unwrap();
        assert_eq!(scheduled.len(), 50);
        assert_eq!(scheduled[0].target_type, "controller");
        assert_eq!(scheduled[1].node_id.as_deref(), Some("local"));
    }

    /// 构造包元数据可变的测试归档，单独验证可执行文件指纹语义。
    fn test_component_archive(name: &str, binary: &[u8], modified_at: u64) -> Vec<u8> {
        let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        let mut archive = tar::Builder::new(encoder);
        let mut header = tar::Header::new_gnu();
        header.set_size(binary.len() as u64);
        header.set_mode(0o755);
        header.set_mtime(modified_at);
        header.set_cksum();
        archive.append_data(&mut header, name, binary).unwrap();
        archive.into_inner().unwrap().finish().unwrap()
    }

    /// 同版本是否跳过取决于二进制内容，而非压缩包元数据或构建版本字符串。
    #[test]
    fn matching_version_skips_only_identical_executable_content() {
        let first = test_component_archive("veydeck", b"same executable", 1);
        let repacked = test_component_archive("veydeck", b"same executable", 2);
        let rebuilt = test_component_archive("veydeck", b"new executable same version", 2);
        assert_ne!(compute_sha256_hex(&first), compute_sha256_hex(&repacked));
        let expected = artifact_binary_sha256(&first, "controller").unwrap();
        assert_eq!(
            expected,
            artifact_binary_sha256(&repacked, "controller").unwrap()
        );
        assert_ne!(
            expected,
            artifact_binary_sha256(&rebuilt, "controller").unwrap()
        );
        let target = controller_target(
            "plan",
            "controller",
            "pending",
            None,
            env!("CARGO_PKG_VERSION"),
        );
        assert!(binary_matches_target(
            &target,
            env!("CARGO_PKG_VERSION"),
            &expected,
            &expected
        ));
        assert!(!binary_matches_target(
            &target,
            env!("CARGO_PKG_VERSION"),
            &expected,
            &artifact_binary_sha256(&rebuilt, "controller").unwrap()
        ));
        assert!(!binary_matches_target(
            &target, "0.0.1", &expected, &expected
        ));
        assert!(artifact_binary_sha256(&first, "agent").is_err());
    }

    /// 版本、运行映像哈希与重启后的新会话必须同时匹配。
    #[test]
    fn agent_completion_requires_target_hash_and_new_session() {
        let mut target = controller_target(
            "plan",
            "local-agent",
            "running",
            Some("restarting"),
            "0.1.0-alpha.3",
        );
        target.started_at = Some("2026-11-09T01:00:00Z".to_string());
        let expected = compute_sha256_hex(b"target binary");
        let old_hash = compute_sha256_hex(b"old binary");
        let mut state = AgentUpgradeStatus {
            current_binary_sha256: old_hash.clone(),
            state: AgentUpgradeState {
                current_version: target.target_version.clone(),
                target_id: None,
                target_version: None,
                status: "idle".to_string(),
                error_detail: None,
            },
        };
        let new_session = Some("2026-11-09T01:00:01Z");
        assert!(!agent_target_running_version_ready(
            &target,
            Some(&state),
            new_session,
            &expected
        ));
        state.current_binary_sha256 = expected.clone();
        assert!(!agent_target_running_version_ready(
            &target,
            Some(&state),
            Some("2026-11-09T00:59:59Z"),
            &expected
        ));
        assert!(!agent_target_running_version_ready(
            &target,
            None,
            new_session,
            &expected
        ));
        assert!(agent_target_running_version_ready(
            &target,
            Some(&state),
            new_session,
            &expected
        ));
        target.status = "pending".to_string();
        assert!(agent_target_running_version_ready(
            &target,
            Some(&state),
            None,
            &expected
        ));
        state.current_binary_sha256 = old_hash;
        assert!(!agent_target_running_version_ready(
            &target,
            Some(&state),
            None,
            &expected
        ));
        state.current_binary_sha256 = expected.clone();
        state.state.current_version = "0.1.0-alpha.2".to_string();
        assert!(!agent_target_running_version_ready(
            &target,
            Some(&state),
            None,
            &expected
        ));
    }

    /// 升级前的基础响应无需运行指纹，哈希只在替换后的最终状态中强制要求。
    #[test]
    fn prepare_phase_uses_workflow_state_before_runtime_fingerprint() {
        let mut target = controller_target(
            "plan",
            "agent-target",
            "pending",
            None,
            env!("CARGO_PKG_VERSION"),
        );
        target.target_type = "agent".to_string();
        let mut state: AgentUpgradeState = serde_json::from_value(json!({
            "currentVersion": env!("CARGO_PKG_VERSION"), "targetId": "agent-target",
            "targetVersion": env!("CARGO_PKG_VERSION"), "status": "prepared"
        }))
        .unwrap();
        assert!(!prepared_target_is_unchanged(&target, &state).unwrap());
        state.status = "unchanged".to_string();
        assert!(prepared_target_is_unchanged(&target, &state).unwrap());
        state.current_version = "0.0.1".to_string();
        assert!(prepared_target_is_unchanged(&target, &state).is_err());
        let without_hash = json!({"currentVersion": env!("CARGO_PKG_VERSION"), "status": "idle"});
        assert!(serde_json::from_value::<AgentUpgradeState>(without_hash.clone()).is_ok());
        assert!(serde_json::from_value::<AgentUpgradeStatus>(without_hash).is_err());
    }

    /// 目标包在执行期间不可变，审计事件不承担保存升级内容的职责。
    #[tokio::test]
    async fn running_plan_prevents_replacing_or_removing_its_package() {
        let (pool, audit) = upgrade_fixture().await;
        let detail = create_plan(&pool, upgrade_payload(None), &audit)
            .await
            .unwrap();
        assert!(
            ensure_release_not_running(&pool, &detail.plan.target_version)
                .await
                .is_ok()
        );
        start_plan(&pool, &detail.plan.plan_id, &audit)
            .await
            .unwrap();
        assert!(
            ensure_release_not_running(&pool, &detail.plan.target_version)
                .await
                .is_err()
        );
        assert!(ensure_release_not_running(&pool, "9.0.0").await.is_ok());
        cancel_plan(&pool, &detail.plan.plan_id, &audit)
            .await
            .unwrap();
        assert!(
            ensure_release_not_running(&pool, &detail.plan.target_version)
                .await
                .is_ok()
        );
    }

    /// 本地指纹直接来自进程文件，不要求 Agent 升级前提供新增字段。
    #[tokio::test]
    async fn local_fingerprint_reads_actual_process_file() {
        assert_eq!(
            read_process_binary_sha256(std::process::id())
                .await
                .unwrap(),
            running_executable_sha256().unwrap()
        );
        assert!(read_process_binary_sha256(u32::MAX).await.is_err());
    }

    /// 本地 Agent 无法报告运行映像摘要时，不得按相同版本直接成功。
    #[tokio::test]
    async fn local_agent_status_failure_cannot_skip_upgrade() {
        let (pool, audit) = upgrade_fixture().await;
        let detail = create_plan(&pool, upgrade_payload(None), &audit)
            .await
            .unwrap();
        let target = detail
            .targets
            .iter()
            .find(|target| target.node_id.as_deref() == Some("local"))
            .unwrap();
        assert!(reconcile_local_agent_target(&pool, target).await.is_err());
        let targets = list_targets_by_plan(&pool, &detail.plan.plan_id)
            .await
            .unwrap();
        assert_eq!(
            targets
                .iter()
                .find(|candidate| candidate.target_id == target.target_id)
                .unwrap()
                .status,
            "pending"
        );
    }

    /// 卸载、退役和删除使用同一有效引用规则，不让终态计划的等待记录阻塞节点。
    #[tokio::test]
    async fn node_removal_uses_plan_lifecycle_and_preserves_in_flight_protection() {
        use crate::models::nodes::{NodeStatus, update_node_status};
        use crate::services::node_inventory::delete_node_with_protection;
        use crate::services::node_operation_guard::{NodeOperation, assert_node_operation};
        use veydeck_contracts::api::ErrorCode;

        for plan_status in [
            "draft",
            "running",
            "paused",
            "succeeded",
            "failed",
            "canceled",
        ] {
            for target_status in ["pending", "deferred", "running"] {
                let (pool, audit) = upgrade_fixture().await;
                let detail = create_plan(
                    &pool,
                    upgrade_payload(Some(vec!["node-1".to_string()])),
                    &audit,
                )
                .await
                .unwrap();
                let target = &detail.targets[0];
                update_plan_status(&pool, &detail.plan.plan_id, plan_status, None, None)
                    .await
                    .unwrap();
                update_target_status(
                    &pool,
                    &target.target_id,
                    target_status,
                    None,
                    None,
                    None,
                    None,
                )
                .await
                .unwrap();
                let blocks = target_status == "running"
                    || matches!(plan_status, "draft" | "running" | "paused");
                for operation in [NodeOperation::Uninstall, NodeOperation::Retire] {
                    let result = assert_node_operation(&pool, "node-1", operation, false).await;
                    if blocks {
                        assert_eq!(
                            result.unwrap_err().code,
                            ErrorCode::NodeInUse,
                            "{plan_status}/{target_status}"
                        );
                    } else {
                        result.unwrap();
                    }
                }
                update_node_status(&pool, "node-1", NodeStatus::Retired)
                    .await
                    .unwrap();
                let result = delete_node_with_protection(&pool, "node-1").await;
                if blocks {
                    assert_eq!(
                        result.unwrap_err().code,
                        ErrorCode::NodeInUse,
                        "{plan_status}/{target_status}"
                    );
                } else {
                    result.unwrap();
                }
            }
        }
    }

    /// 失败后取消未启动目标，保留历史与故障原因，旧调度快照不能重新启动这些目标。
    #[tokio::test]
    async fn failed_plan_cancels_unstarted_targets_and_invalidates_scheduler_snapshot() {
        let (pool, audit) = upgrade_fixture().await;
        let detail = create_plan(&pool, upgrade_payload(None), &audit)
            .await
            .unwrap();
        start_plan(&pool, &detail.plan.plan_id, &audit)
            .await
            .unwrap();
        let controller = detail
            .targets
            .iter()
            .find(|target| target.target_type == "controller")
            .unwrap();
        mark_target_failed(&pool, &controller.target_id, "controller restart failed")
            .await
            .unwrap();
        refresh_plan_terminal_status(&pool, &detail.plan.plan_id)
            .await
            .unwrap();
        let targets = list_targets_by_plan(&pool, &detail.plan.plan_id)
            .await
            .unwrap();
        assert_eq!(targets.len(), detail.targets.len());
        for target in targets {
            if target.target_id == controller.target_id {
                assert_eq!(target.status, "failed");
                assert_eq!(
                    target.error_detail.as_deref(),
                    Some("controller restart failed")
                );
            } else {
                assert_eq!(target.status, "canceled");
                assert!(target.finished_at.is_some());
            }
        }
        for snapshot in &detail.targets {
            assert!(!target_dependencies_ready(&pool, snapshot).await.unwrap());
        }
        assert!(list_schedulable_targets(&pool).await.unwrap().is_empty());
        let events = list_events_by_plan(&pool, &detail.plan.plan_id)
            .await
            .unwrap();
        let event = events
            .iter()
            .find(|event| event.event_type == "plan_failed")
            .unwrap();
        let metadata: serde_json::Value = serde_json::from_str(&event.metadata).unwrap();
        assert_eq!(metadata["canceledCount"], 2);
        refresh_plan_terminal_status(&pool, &detail.plan.plan_id)
            .await
            .unwrap();
        assert_eq!(
            list_events_by_plan(&pool, &detail.plan.plan_id)
                .await
                .unwrap()
                .len(),
            events.len()
        );
    }

    /// 计划失败后已经执行的目标继续确认结果，收敛前不得启动另一个升级计划。
    #[tokio::test]
    async fn terminal_plan_keeps_polling_in_flight_work_and_blocks_new_upgrade() {
        let (pool, audit) = upgrade_fixture().await;
        let first = create_plan(&pool, upgrade_payload(None), &audit)
            .await
            .unwrap();
        start_plan(&pool, &first.plan.plan_id, &audit)
            .await
            .unwrap();
        let controller = first
            .targets
            .iter()
            .find(|target| target.target_type == "controller")
            .unwrap();
        let remote = first
            .targets
            .iter()
            .find(|target| target.node_id.as_deref() == Some("node-1"))
            .unwrap();
        update_target_status(
            &pool,
            &remote.target_id,
            "running",
            Some("restart_scheduled"),
            None,
            None,
            None,
        )
        .await
        .unwrap();
        mark_target_failed(&pool, &controller.target_id, "failed")
            .await
            .unwrap();
        refresh_plan_terminal_status(&pool, &first.plan.plan_id)
            .await
            .unwrap();
        assert!(
            ensure_release_not_running(&pool, &first.plan.target_version)
                .await
                .is_err()
        );
        let scheduled = list_schedulable_targets(&pool).await.unwrap();
        assert_eq!(scheduled.len(), 1);
        assert_eq!(scheduled[0].target_id, remote.target_id);
        assert!(
            target_dependencies_ready(&pool, &scheduled[0])
                .await
                .unwrap()
        );
        let second = create_plan(
            &pool,
            upgrade_payload(Some(vec!["node-1".to_string()])),
            &audit,
        )
        .await
        .unwrap();
        assert!(
            start_plan(&pool, &second.plan.plan_id, &audit)
                .await
                .is_err()
        );
        update_target_status(
            &pool,
            &remote.target_id,
            "succeeded",
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();
        assert!(list_schedulable_targets(&pool).await.unwrap().is_empty());
        assert!(
            ensure_release_not_running(&pool, &first.plan.target_version)
                .await
                .is_ok()
        );
        start_plan(&pool, &second.plan.plan_id, &audit)
            .await
            .unwrap();
    }

    /// 未执行目标的取消写入失败时，计划终态必须一起回滚，避免留下不一致状态。
    #[tokio::test]
    async fn failed_plan_and_target_cancellation_are_atomic() {
        let (pool, audit) = upgrade_fixture().await;
        let detail = create_plan(&pool, upgrade_payload(None), &audit)
            .await
            .unwrap();
        start_plan(&pool, &detail.plan.plan_id, &audit)
            .await
            .unwrap();
        let controller = detail
            .targets
            .iter()
            .find(|target| target.target_type == "controller")
            .unwrap();
        mark_target_failed(&pool, &controller.target_id, "failed")
            .await
            .unwrap();
        sqlx::query("CREATE TRIGGER reject_target_cancellation BEFORE UPDATE OF status ON upgrade_targets WHEN NEW.status='canceled' BEGIN SELECT RAISE(ABORT, 'test cancellation failure'); END")
            .execute(&pool).await.unwrap();
        assert!(
            refresh_plan_terminal_status(&pool, &detail.plan.plan_id)
                .await
                .is_err()
        );
        assert_eq!(
            get_plan(&pool, &detail.plan.plan_id)
                .await
                .unwrap()
                .unwrap()
                .status,
            "running"
        );
        let targets = list_targets_by_plan(&pool, &detail.plan.plan_id)
            .await
            .unwrap();
        assert_eq!(
            targets
                .iter()
                .filter(|target| target.status == "canceled")
                .count(),
            0
        );
    }

    /// 直接请求计划也不能绕过版本限制，构建元数据不提升版本优先级。
    #[test]
    fn cluster_requires_strictly_newer_semver() {
        let current = Version::parse("1.0.0").unwrap();
        for tag in ["0.9.9", "1.0.0-rc.1", "1.0.0", "1.0.0+other"] {
            assert!(
                validate_plan_scope("cluster", None, &Version::parse(tag).unwrap(), &current)
                    .is_err()
            );
        }
    }

    /// 验证系统升级入口拒绝混入节点选择范围。
    #[test]
    fn explicit_cluster_scope_never_accepts_selected_nodes() {
        let current = Version::parse(env!("CARGO_PKG_VERSION")).unwrap();
        assert!(
            validate_plan_scope("cluster", Some(&["node-1".to_string()]), &current, &current)
                .is_err()
        );
        assert!(
            validate_plan_scope("cluster", None, &Version::parse("9.0.0").unwrap(), &current)
                .unwrap()
        );
    }

    fn upgrade_plan(plan_id: &str, target_version: &str) -> UpgradePlanRecord {
        let now = Utc::now().to_rfc3339();
        UpgradePlanRecord {
            plan_id: plan_id.to_string(),
            target_version: target_version.to_string(),
            component: "cluster".to_string(),
            scope: "{}".to_string(),
            strategy: "{}".to_string(),
            status: "running".to_string(),
            requested_by_user_id: 1,
            requested_by: "tester".to_string(),
            client_ip: Some("127.0.0.1".to_string()),
            trace_id: Some("upgrade-test-trace".to_string()),
            started_at: Some(now.clone()),
            finished_at: None,
            created_at: now.clone(),
            updated_at: now,
        }
    }

    fn controller_target(
        plan_id: &str,
        target_id: &str,
        status: &str,
        sub_status: Option<&str>,
        target_version: &str,
    ) -> UpgradeTargetRecord {
        let now = Utc::now().to_rfc3339();
        UpgradeTargetRecord {
            target_id: target_id.to_string(),
            plan_id: plan_id.to_string(),
            target_type: "controller".to_string(),
            node_id: None,
            current_version: Some(env!("CARGO_PKG_VERSION").to_string()),
            target_version: target_version.to_string(),
            status: status.to_string(),
            sub_status: sub_status.map(str::to_string),
            retry_count: 0,
            error_detail: None,
            started_at: Some(now.clone()),
            finished_at: None,
            created_at: now.clone(),
            updated_at: now,
        }
    }

    #[test]
    fn current_release_starts_with_suite_contract_version_one() {
        assert_eq!(
            current_supported_suite_contract_versions().unwrap(),
            vec![1]
        );
        assert!(validate_supported_suite_contract_versions(&[1]).is_ok());
        assert!(validate_supported_suite_contract_versions(&[]).is_err());
        assert!(validate_supported_suite_contract_versions(&[0]).is_err());
        assert!(validate_supported_suite_contract_versions(&[1, 1]).is_err());
    }

    #[tokio::test]
    async fn reports_installed_suite_contract_incompatibility_and_honors_node_scope() {
        let pool = crate::test_support::setup_test_db().await;
        let now = Utc::now().to_rfc3339();
        upsert_release(
            &pool,
            &UpgradeReleaseRecord {
                release_id: "release-contract-test".to_string(),
                version: "9.0.0".to_string(),
                tag_name: "v9.0.0".to_string(),
                channel: "stable".to_string(),
                source: "upload".to_string(),
                release_url: "upload://contract-test".to_string(),
                assets: "[]".to_string(),
                checksum_status: "verified".to_string(),
                signature_status: "verified".to_string(),
                supported_suite_contract_versions: "[1]".to_string(),
                suite_entry_https: true,
                synced_at: now.clone(),
                published_at: Some(now.clone()),
                created_at: now.clone(),
                updated_at: now,
            },
        )
        .await
        .unwrap();
        sqlx::query("INSERT INTO suite_catalog (suite_id) VALUES ('suite-contract-test')")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(
            r#"
            INSERT INTO suite_packages (
                package_id, suite_id, version, name, manifest_json, package_json, checksum
            ) VALUES ('package-contract-test', 'suite-contract-test', '1.0.0', '契约测试套件', '{}', '{}', 'checksum')
            "#,
        )
        .execute(&pool)
        .await
        .unwrap();
        for (instance_id, node_id, contract_version) in [
            ("instance-compatible", "local", 1),
            ("instance-incompatible", "node-2", 2),
        ] {
            sqlx::query(
                r#"
                INSERT INTO suite_instances (
                    instance_id, package_id, suite_id, version, node_id, compose_project_name, status,
                    platform_contract_version
                ) VALUES (?, 'package-contract-test', 'suite-contract-test', '1.0.0', ?, ?, 'installed', ?)
                "#,
            )
            .bind(instance_id)
            .bind(node_id)
            .bind(format!("contract-test-{node_id}"))
            .bind(contract_version)
            .execute(&pool)
            .await
            .unwrap();
        }

        let report =
            check_suite_compatibility(&pool, "9.0.0", SuiteCompatibilityCheckPayload::default())
                .await
                .unwrap();
        assert!(!report.compatible);
        assert_eq!(report.summary.total, 2);
        assert_eq!(report.summary.incompatible, 1);
        assert_eq!(report.instances[1].reason, "contractVersionNotSupported");

        let local_report = check_suite_compatibility(
            &pool,
            "9.0.0",
            SuiteCompatibilityCheckPayload {
                node_ids: Some(vec!["local".to_string()]),
            },
        )
        .await
        .unwrap();
        assert!(local_report.compatible);
        assert_eq!(local_report.summary.total, 1);

        // 同为契约 1 时，旧套件和不具备入口能力的目标制品也必须各自阻断。
        let nodes = vec!["local".to_string()];
        for (version, migrated) in [("1.1.0", false), ("1.2.0", true)] {
            let mut manifest =
                json!({"appEntries":[{"type":"proxied_web","service":"web","port":8080}]});
            if migrated {
                manifest["services"] =
                    json!([{"name":"web","health":{"type":"https","path":"/health","port":8080}}]);
            }
            sqlx::query("INSERT INTO suite_packages (package_id,suite_id,version,name,manifest_json,package_json,checksum) VALUES (?, 'suite-contract-test', ?, '入口测试', ?, '{}', 'checksum')")
                .bind(version).bind(version).bind(manifest.to_string()).execute(&pool).await.unwrap();
            sqlx::query("UPDATE suite_instances SET package_id=?, version=? WHERE node_id='local'")
                .bind(version)
                .bind(version)
                .execute(&pool)
                .await
                .unwrap();
            assert_eq!(
                check_suite_compatibility(
                    &pool,
                    "9.0.0",
                    SuiteCompatibilityCheckPayload {
                        node_ids: Some(nodes.clone())
                    }
                )
                .await
                .unwrap()
                .compatible,
                migrated
            );
        }
        sqlx::query("UPDATE upgrade_releases SET suite_entry_https=0")
            .execute(&pool)
            .await
            .unwrap();
        assert!(
            !check_suite_compatibility(
                &pool,
                "9.0.0",
                SuiteCompatibilityCheckPayload {
                    node_ids: Some(nodes)
                }
            )
            .await
            .unwrap()
            .compatible
        );
    }

    /// 替换后，发起重启的主控进程不能自行完成升级目标。
    #[tokio::test]
    async fn same_controller_process_waits_for_restart_before_completing_target() {
        let (pool, audit) = upgrade_fixture().await;
        let payload = upgrade_payload(None);
        let detail = create_plan(&pool, payload, &audit).await.unwrap();
        start_plan(&pool, &detail.plan.plan_id, &audit)
            .await
            .unwrap();
        let target = detail
            .targets
            .iter()
            .find(|target| target.target_type == "controller")
            .unwrap();
        let now = Utc::now().to_rfc3339();
        update_target_status(
            &pool,
            &target.target_id,
            "running",
            Some("restarting"),
            None,
            Some(&now),
            None,
        )
        .await
        .unwrap();
        record_event(
                &pool,
                &detail.plan.plan_id,
                Some(&target.target_id),
                "target_apply_submitted",
                "restart submitted",
                json!({"controllerProcessToken": CONTROLLER_PROCESS_TOKEN.as_str(), "binarySha256": running_executable_sha256().unwrap()}),
            )
            .await
            .unwrap();
        let target = list_targets_by_plan(&pool, &detail.plan.plan_id)
            .await
            .unwrap()
            .into_iter()
            .find(|target| target.target_type == "controller")
            .unwrap();
        reconcile_running_controller_with_hash(
            &pool,
            &target,
            &running_executable_sha256().unwrap(),
        )
        .await
        .unwrap();
        let targets = list_targets_by_plan(&pool, &detail.plan.plan_id)
            .await
            .unwrap();
        assert_eq!(
            targets
                .iter()
                .find(|target| target.target_type == "controller")
                .unwrap()
                .status,
            "running"
        );
        let local = targets
            .iter()
            .find(|target| target.node_id.as_deref() == Some("local"))
            .unwrap();
        assert!(!target_dependencies_ready(&pool, local).await.unwrap());
        assert_eq!(
            get_plan(&pool, &detail.plan.plan_id)
                .await
                .unwrap()
                .unwrap()
                .status,
            "running"
        );
    }

    #[tokio::test]
    async fn running_controller_target_recovers_after_restart() {
        let pool = crate::test_support::setup_test_db().await;
        sqlx::query("INSERT INTO users (id, username, password_hash) VALUES (1, 'tester', 'hash')")
            .execute(&pool)
            .await
            .unwrap();
        let plan_id = "plan-controller-restart";
        let target_id = "target-controller-restart";
        let target_version = env!("CARGO_PKG_VERSION");
        let plan = upgrade_plan(plan_id, target_version);
        let target = controller_target(
            plan_id,
            target_id,
            "running",
            Some("restarting"),
            target_version,
        );

        insert_plan(&pool, &plan).await.unwrap();
        insert_target(&pool, &target).await.unwrap();

        record_event(
            &pool,
            plan_id,
            Some(target_id),
            "target_apply_submitted",
            "restart submitted",
            json!({"controllerProcessToken": "previous-process"}),
        )
        .await
        .unwrap();

        reconcile_running_controller_with_hash(
            &pool,
            &target,
            &running_executable_sha256().unwrap(),
        )
        .await
        .unwrap();

        let targets = list_targets_by_plan(&pool, plan_id).await.unwrap();
        let recovered = targets
            .iter()
            .find(|item| item.target_id == target_id)
            .expect("controller target should exist");
        assert_eq!(recovered.status, "succeeded");
        assert!(recovered.sub_status.is_none());
        assert!(recovered.finished_at.is_some());

        let updated_plan = get_plan(&pool, plan_id).await.unwrap().unwrap();
        assert_eq!(updated_plan.status, "succeeded");
        assert!(updated_plan.finished_at.is_some());

        let events = list_events_by_plan(&pool, plan_id).await.unwrap();
        assert!(
            events
                .iter()
                .any(|event| event.event_type == "target_succeeded")
        );
    }

    /// 无有效进程标识的事件不能证明发生过重启。
    #[test]
    fn restart_requires_distinct_process_identity() {
        assert!(controller_restart_observed(&json!({})).is_err());
        assert!(controller_restart_observed(&json!({"controllerProcessToken":""})).is_err());
        assert!(
            !controller_restart_observed(
                &json!({"controllerProcessToken":CONTROLLER_PROCESS_TOKEN.as_str()})
            )
            .unwrap()
        );
        assert!(
            controller_restart_observed(&json!({"controllerProcessToken":"previous"})).unwrap()
        );
    }

    #[test]
    fn controller_recovery_requires_restart_sub_status_and_matching_version() {
        let target_version = env!("CARGO_PKG_VERSION");
        let hash = running_executable_sha256().unwrap();
        let recovering = controller_target(
            "plan",
            "target",
            "running",
            Some("restarting"),
            target_version,
        );
        assert!(controller_target_restarted_on_target_version(
            &recovering,
            true,
            &hash,
            &hash
        ));
        assert!(!controller_target_restarted_on_target_version(
            &recovering,
            false,
            &hash,
            &hash
        ));

        assert!(!controller_target_restarted_on_target_version(
            &recovering,
            true,
            &hash,
            &compute_sha256_hex(b"old executable")
        ));

        let applying = controller_target(
            "plan",
            "target",
            "running",
            Some("applying"),
            target_version,
        );
        assert!(!controller_target_restarted_on_target_version(
            &applying, true, &hash, &hash
        ));

        let other_version =
            controller_target("plan", "target", "running", Some("restarting"), "0.0.0");
        assert!(!controller_target_restarted_on_target_version(
            &other_version,
            true,
            &hash,
            &hash
        ));
    }
}
