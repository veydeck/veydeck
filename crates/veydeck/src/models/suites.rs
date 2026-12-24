//! Compose 套件中心模型：清单、目录、实例与应用入口。

use crate::api::suites::online;
use crate::services::release_channels::LatestChannels;
use crate::state::DbPool;
use crate::types::{ApiError, ApiResult, new_uuid_v7};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use std::collections::{HashMap, HashSet};
use veydeck_contracts::api::ErrorCode;

/// 套件清单顶层结构。
#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct SuiteManifest {
    pub kind: String,
    pub metadata: SuiteManifestInfo,
    pub compatibility: SuiteCompatibility,
    pub runtime: SuiteRuntime,
    #[serde(default)]
    pub app_entries: Vec<SuiteAppEntryManifest>,
    /// 保留服务声明，用于在导入和重新安装时核对 HTTPS 探测目标。
    #[serde(default)]
    pub services: Vec<serde_json::Value>,
    /// 仅覆盖套件中心、应用库和桌面入口的展示文案，不参与运行时配置。
    #[serde(default)]
    pub i18n: Option<SuiteManifestI18n>,
}

/// 套件与 Veydeck 平台运行契约的兼容声明。
#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct SuiteCompatibility {
    pub platform_contract_version: u32,
}

/// 套件基础信息。
#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct SuiteManifestInfo {
    pub suite_id: String,
    pub slug: String,
    pub version: String,
    pub min_veydeck_version: String,
    pub name: String,
    #[serde(default)]
    pub summary: String,
    pub icon: String,
    #[serde(default)]
    pub category: Option<String>,
}

/// 套件清单国际化覆盖配置。
#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct SuiteManifestI18n {
    pub default_locale: String,
    #[serde(default)]
    pub locales: HashMap<String, SuiteLocaleOverride>,
}

/// 指定语言下的套件展示文案覆盖。
#[derive(Debug, Serialize, Deserialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct SuiteLocaleOverride {
    #[serde(default)]
    pub metadata: SuiteMetadataLocaleOverride,
    #[serde(default)]
    pub app_entries: HashMap<String, SuiteAppEntryLocaleOverride>,
}

/// 指定语言下的套件基础展示文案覆盖。
#[derive(Debug, Serialize, Deserialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct SuiteMetadataLocaleOverride {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub summary: String,
}

/// 指定语言下的套件应用入口展示文案覆盖。
#[derive(Debug, Serialize, Deserialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct SuiteAppEntryLocaleOverride {
    #[serde(default)]
    pub title: String,
}

/// 套件运行时声明。
#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct SuiteRuntime {
    /// 套件持久化命名空间和受限服务声明。
    #[serde(default)]
    pub resources: Option<veydeck_contracts::suite_resources::SuiteResources>,
    #[serde(rename = "type")]
    pub runtime_type: String,
    pub compose_file: String,
    #[serde(default)]
    pub project_name_template: Option<String>,
    #[serde(default)]
    pub images: Vec<String>,
    /// 套件后端访问节点 Agent 的最小能力声明。
    #[serde(default)]
    pub agent: Option<SuiteAgentAccessManifest>,
}

/// 套件需要访问 Agent 的服务与能力。
#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct SuiteAgentAccessManifest {
    pub services: Vec<String>,
    pub capabilities: Vec<String>,
}

/// 套件应用入口声明。
#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct SuiteAppEntryManifest {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub icon: String,
    #[serde(rename = "type")]
    pub entry_type: String,
    #[serde(default)]
    pub protocol: Option<String>,
    #[serde(default)]
    pub service: Option<String>,
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default = "default_width")]
    pub default_width: i64,
    #[serde(default = "default_height")]
    pub default_height: i64,
    #[serde(default = "default_min_width")]
    pub min_width: i64,
    #[serde(default = "default_min_height")]
    pub min_height: i64,
    #[serde(default)]
    pub window: Option<SuiteAppEntryWindow>,
}

/// 套件应用窗口尺寸声明。
#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct SuiteAppEntryWindow {
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub min_width: Option<i64>,
    pub min_height: Option<i64>,
}

/// 上传包内可转发到 Agent 的二进制安全文件。
#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct SuitePackageFile {
    pub path: String,
    pub content_base64: String,
}

/// 已导入套件包的存储形态。
#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct SuitePackageSnapshot {
    pub files: Vec<SuitePackageFile>,
}

/// 套件目录项。
#[derive(Debug, Serialize, Deserialize, FromRow, Clone)]
#[serde(rename_all = "camelCase")]
pub struct SuiteCatalogItem {
    /// 与节点数据卷归属匹配的项目名，不能由套件 ID 推断。
    pub compose_project_name: String,
    pub recommended_package_id: Option<String>,
    pub has_update: bool,
    pub versions: Vec<SuitePackageItem>,
    pub suite_id: String,
    pub version: String,
    pub name: String,
    pub summary: String,
    pub icon: String,
    pub status: String,
    pub checksum: String,
    pub created_at: String,
    pub updated_at: String,
    pub category: Option<String>,
    pub instance_count: i64,
}

/// 不可变版本包的展示信息。
#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct SuitePackageItem {
    /// 仅在本地同版本与官方摘要冲突时返回。
    pub conflicting_checksum: Option<String>,
    pub online: bool,
    pub upgradeable: bool,
    pub prerelease: bool,
    pub installable: bool,
    pub size_bytes: i64,
    pub node_ids: Vec<String>,
    pub package_id: String,
    pub version: String,
    pub name: String,
    pub summary: String,
    pub icon: String,
    pub checksum: String,
    pub created_at: String,
    pub instance_count: i64,
}

