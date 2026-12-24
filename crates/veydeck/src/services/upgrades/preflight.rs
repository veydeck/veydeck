//! 统一预检范围，按平台复用一次制品检查，启动时重新核对持久化目标。
use super::*;
use std::collections::BTreeMap;

/// 记录预检时实际选中的节点，避免创建时再次展开变化后的集群。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeCheck {
    pub(super) node_id: String,
    name: String,
    pub(super) target_triple: Option<String>,
    pub(super) online: bool,
    #[serde(skip)]
    pub(super) version: Option<String>,
}

/// 阻断信息按平台归组，供管理员一次补齐所缺制品。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub(super) nodes: Vec<NodeCheck>,
    pub(super) blockers: Vec<String>,
    compatibility: Option<SuiteCompatibilityReport>,
    current_version: &'static str,
    target_version: String,
}

impl Report {
    /// 任何阻断条件都须在创建或启动计划前返回。
    pub(super) fn require_ready(&self) -> ApiResult<()> {
        if self.blockers.is_empty() {
            Ok(())
        } else {
            Err(ApiError::BadRequest(self.blockers.join("；")))
        }
    }

    /// 快照用于防止草稿审批后平台或目标范围发生变化。
    pub(super) fn platforms(&self) -> BTreeMap<&str, Option<&str>> {
        self.nodes
            .iter()
            .map(|n| (n.node_id.as_str(), n.target_triple.as_deref()))
            .collect()
    }
}

/// 管理 API 的检查与创建走同一路径，不会写入计划或修改套件。
pub async fn preflight_plan(
    pool: &DbPool,
    payload: &UpgradePlanCreatePayload,
) -> ApiResult<Report> {
    let _guard = RELEASE_ARTIFACT_LOCK.lock().await;
    let mut report = check(pool, payload, prepare_platform).await?;
    let busy:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM upgrade_plans WHERE status='running') OR EXISTS(SELECT 1 FROM upgrade_targets WHERE status='running')").fetch_one(pool).await?;
    if busy {
        report.blockers.push("已有升级计划正在执行".into());
    }
    Ok(report)
}

/// 调度测试可注入独立制品存储，注册信息和计划约束始终从数据库读取。
pub(super) async fn check(
    pool: &DbPool,
    payload: &UpgradePlanCreatePayload,
    prepare: impl AsyncFn(&DbPool, &str, &str) -> ApiResult<UpgradeReleaseRecord>,
) -> ApiResult<Report> {
    let version = normalize_version(&payload.target_version)?;
    let current = env!("CARGO_PKG_VERSION");
    let cluster = validate_plan_scope(
        &payload.component,
        payload.node_ids.as_deref(),
        &Version::parse(&version).map_err(|e| ApiError::BadRequest(e.to_string()))?,
        &Version::parse(current).expect("Cargo SemVer"),
    )?;
    let mut report = Report {
        nodes: Vec::new(),
        blockers: Vec::new(),
        compatibility: None,
        current_version: current,
        target_version: version.clone(),
    };
    let ids = payload.node_ids.as_deref().unwrap_or_default();
    let mut platforms = BTreeMap::<String, Vec<String>>::new();
    for node in list_nodes(pool).await? {
        if matches!(node.status.as_str(), "draft" | "retired")
            || (!cluster && !ids.contains(&node.node_id))
        {
            continue;
        }
        let online = node.node_id == "local"
            || get_active_session_by_node_id(pool, &node.node_id)
                .await?
                .is_some();
        if !online && !payload.include_offline.unwrap_or(true) {
            continue;
        }
        let platform = match node_target_triple(pool, &node.node_id).await {
            Ok(platform) => {
                platforms
                    .entry(platform.clone())
                    .or_default()
                    .push(node.name.clone());
                Some(platform)
            }
            Err(err) => {
                report.blockers.push(format!("{} · {err}", node.name));
                None
            }
        };
        let version = serde_json::from_str::<serde_json::Value>(&node.metadata)
            .ok()
            .and_then(|v| v.pointer("/resource/version")?.as_str().map(str::to_owned));
        report.nodes.push(NodeCheck {
            node_id: node.node_id,
            name: node.name,
            online,
            target_triple: platform,
            version,
        });
    }
    if cluster && !report.nodes.iter().any(|n| n.node_id == "local") {
        report.blockers.push("缺少本地节点".into());
    }
    for id in ids {
        if !report.nodes.iter().any(|n| &n.node_id == id) {
            report.blockers.push(format!("节点 {id} 不可用"));
        }
    }
    for (platform, names) in platforms {
        if let Err(err) = prepare(pool, &version, &platform).await {
            report
                .blockers
                .push(format!("{platform} · {} · {err}", names.join("、")));
        }
    }
    if report.blockers.is_empty() {
        let suite = check_compatibility_locked(
            pool,
            &version,
            SuiteCompatibilityCheckPayload {
                node_ids: Some(report.nodes.iter().map(|n| n.node_id.clone()).collect()),
            },
        )
        .await?;
        for item in suite
            .instances
            .iter()
            .filter(|i| i.status == "incompatible")
        {
            report.blockers.push(format!(
                "{} · {} · {}",
                item.node_name, item.suite_name, item.reason
            ));
        }
        report.compatibility = Some(suite);
    }
    Ok(report)
}