/// 套件实例摘要。
#[derive(Debug, Serialize, Deserialize, FromRow, Clone)]
#[serde(rename_all = "camelCase")]
pub struct SuiteInstanceSummary {
    pub package_id: String,
    pub instance_id: String,
    pub suite_id: String,
    pub version: String,
    pub platform_contract_version: i64,
    pub node_id: String,
    pub compose_project_name: String,
    pub status: String,
    pub last_error: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// 套件中心列表响应。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SuiteListResponse {
    pub online_enabled: bool,
    pub refreshed_at: Option<i64>,
    pub test_channel: bool,
    /// 只统计被通道过滤的版本涉及的不同套件。
    pub hidden_prerelease_suites: usize,
    pub hidden_prereleases: usize,
    pub catalog: Vec<SuiteCatalogItem>,
    pub instances: Vec<SuiteInstanceSummary>,
}

/// 可持久化并可恢复的套件安装任务。
#[derive(Debug, Serialize, Deserialize, FromRow, Clone)]
#[serde(rename_all = "camelCase")]
pub struct SuiteInstallTaskRecord {
    #[serde(default)]
    pub auto_enable: bool,
    pub package_id: String,
    pub version: String,
    pub checksum: String,
    pub task_id: String,
    pub instance_id: String,
    pub suite_id: String,
    pub node_id: String,
    pub progress_percent: i64,
    pub status: String,
    pub current_step: String,
    pub current_image: Option<String>,
    pub is_finished: bool,
    pub error: Option<String>,
    pub error_code: Option<String>,
    pub cancel_requested: bool,
    pub recovery_started_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub finished_at: Option<String>,
}

/// 套件应用入口记录。
#[derive(Debug, Serialize, Deserialize, FromRow, Clone)]
#[serde(rename_all = "camelCase")]
pub struct SuiteAppEntryRecord {
    pub app_id: String,
    pub suite_instance_id: String,
    pub node_id: String,
    pub app_entry_id: String,
    pub title: String,
    pub icon: String,
    pub entry_type: String,
    pub entry_target: String,
    pub default_width: i64,
    pub default_height: i64,
    pub min_width: i64,
    pub min_height: i64,
    pub sort_order: i64,
    pub enabled: i64,
}

/// 通道开关对全部节点生效，首次启动的空配置表按正式通道处理。
pub async fn test_channel_enabled(
    db: impl sqlx::Executor<'_, Database = sqlx::Sqlite>,
) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT COALESCE((SELECT suite_test_channel FROM system_config WHERE id=1), 0)",
    )
    .fetch_one(db)
    .await
}

/// 本地库保留所有包；普通目录只展示本通道的版本及当前节点绑定的包。
pub async fn list_catalog(
    pool: &DbPool,
    locale: Option<&str>,
    node_id: Option<&str>,
    library: bool,
) -> sqlx::Result<SuiteListResponse> {
    let index = if online::enabled(pool).await? {
        Some(online::cached(pool).await?)
    } else {
        None
    };
    catalog_with_index(pool, locale, node_id, library, index).await
}

/// 先合并官方包与同版本本地包，再按目标节点筛选。纯本地套件及版本库保留多版本管理。
async fn catalog_with_index(
    pool: &DbPool,
    locale: Option<&str>,
    node_id: Option<&str>,
    library: bool,
    index: Option<(Vec<online::Group>, Option<i64>)>,
) -> sqlx::Result<SuiteListResponse> {
    let test_channel = test_channel_enabled(pool).await?;
    let mut hidden_suite_ids = HashSet::new();
    let mut hidden_prereleases = 0;
    let mut catalog_rows = sqlx::query_as::<_, SuiteCatalogRow>(
        r#"
        SELECT package_id, suite_id, CASE WHEN ?1 THEN length(CAST(package_json AS BLOB)) ELSE 0 END AS size_bytes,
               version,
               manifest_json,
               status,
               checksum,
               created_at,
               updated_at
        FROM suite_packages
        ORDER BY created_at DESC, package_id DESC
        "#,
    )
    .bind(library)
    .fetch_all(pool)
    .await?;
    let online_enabled = index.is_some();
    let mut channels = HashMap::new();
    let mut refreshed_at = None;
    let mut conflicts = HashMap::new();
    if let Some((groups, at)) = index {
        refreshed_at = at;
        for group in groups {
            if !library {
                channels.insert(group.suite_id, LatestChannels::default());
            }
            for release in group.versions {
                let meta = &release.manifest.metadata;
                // 同版本不同摘要不得静默复用。保留本地记录用于查看占用和手动处理。
                if let Some(local) = catalog_rows
                    .iter()
                    .find(|row| row.suite_id == meta.suite_id && row.version == meta.version)
                {
                    if local.checksum != release.sha256 {
                        conflicts.insert(local.package_id.clone(), release.sha256);
                    }
                    continue;
                }
                if library {
                    continue;
                }
                catalog_rows.push(SuiteCatalogRow {
                    package_id: format!("online:{}", release.sha256),
                    size_bytes: release.size_bytes,
                    suite_id: meta.suite_id.clone(),
                    version: meta.version.clone(),
                    manifest_json: serde_json::to_string(&release.manifest)
                        .map_err(|e| sqlx::Error::Encode(Box::new(e)))?,
                    status: "available".into(),
                    checksum: release.sha256,
                    created_at: release.published_at.clone(),
                    updated_at: release.published_at,
                    online_icon: Some(group.icon.clone()),
                });
            }
        }
    }
    // name/summary 需要根据请求语言从 manifest_json 解析，不能直接使用表中的默认文案。
    let mut occupants = HashMap::<String, Vec<String>>::new();
    for (id, node) in sqlx::query_as::<_, (String, String)>(
        "SELECT package_id,node_id FROM suite_instances ORDER BY node_id",
    )
    .fetch_all(pool)
    .await?
    {
        occupants.entry(id).or_default().push(node);
    }
    let instances = if let Some(node_id) = node_id {
        sqlx::query_as::<_, SuiteInstanceSummary>(
            r#"
            SELECT instance_id, package_id,
                   suite_id,
                   version,
                   platform_contract_version,
                   node_id,
                   compose_project_name,
                   status,
                   last_error,
                   created_at,
                   updated_at
            FROM suite_instances
            WHERE node_id = ?1
            ORDER BY updated_at DESC, instance_id ASC
            "#,
        )
        .bind(node_id)
        .fetch_all(pool)
        .await?
    } else {
        sqlx::query_as::<_, SuiteInstanceSummary>(
            r#"
            SELECT instance_id, package_id,
                   suite_id,
                   version,
                   platform_contract_version,
                   node_id,
                   compose_project_name,
                   status,
                   last_error,
                   created_at,
                   updated_at
            FROM suite_instances
            ORDER BY updated_at DESC, instance_id ASC
            "#,
        )
        .fetch_all(pool)
        .await?
    };

    let mut rows = catalog_rows
        .into_iter()
        .map(|row| (semver::Version::parse(&row.version).ok(), row))
        .collect::<Vec<_>>();
    // 稳定排序保留查询给出的同优先级顺序，构建元数据不参与版本比较。
    rows.sort_by(|(a, _), (b, _)| match (a, b) {
        (Some(a), Some(b)) => b.cmp_precedence(a),
        _ => b.is_some().cmp(&a.is_some()),
    });
    let mut catalog: Vec<SuiteCatalogItem> = Vec::new();
    let mut indices = HashMap::<String, usize>::new();
    let contracts = crate::services::upgrades::current_supported_suite_contract_versions()
        .map_err(|err| sqlx::Error::Protocol(err.to_string()))?;
    let platform =
        semver::Version::parse(env!("CARGO_PKG_VERSION")).expect("Cargo package version");
    for (version, row) in rows {
        let prerelease = version.as_ref().is_some_and(|v| !v.pre.is_empty());
        let visible = version.is_some() && (!prerelease || test_channel);
        let installed = instances.iter().find(|item| item.suite_id == row.suite_id);
        let bound = installed.is_some_and(|i| i.package_id == row.package_id);
        let upgradeable = installed
            .and_then(|i| semver::Version::parse(&i.version).ok())
            .zip(version.as_ref())
            .is_some_and(|(old, target)| veydeck_upgrade::suite::can_upgrade_suite(&old, target));
        // 当前实例仅用于管理。旧缓存、低版本和仅限新装的目标不能成为额外升级选项。
        let official = channels.get_mut(&row.suite_id);
        let online_catalog = official.is_some();
        if let Some(channel) = official
            && !bound
            && (!version.as_ref().is_some_and(|v| channel.take(v))
                || (installed.is_some() && !upgradeable))
        {
            continue;
        }
        if !visible && !library && !bound {
            if prerelease {
                hidden_prereleases += 1;
                hidden_suite_ids.insert(row.suite_id);
            }
            continue;
        }
        let manifest = serde_json::from_str::<SuiteManifest>(&row.manifest_json)
            .map_err(|err| sqlx::Error::Decode(Box::new(err)))?;
        let conflicting_checksum = conflicts.remove(&row.package_id);
        let installable = visible
            && !(online_catalog && bound)
            && conflicting_checksum.is_none()
            && row.status == "available"
            && contracts.contains(&manifest.compatibility.platform_contract_version)
            && semver::Version::parse(&manifest.metadata.min_veydeck_version)
                .is_ok_and(|min| platform.cmp_precedence(&min).is_ge());
        let package_id = row.package_id.clone();
        let size_bytes = row.size_bytes;
        let mut item = row.into_catalog_item(&manifest, locale);
        let node_ids = occupants.remove(&package_id).unwrap_or_default();
        let count = node_ids.len() as i64;
        let package = SuitePackageItem {
            conflicting_checksum,
            online: package_id.starts_with("online:"),
            upgradeable: installable && upgradeable,
            package_id: package_id.clone(),
            prerelease,
            installable,
            size_bytes,
            node_ids: if library { node_ids } else { Vec::new() },
            version: item.version.clone(),
            name: item.name.clone(),
            summary: item.summary.clone(),
            icon: item.icon.clone(),
            checksum: item.checksum.clone(),
            created_at: item.created_at.clone(),
            instance_count: count,
        };
        let index = *indices.entry(item.suite_id.clone()).or_insert_with(|| {
            catalog.push(item.clone());
            catalog.len() - 1
        });
        let group = &mut catalog[index];
        // 已安装实例优先推荐最高可升级版本，避免更高的仅限新装版本遮住合法目标。
        if installable
            && (group.recommended_package_id.is_none()
                || (!group.has_update && package.upgradeable))
        {
            item.recommended_package_id = Some(package_id);
            item.has_update = package.upgradeable;
            item.versions = std::mem::take(&mut group.versions);
            item.instance_count = group.instance_count;
            *group = item;
        }
        group.instance_count += count;
        group.versions.push(package);
    }
    catalog.sort_by(|a, b| a.name.cmp(&b.name).then(a.suite_id.cmp(&b.suite_id)));
    Ok(SuiteListResponse {
        online_enabled,
        refreshed_at,
        catalog,
        instances,
        test_channel,
        hidden_prerelease_suites: hidden_suite_ids.len(),
        hidden_prereleases,
    })
}

#[derive(Debug, FromRow)]
struct SuiteCatalogRow {
    #[sqlx(skip)]
    online_icon: Option<String>,
    package_id: String,
    size_bytes: i64,
    suite_id: String,
    version: String,
    manifest_json: String,
    status: String,
    checksum: String,
    created_at: String,
    updated_at: String,
}

/// 安装和目录查询共用清单中的项目命名规则。
pub(crate) fn build_compose_project_name(slug: &str) -> String {
    format!("veydeck-{slug}")
}

impl SuiteCatalogRow {
    /// 根据请求语言生成版本条目，资源始终绑定不可变包。
    fn into_catalog_item(self, manifest: &SuiteManifest, locale: Option<&str>) -> SuiteCatalogItem {
        // 图标路径仍使用清单原始值，只有用户可见文案参与国际化覆盖。
        let metadata = manifest.localized_metadata(locale);
        SuiteCatalogItem {
            compose_project_name: build_compose_project_name(&manifest.metadata.slug),
            recommended_package_id: None,
            has_update: false,
            versions: Vec::new(),
            icon: self.online_icon.unwrap_or_else(|| {
                format!(
                    "/api/v1/suite-packages/{}/{}",
                    self.package_id, manifest.metadata.icon
                )
            }),
            suite_id: self.suite_id,
            version: self.version,
            name: metadata.name,
            summary: metadata.summary,
            status: self.status,
            checksum: self.checksum,
            created_at: self.created_at,
            updated_at: self.updated_at,
            category: manifest.metadata.category.clone(),
            instance_count: 0,
        }
    }
}

/// 解析后的套件展示文案。
#[derive(Debug, Clone)]
pub struct SuiteLocalizedMetadata {
    pub name: String,
    pub summary: String,
}

impl SuiteManifest {
    /// 按语言选择套件基础展示文案，缺失翻译时回退到默认字段。
    pub fn localized_metadata(&self, locale: Option<&str>) -> SuiteLocalizedMetadata {
        let override_value = self.resolve_locale_override(locale);
        SuiteLocalizedMetadata {
            name: override_value
                .and_then(|value| non_empty_string(&value.metadata.name))
                .unwrap_or_else(|| self.metadata.name.clone()),
            summary: override_value
                .and_then(|value| non_empty_string(&value.metadata.summary))
                .unwrap_or_else(|| self.metadata.summary.clone()),
        }
    }

    /// 按语言选择应用入口标题，缺失翻译时回退到入口默认标题。
    pub fn localized_app_entry_title(
        &self,
        entry: &SuiteAppEntryManifest,
        locale: Option<&str>,
    ) -> String {
        self.resolve_locale_override(locale)
            .and_then(|value| value.app_entries.get(&entry.id))
            .and_then(|value| non_empty_string(&value.title))
            .unwrap_or_else(|| entry.title.clone())
    }

    fn resolve_locale_override(&self, locale: Option<&str>) -> Option<&SuiteLocaleOverride> {
        let i18n = self.i18n.as_ref()?;
        let requested = locale
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(i18n.default_locale.as_str());
        // 依次匹配完整 locale、下划线归一化后的 locale，以及语言主标签。
        i18n.locales
            .get(requested)
            .or_else(|| i18n.locales.get(&requested.replace('_', "-")))
            .or_else(|| {
                requested
                    .split_once('-')
                    .and_then(|(language, _)| i18n.locales.get(language))
            })
    }
}

fn non_empty_string(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() {
        None
    } else {
        Some(value.to_string())
    }
}

/// 导入不可变版本包，同套件同版本一律拒绝重复上传。
pub async fn import_package(
    pool: &DbPool,
    manifest: &SuiteManifest,
    package: &SuitePackageSnapshot,
    checksum: &str,
) -> ApiResult<String> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let package_id = new_uuid_v7();
    sqlx::query("INSERT INTO suite_catalog (suite_id) VALUES (?) ON CONFLICT DO NOTHING")
        .bind(&manifest.metadata.suite_id)
        .execute(&mut *tx)
        .await?;
    let result = sqlx::query(
        "INSERT INTO suite_packages (package_id, suite_id, version, name, summary, manifest_json, package_json, checksum) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&package_id).bind(&manifest.metadata.suite_id).bind(&manifest.metadata.version)
    .bind(&manifest.metadata.name).bind(&manifest.metadata.summary)
    .bind(serde_json::to_string(manifest).map_err(|err| ApiError::internal(err.to_string()))?)
    .bind(serde_json::to_string(package).map_err(|err| ApiError::internal(err.to_string()))?)
    .bind(checksum).execute(&mut *tx).await;
    if let Err(err) = result {
        if err
            .as_database_error()
            .is_some_and(|err| err.is_unique_violation())
        {
            return Err(ApiError::conflict(
                ErrorCode::SuiteVersionAlreadyExists,
                "suite version already exists",
            ));
        }
        return Err(err.into());
    }
    tx.commit().await?;
    Ok(package_id)
}

/// 读取套件 manifest 与包快照。
pub async fn fetch_package_payload(
    pool: &DbPool,
    package_id: &str,
) -> sqlx::Result<Option<(SuiteManifest, SuitePackageSnapshot)>> {
    let row = sqlx::query_as::<_, (String, String)>(
        "SELECT manifest_json, package_json FROM suite_packages WHERE package_id = ?1",
    )
    .bind(package_id)
    .fetch_optional(pool)
    .await?;

    let Some((manifest_json, package_json)) = row else {
        return Ok(None);
    };
    let manifest = serde_json::from_str::<SuiteManifest>(&manifest_json)
        .map_err(|err| sqlx::Error::Decode(Box::new(err)))?;
    let package = serde_json::from_str::<SuitePackageSnapshot>(&package_json)
        .map_err(|err| sqlx::Error::Decode(Box::new(err)))?;
    Ok(Some((manifest, package)))
}

/// 阻止删除版本包的实例或安装任务。
#[derive(Debug, Serialize, Deserialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct SuitePackageOccupant {
    pub package_id: String,
    pub version: String,
    pub node_id: String,
    pub instance_id: String,
    pub task_id: Option<String>,
}

/// 在写事务中检查占用并删除版本包；存在占用时返回完整阻塞列表。
pub async fn delete_packages(
    pool: &DbPool,
    suite_id: &str,
    package_id: Option<&str>,
) -> ApiResult<Vec<SuitePackageOccupant>> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let occupants = sqlx::query_as::<_, SuitePackageOccupant>(
        "SELECT package_id, version, node_id, instance_id, NULL AS task_id FROM suite_instances
         WHERE suite_id = ?1 AND (?2 IS NULL OR package_id = ?2)
         UNION ALL
         SELECT p.package_id, p.version, i.node_id, i.instance_id, NULL FROM suite_upgrades u
         JOIN suite_instances i ON i.instance_id=u.instance_id JOIN suite_packages p ON p.package_id=u.target_id
         WHERE p.suite_id=?1 AND (?2 IS NULL OR p.package_id=?2)
         UNION ALL
         SELECT package_id, version, node_id, instance_id, task_id FROM suite_install_tasks
         WHERE suite_id = ?1 AND (?2 IS NULL OR package_id = ?2) AND is_finished = 0",
    )
    .bind(suite_id)
    .bind(package_id)
    .fetch_all(&mut *tx)
    .await?;
    if !occupants.is_empty() {
        return Ok(occupants);
    }
    let result = sqlx::query(
        "DELETE FROM suite_packages WHERE suite_id = ?1 AND (?2 IS NULL OR package_id = ?2)",
    )
    .bind(suite_id)
    .bind(package_id)
    .execute(&mut *tx)
    .await?;
    if result.rows_affected() == 0 {
        return Err(ApiError::NotFound);
    }
    {
        sqlx::query("DELETE FROM suite_catalog WHERE suite_id = ? AND NOT EXISTS (SELECT 1 FROM suite_packages WHERE suite_id = ?1)")
            .bind(suite_id).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(occupants)
}

/// 原子预留节点实例和安装任务，防止删包与并发安装穿透检查。
pub async fn reserve_installation(
    pool: &DbPool,
    instance: &SuiteInstanceSummary,
    task: &SuiteInstallTaskRecord,
) -> ApiResult<()> {
    if instance.package_id != task.package_id
        || instance.instance_id != task.instance_id
        || instance.suite_id != task.suite_id
        || instance.version != task.version
        || instance.node_id != task.node_id
        || task.is_finished
    {
        return Err(ApiError::validation(
            "installation task does not match instance",
        ));
    }
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    crate::api::suites::online::ensure_consistent_package(&mut tx, &task.package_id).await?;
    let version = semver::Version::parse(&task.version)
        .map_err(|_| ApiError::validation("invalid suite version"))?;
    if !version.pre.is_empty() && !test_channel_enabled(&mut *tx).await? {
        return Err(ApiError::validation(
            "suite prerelease requires the test channel",
        ));
    }
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM suite_packages WHERE package_id = ? AND suite_id = ? AND version = ? AND checksum = ? AND status = 'available')",
    ).bind(&task.package_id).bind(&task.suite_id).bind(&task.version).bind(&task.checksum)
        .fetch_one(&mut *tx).await?;
    if !exists {
        return Err(ApiError::NotFound);
    }
    if let Err(err) = insert_instance(&mut *tx, instance).await {
        if err
            .as_database_error()
            .is_some_and(|err| err.is_unique_violation())
        {
            return Err(ApiError::conflict(
                ErrorCode::SuiteAlreadyInstalled,
                "suite already installed on node",
            ));
        }
        return Err(err.into());
    }
    if let Err(err) = insert_install_task(&mut *tx, task).await {
        if err
            .as_database_error()
            .is_some_and(|err| err.is_unique_violation())
        {
            return Err(ApiError::conflict(
                ErrorCode::SuiteOperationBusy,
                "suite installation is already active",
            ));
        }
        return Err(err.into());
    }
    tx.commit().await?;
    Ok(())
}

/// 创建套件实例记录。
pub async fn insert_instance<'e>(
    pool: impl sqlx::Executor<'e, Database = sqlx::Sqlite>,
    instance: &SuiteInstanceSummary,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"
        INSERT INTO suite_instances (
            instance_id, suite_id, version, platform_contract_version, node_id,
            compose_project_name, status, last_error, package_id
        )
        VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
        "#,
    )
    .bind(&instance.instance_id)
    .bind(&instance.suite_id)
    .bind(&instance.version)
    .bind(instance.platform_contract_version)
    .bind(&instance.node_id)
    .bind(&instance.compose_project_name)
    .bind(&instance.status)
    .bind(&instance.last_error)
    .bind(&instance.package_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// 读取套件实例。
pub async fn fetch_instance(
    pool: &DbPool,
    instance_id: &str,
) -> sqlx::Result<Option<SuiteInstanceSummary>> {
    sqlx::query_as::<_, SuiteInstanceSummary>(
        r#"
        SELECT instance_id, package_id,
               suite_id,
               version,
               platform_contract_version,
               node_id,
               compose_project_name,
               status,
               last_error,
               created_at,
               updated_at
        FROM suite_instances
        WHERE instance_id = ?1
        "#,
    )
    .bind(instance_id)
    .fetch_optional(pool)
    .await
}

/// 按套件 ID 和节点 ID 读取已安装实例。
pub async fn fetch_instance_by_suite_and_node(
    pool: &DbPool,
    suite_id: &str,
    node_id: &str,
) -> sqlx::Result<Option<SuiteInstanceSummary>> {
    sqlx::query_as::<_, SuiteInstanceSummary>(
        r#"
        SELECT instance_id, package_id,
               suite_id,
               version,
               platform_contract_version,
               node_id,
               compose_project_name,
               status,
               last_error,
               created_at,
               updated_at
        FROM suite_instances
        WHERE suite_id = ?1 AND node_id = ?2
        ORDER BY created_at ASC
        LIMIT 1
        "#,
    )
    .bind(suite_id)
    .bind(node_id)
    .fetch_optional(pool)
    .await
}

/// 更新实例状态。
pub async fn update_instance_status(
    pool: &DbPool,
    instance_id: &str,
    status: &str,
    last_error: Option<&str>,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"
        UPDATE suite_instances
           SET status = ?2,
               last_error = ?3
         WHERE instance_id = ?1 AND status != 'upgrading'
        "#,
    )
    .bind(instance_id)
    .bind(status)
    .bind(last_error)
    .execute(pool)
    .await?;
    Ok(())
}

/// 替换实例对应的应用入口。
pub async fn replace_instance_app_entries(
    pool: &DbPool,
    instance_id: &str,
    entries: &[SuiteAppEntryRecord],
) -> sqlx::Result<()> {
    let mut tx = pool.begin().await?;
    write_entries(&mut tx, instance_id, entries).await?;
    tx.commit().await
}

/// 升级时入口与实例版本必须在同一事务中生效。
pub(crate) async fn write_entries(
    tx: &mut sqlx::SqliteConnection,
    instance_id: &str,
    entries: &[SuiteAppEntryRecord],
) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM suite_app_entries WHERE suite_instance_id = ?1")
        .bind(instance_id)
        .execute(&mut *tx)
        .await?;

    for entry in entries {
        sqlx::query(
            r#"
            INSERT INTO suite_app_entries (
                app_id,
                suite_instance_id,
                node_id,
                app_entry_id,
                title,
                icon,
                entry_type,
                entry_target,
                default_width,
                default_height,
                min_width,
                min_height,
                sort_order,
                enabled
            )
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
            "#,
        )
        .bind(&entry.app_id)
        .bind(&entry.suite_instance_id)
        .bind(&entry.node_id)
        .bind(&entry.app_entry_id)
        .bind(&entry.title)
        .bind(&entry.icon)
        .bind(&entry.entry_type)
        .bind(&entry.entry_target)
        .bind(entry.default_width)
        .bind(entry.default_height)
        .bind(entry.min_width)
        .bind(entry.min_height)
        .bind(entry.sort_order)
        .bind(entry.enabled)
        .execute(&mut *tx)
        .await?;
    }

    Ok(())
}

/// 删除实例应用入口。
pub async fn delete_instance_app_entries(pool: &DbPool, instance_id: &str) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM suite_app_entries WHERE suite_instance_id = ?1")
        .bind(instance_id)
        .execute(pool)
        .await?;
    Ok(())
}

/// 删除套件实例。
pub async fn delete_instance(pool: &DbPool, instance_id: &str) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM suite_instances WHERE instance_id = ?1")
        .bind(instance_id)
        .execute(pool)
        .await?;
    Ok(())
}

/// 创建可恢复的套件安装任务。
pub async fn insert_install_task<'e>(
    pool: impl sqlx::Executor<'e, Database = sqlx::Sqlite>,
    task: &SuiteInstallTaskRecord,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"
        INSERT INTO suite_install_tasks (
            task_id, instance_id, suite_id, node_id, progress_percent, status,
            current_step, current_image, is_finished, error, cancel_requested, package_id, version, checksum, auto_enable
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
        "#,
    )
    .bind(&task.task_id)
    .bind(&task.instance_id)
    .bind(&task.suite_id)
    .bind(&task.node_id)
    .bind(task.progress_percent)
    .bind(&task.status)
    .bind(&task.current_step)
    .bind(&task.current_image)
    .bind(task.is_finished)
    .bind(&task.error)
    .bind(task.cancel_requested)
    .bind(&task.package_id).bind(&task.version).bind(&task.checksum).bind(task.auto_enable)
    .execute(pool)
    .await?;
    Ok(())
}

/// 读取单个套件安装任务。
pub async fn fetch_install_task(
    pool: &DbPool,
    task_id: &str,
) -> sqlx::Result<Option<SuiteInstallTaskRecord>> {
    sqlx::query_as::<_, SuiteInstallTaskRecord>(
        "SELECT * FROM suite_install_tasks WHERE task_id = ?1",
    )
    .bind(task_id)
    .fetch_optional(pool)
    .await
}

/// 查询节点上的套件安装任务。
pub async fn list_install_tasks(
    pool: &DbPool,
    node_id: Option<&str>,
    active_only: bool,
) -> sqlx::Result<Vec<SuiteInstallTaskRecord>> {
    sqlx::query_as::<_, SuiteInstallTaskRecord>(
        r#"
        SELECT * FROM suite_install_tasks
        WHERE (?1 IS NULL OR node_id = ?1)
          AND (?2 = 0 OR is_finished = 0)
        ORDER BY updated_at DESC, task_id ASC
        "#,
    )
    .bind(node_id)
    .bind(active_only)
    .fetch_all(pool)
    .await
}

/// 标记安装任务正在取消并返回最新记录。
pub async fn mark_install_task_canceling(
    pool: &DbPool,
    task_id: &str,
) -> sqlx::Result<Option<SuiteInstallTaskRecord>> {
    sqlx::query(
        r#"
        UPDATE suite_install_tasks
        SET cancel_requested = 1,
            status = CASE WHEN is_finished = 0 THEN 'canceling' ELSE status END,
            current_step = CASE WHEN is_finished = 0 THEN 'canceling' ELSE current_step END,
            updated_at = (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
        WHERE task_id = ?1 AND is_finished = 0 AND current_step != 'enabling'
        "#,
    )
    .bind(task_id)
    .execute(pool)
    .await?;
    fetch_install_task(pool, task_id).await
}

/// 判断安装任务是否收到取消请求。
pub async fn install_task_cancel_requested(pool: &DbPool, task_id: &str) -> sqlx::Result<bool> {
    Ok(sqlx::query_scalar::<_, bool>(
        "SELECT cancel_requested FROM suite_install_tasks WHERE task_id = ?1",
    )
    .bind(task_id)
    .fetch_optional(pool)
    .await?
    .unwrap_or(false))
}

/// 记录安装任务首次无法从 Agent 恢复的时间。
pub async fn mark_install_task_recovery_pending(
    pool: &DbPool,
    task_id: &str,
) -> sqlx::Result<Option<SuiteInstallTaskRecord>> {
    sqlx::query(
        r#"
        UPDATE suite_install_tasks
        SET recovery_started_at = COALESCE(
                recovery_started_at,
                (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
            )
        WHERE task_id = ?1 AND is_finished = 0
        "#,
    )
    .bind(task_id)
    .execute(pool)
    .await?;
    fetch_install_task(pool, task_id).await
}

/// 更新安装任务进度并保持百分比单调递增。
#[allow(clippy::too_many_arguments)]
pub async fn update_install_task(
    pool: &DbPool,
    task_id: &str,
    progress_percent: u32,
    status: &str,
    current_step: &str,
    current_image: Option<String>,
    is_finished: bool,
    error: Option<String>,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"
        UPDATE suite_install_tasks
        SET progress_percent = MAX(progress_percent, ?2),
            status = ?3,
            current_step = ?4,
            current_image = ?5,
            is_finished = ?6,
            error = ?7,
            recovery_started_at = NULL,
            cancel_requested = CASE WHEN ?6 = 1 THEN 0 ELSE cancel_requested END,
            updated_at = (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
            finished_at = CASE WHEN ?6 = 1
                THEN COALESCE(finished_at, (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')))
                ELSE NULL END
        WHERE task_id = ?1 AND is_finished = 0
        "#,
    )
    .bind(task_id)
    .bind(progress_percent.min(100))
    .bind(status)
    .bind(current_step)
    .bind(current_image)
    .bind(is_finished)
    .bind(error)
    .execute(pool)
    .await?;
    Ok(())
}

/// 原子记录安装失败的状态、公开消息和业务错误码。
pub async fn fail_install_task(
    pool: &DbPool,
    task_id: &str,
    error: &str,
    error_code: Option<&str>,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE suite_install_tasks SET status = 'failed', current_step = 'failed',
         progress_percent = 100, is_finished = 1, error = ?2, error_code = ?3,
         cancel_requested = 0, recovery_started_at = NULL,
         updated_at = (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
         finished_at = COALESCE(finished_at, (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')))
         WHERE task_id = ?1",
    )
    .bind(task_id)
    .bind(error)
    .bind(error_code)
    .execute(pool)
    .await?;
    Ok(())
}

fn default_width() -> i64 {
    1024
}

fn default_height() -> i64 {
    720
}

fn default_min_width() -> i64 {
    860
}

fn default_min_height() -> i64 {
    560
}

#[cfg(test)]
mod install_task_tests {
    use super::*;
    use crate::test_support::setup_test_db;

    fn task(task_id: &str, suite_id: &str) -> SuiteInstallTaskRecord {
        SuiteInstallTaskRecord {
            auto_enable: false,
            package_id: format!("package-{suite_id}"),
            version: "1.0.0".to_string(),
            checksum: "checksum".to_string(),
            task_id: task_id.to_string(),
            instance_id: format!("instance-{task_id}"),
            suite_id: suite_id.to_string(),
            node_id: "local".to_string(),
            progress_percent: 1,
            status: "queued".to_string(),
            current_step: "queued".to_string(),
            current_image: None,
            is_finished: false,
            error: None,
            error_code: None,
            cancel_requested: false,
            recovery_started_at: None,
            created_at: String::new(),
            updated_at: String::new(),
            finished_at: None,
        }
    }

    /// 安装失败提示与错误码在数据库重新打开后仍能恢复。
    #[tokio::test]
    async fn installation_failure_code_survives_database_reopen() {
        let path =
            std::env::temp_dir().join(format!("veydeck-suite-error-{}.db", uuid::Uuid::now_v7()));
        let options = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(&path)
            .create_if_missing(true);
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options.clone())
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&pool).await.unwrap();
        insert_install_task(&pool, &task("failed-task", "suite-1"))
            .await
            .unwrap();
        fail_install_task(
            &pool,
            "failed-task",
            "Adopt retained data and install again.",
            Some("SUITE_RETAINED_DATA_REQUIRES_ADOPTION"),
        )
        .await
        .unwrap();
        pool.close().await;
        let reopened = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .unwrap();
        let task = fetch_install_task(&reopened, "failed-task")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(task.package_id, "package-suite-1");
        assert_eq!(task.version, "1.0.0");
        assert_eq!(task.checksum, "checksum");
        assert_eq!(task.status, "failed");
        assert!(task.is_finished);
        assert_eq!(
            task.error.as_deref(),
            Some("Adopt retained data and install again.")
        );
        assert_eq!(
            task.error_code.as_deref(),
            Some("SUITE_RETAINED_DATA_REQUIRES_ADOPTION")
        );
        assert!(
            list_install_tasks(&reopened, None, true)
                .await
                .unwrap()
                .is_empty()
        );
        let json = serde_json::to_value(&task).unwrap();
        assert_eq!(json["errorCode"], "SUITE_RETAINED_DATA_REQUIRES_ADOPTION");
        reopened.close().await;
        std::fs::remove_file(path).unwrap();
    }

    #[tokio::test]
    async fn persists_monotonic_install_progress_and_active_filter() {
        let pool = setup_test_db().await;
        insert_install_task(&pool, &task("task-1", "suite-1"))
            .await
            .unwrap();
        update_install_task(
            &pool,
            "task-1",
            40,
            "running",
            "start_services",
            None,
            false,
            None,
        )
        .await
        .unwrap();
        update_install_task(&pool, "task-1", 20, "running", "prepare", None, false, None)
            .await
            .unwrap();
        assert_eq!(
            fetch_install_task(&pool, "task-1")
                .await
                .unwrap()
                .unwrap()
                .progress_percent,
            40
        );
        assert_eq!(
            list_install_tasks(&pool, Some("local"), true)
                .await
                .unwrap()
                .len(),
            1
        );

        update_install_task(
            &pool,
            "task-1",
            100,
            "success",
            "completed",
            None,
            true,
            None,
        )
        .await
        .unwrap();
        assert!(
            list_install_tasks(&pool, Some("local"), true)
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn rejects_duplicate_active_task_for_suite_and_node() {
        let pool = setup_test_db().await;
        insert_install_task(&pool, &task("task-1", "suite-1"))
            .await
            .unwrap();
        let error = insert_install_task(&pool, &task("task-2", "suite-1"))
            .await
            .unwrap_err();
        assert!(matches!(error, sqlx::Error::Database(_)));
    }

    #[tokio::test]
    async fn records_recovery_window_once_and_clears_it_after_progress() {
        let pool = setup_test_db().await;
        insert_install_task(&pool, &task("task-recovery", "suite-recovery"))
            .await
            .unwrap();

        let pending = mark_install_task_recovery_pending(&pool, "task-recovery")
            .await
            .unwrap()
            .unwrap();
        assert!(pending.recovery_started_at.is_some());

        update_install_task(
            &pool,
            "task-recovery",
            20,
            "running",
            "pulling",
            None,
            false,
            None,
        )
        .await
        .unwrap();
        let recovered = fetch_install_task(&pool, "task-recovery")
            .await
            .unwrap()
            .unwrap();
        assert!(recovered.recovery_started_at.is_none());
    }

    #[tokio::test]
    async fn catalog_counts_instances_across_all_nodes() {
        let pool = setup_test_db().await;
        let manifest = serde_json::json!({
            "kind": "Suite",
            "metadata": {
                "suiteId": "suite-count",
                "slug": "suite-count",
                "version": "1.0.0",
                "name": "Suite Count",
                "icon": "icon.png",
                "minVeydeckVersion": "0.1.0-alpha.1"
            },
            "compatibility": { "platformContractVersion": 1 },
            "runtime": { "type": "compose", "composeFile": "compose.yaml" }
        });
        sqlx::query("INSERT INTO suite_catalog (suite_id) VALUES ('suite-count')")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(
            r#"
            INSERT INTO suite_packages (
                package_id, suite_id, version, name, manifest_json, package_json, checksum
            ) VALUES ('package-count', 'suite-count', '1.0.0', 'Suite Count', ?1, '{}', 'checksum')
            "#,
        )
        .bind(manifest.to_string())
        .execute(&pool)
        .await
        .unwrap();
        for node_id in ["local", "node-2"] {
            insert_instance(
                &pool,
                &SuiteInstanceSummary {
                    package_id: "package-count".to_string(),
                    instance_id: format!("instance-{node_id}"),
                    suite_id: "suite-count".to_string(),
                    version: "1.0.0".to_string(),
                    platform_contract_version: 1,
                    node_id: node_id.to_string(),
                    compose_project_name: format!("suite-count-{node_id}"),
                    status: "installed".to_string(),
                    last_error: None,
                    created_at: String::new(),
                    updated_at: String::new(),
                },
            )
            .await
            .unwrap();
        }

        let result = list_catalog(&pool, Some("zh-CN"), Some("local"), false)
            .await
            .unwrap();
        assert_eq!(result.instances.len(), 1);
        assert_eq!(result.catalog[0].instance_count, 2);
    }
}

#[cfg(test)]
#[path = "suite_versions_tests.rs"]
mod version_tests;
