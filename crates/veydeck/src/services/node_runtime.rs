//! 节点运行时服务：处理 enrollment、register、heartbeat 与 deregister。

use crate::models::node_enrollments::{get_enrollment_by_token_hash, mark_enrollment_used};
use crate::models::node_identities::{
    NodeIdentityRecord, get_identity_by_agent_id, upsert_node_identity,
};
use crate::models::node_sessions::{
    NodeSessionRecord, close_active_sessions, close_session_by_id, get_active_session_by_agent_id,
    get_active_session_by_node_id, get_session_by_id, insert_node_session,
    refresh_session_lease_with_sequence,
};
use crate::models::nodes::get_node_by_id;
use crate::services::node_state_machine::{transition_to_conflict, transition_to_online};
use crate::state::DbPool;
use crate::types::{ApiError, new_uuid_v7};
use chrono::{Duration, Utc};
use ring::digest;
use veydeck_contracts::types::HostSystemSummary;

/// runtime 默认租约 TTL。
pub const DEFAULT_LEASE_TTL_SECONDS: i64 = 30;
/// runtime 默认心跳间隔。
pub const DEFAULT_HEARTBEAT_INTERVAL_SECONDS: i64 = 10;

/// 创建开发期内置的本地节点和 Agent 身份，使其进入统一 runtime session。
pub async fn ensure_local_runtime_identity(pool: &DbPool) -> Result<(), ApiError> {
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        r#"
        INSERT OR IGNORE INTO nodes (
            node_id, name, normalized_name, group_name, status, desired_role,
            schedulable, metadata, created_at, updated_at
        ) VALUES ('local', 'Local Node', 'local-node', 'default', 'registered',
                  'agent', 1, '{"systemManaged":true}', ?, ?)
        "#,
    )
    .bind(&now)
    .bind(&now)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"
        INSERT OR IGNORE INTO node_identities (
            identity_id, node_id, agent_id, certificate_fingerprint,
            certificate_status, public_key_algorithm, certificate_issued_at,
            created_at, updated_at
        ) VALUES (?, 'local', 'local', 'local-runtime-agent',
                  'active', 'ed25519', ?, ?, ?)
        "#,
    )
    .bind(new_uuid_v7())
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(pool)
    .await?;
    Ok(())
}

/// enrollment 成功结果。
#[derive(Debug, Clone)]
pub struct RuntimeEnrollResult {
    pub node_id: String,
    pub agent_id: String,
    pub session_id: String,
    pub lease_id: String,
}

/// register 成功结果。
#[derive(Debug, Clone)]
pub struct RuntimeRegisterResult {
    pub node_id: String,
    pub agent_id: String,
    pub session_id: String,
    pub lease_id: String,
    pub session_replaced: bool,
}

/// heartbeat 处理结果。
#[derive(Debug, Clone)]
pub struct RuntimeHeartbeatResult {
    pub lease_id: String,
    pub sequence_ignored: bool,
}

/// rotate-certificate 处理结果。
#[derive(Debug, Clone)]
pub struct RuntimeRotateCertificateResult {
    pub agent_id: String,
    pub old_certificate_retire_after: String,
}

fn token_hash(token: &str) -> String {
    let digest = digest::digest(&digest::SHA256, token.as_bytes());
    hex::encode(digest.as_ref())
}

fn fingerprint_from_payload(agent_id: &str, csr_pem: Option<&str>) -> String {
    let seed = format!("{agent_id}:{}", csr_pem.unwrap_or_default());
    let digest = digest::digest(&digest::SHA256, seed.as_bytes());
    format!("SHA256:{}", hex::encode(digest.as_ref()))
}

fn new_session(node_id: &str, agent_id: &str) -> NodeSessionRecord {
    let now = Utc::now();
    NodeSessionRecord {
        session_id: new_uuid_v7(),
        node_id: node_id.to_string(),
        agent_id: agent_id.to_string(),
        lease_id: new_uuid_v7(),
        server_name: None,
        registered_at: now.to_rfc3339(),
        lease_expires_at: (now + Duration::seconds(DEFAULT_LEASE_TTL_SECONDS)).to_rfc3339(),
        last_heartbeat_at: Some(now.to_rfc3339()),
        heartbeat_sequence: 0,
        last_seen_at: Some(now.to_rfc3339()),
        status: "active".to_string(),
        close_reason: None,
        closed_at: None,
        created_at: now.to_rfc3339(),
        updated_at: now.to_rfc3339(),
    }
}

/// 注册未完成时关闭本次会话，避免遗留没有命令凭据的活跃租约。
async fn activate_session(
    pool: &DbPool,
    session: &NodeSessionRecord,
    first_registration: bool,
    platform: &str,
    resource: Option<HostSystemSummary>,
) -> sqlx::Result<()> {
    if let Err(error) =
        mark_node_online(pool, session, first_registration, platform, resource).await
    {
        close_session_by_id(pool, &session.session_id, "registration_failed", "closed").await?;
        return Err(error);
    }
    Ok(())
}

/// 原子合并资源字段，避免覆盖节点的其他元数据。新会话不沿用旧版本信息，
/// 同一会话偶发采样失败则保留最近一次有效快照。
async fn record_node_report(
    pool: &DbPool,
    session: &NodeSessionRecord,
    sequence: i64,
    platform: Option<&str>,
    registered_at: Option<&str>,
    resource: Option<HostSystemSummary>,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"
        UPDATE nodes SET
            upgrade_platform = COALESCE(?1, upgrade_platform),
            registered_at = COALESCE(?2, registered_at),
            last_seen_at = ?3,
            metadata = CASE
                WHEN ?4 IS NULL AND ?5 > 0 THEN metadata
                WHEN NOT json_valid(metadata) OR json_type(metadata) != 'object'
                    THEN CASE WHEN ?4 IS NULL THEN '{}' ELSE json_object('resource', json(?4)) END
                WHEN ?4 IS NULL THEN json_remove(metadata, '$.resource')
                ELSE json_set(metadata, '$.resource', json(?4))
            END
        WHERE node_id = ?6 AND EXISTS (
            SELECT 1 FROM node_sessions
            WHERE session_id = ?7 AND status = 'active' AND heartbeat_sequence = ?5
        )
        "#,
    )
    .bind(platform)
    .bind(registered_at)
    .bind(Utc::now().to_rfc3339())
    .bind(resource.map(sqlx::types::Json))
    .bind(sequence)
    .bind(&session.node_id)
    .bind(&session.session_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// 注册响应发出前写入首份资源信息，控制通道建立后即可直接查询。
async fn mark_node_online(
    pool: &DbPool,
    session: &NodeSessionRecord,
    update_registered_at: bool,
    platform: &str,
    resource: Option<HostSystemSummary>,
) -> sqlx::Result<()> {
    let node_id = session.node_id.as_str();
    let previous = get_node_by_id(pool, node_id).await?;
    transition_to_online(pool, node_id).await?;
    record_node_report(
        pool,
        session,
        0,
        Some(platform),
        update_registered_at.then_some(session.registered_at.as_str()),
        resource,
    )
    .await?;

    if previous
        .as_ref()
        .is_some_and(|node| node.status == "offline")
    {
        crate::services::logging::OperationEventBuilder::new(
            "system",
            "node_recovered",
            std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
        )
        .target_type("node")
        .target_id(node_id)
        .target_display_name(previous.as_ref().map_or(node_id, |node| node.name.as_str()))
        .set_success()
        .metadata(serde_json::json!({
            "nodeId": node_id,
            "nodeName": previous.as_ref().map(|node| node.name.as_str()),
        }))
        .finish(pool);
    }

    Ok(())
}

/// 旧会话退出与新会话注册可能交错，原子检查会话及状态，保留部署和退役结果。
pub async fn settle_node_after_session_loss(pool: &DbPool, node_id: &str) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE nodes SET status = 'offline'
         WHERE node_id = ? AND status IN ('registered', 'online', 'degraded')
         AND NOT EXISTS (SELECT 1 FROM node_sessions WHERE node_id = nodes.node_id AND status = 'active')",
    ).bind(node_id).execute(pool).await?;
    Ok(())
}

/// 首次 enrollment：校验 token、写 identity、创建活跃 session。
pub async fn enroll_node(
    pool: &DbPool,
    enrollment_token: &str,
    platform: &str,
    public_key_algorithm: &str,
    csr_pem: Option<&str>,
    resource: Option<HostSystemSummary>,
) -> Result<RuntimeEnrollResult, ApiError> {
    let platform = veydeck_upgrade::normalize_target_triple(platform)
        .map_err(|err| ApiError::BadRequest(err.to_string()))?;
    let token_hash = token_hash(enrollment_token);
    let enrollment = get_enrollment_by_token_hash(pool, &token_hash)
        .await?
        .ok_or_else(|| ApiError::BadRequest("invalid enrollment token".to_string()))?;
    if enrollment.token_status == "revoked" || enrollment.revoked_at.is_some() {
        return Err(ApiError::BadRequest(
            "enrollment token is revoked".to_string(),
        ));
    }
    let expires_at = chrono::DateTime::parse_from_rfc3339(&enrollment.expires_at)
        .map_err(|_| ApiError::BadRequest("invalid enrollment token expiry".to_string()))?
        .with_timezone(&Utc);
    if expires_at <= Utc::now() {
        return Err(ApiError::BadRequest(
            "enrollment token is expired".to_string(),
        ));
    }

    let node_id = enrollment.node_id.clone();
    let agent_id = node_id.clone();
    if enrollment.token_status != "issued" {
        return Err(ApiError::BadRequest(
            "enrollment token is not available".to_string(),
        ));
    }
    if get_active_session_by_node_id(pool, &node_id)
        .await?
        .is_some()
    {
        let _ = transition_to_conflict(pool, &node_id).await;
        return Err(ApiError::BadRequest(
            "runtime session conflict for enrollment".to_string(),
        ));
    }

    mark_enrollment_used(pool, &enrollment.enrollment_id).await?;
    let fingerprint = fingerprint_from_payload(&agent_id, csr_pem);
    upsert_node_identity(
        pool,
        &NodeIdentityRecord {
            identity_id: new_uuid_v7(),
            node_id: node_id.clone(),
            agent_id: agent_id.clone(),
            certificate_serial_number: None,
            certificate_fingerprint: fingerprint,
            certificate_status: "active".to_string(),
            public_key_algorithm: public_key_algorithm.to_string(),
            certificate_issued_at: Some(Utc::now().to_rfc3339()),
            certificate_expires_at: None,
            rotated_at: None,
            created_at: Utc::now().to_rfc3339(),
            updated_at: Utc::now().to_rfc3339(),
        },
    )
    .await?;

    let session = new_session(&node_id, &agent_id);
    insert_node_session(pool, &session).await?;

    activate_session(pool, &session, true, &platform, resource).await?;

    Ok(RuntimeEnrollResult {
        node_id,
        agent_id,
        session_id: session.session_id,
        lease_id: session.lease_id,
    })
}

/// 非首次 register：要求已有 identity，重建活跃 session。
pub async fn register_node(
    pool: &DbPool,
    agent_id: &str,
    platform: &str,
    resource: Option<HostSystemSummary>,
) -> Result<RuntimeRegisterResult, ApiError> {
    let platform = veydeck_upgrade::normalize_target_triple(platform)
        .map_err(|err| ApiError::BadRequest(err.to_string()))?;
    if agent_id == "local" && platform != veydeck_upgrade::current_target_triple() {
        return Err(ApiError::BadRequest("local Agent platform mismatch".into()));
    }
    let identity = get_identity_by_agent_id(pool, agent_id)
        .await?
        .ok_or_else(|| ApiError::BadRequest("unknown agent identity".to_string()))?;
    // SSH 上传期间旧进程仍可重连。新配置必须先凭本次令牌纳管，不能让旧进程抢占租约。
    let provisioning: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM nodes n WHERE n.node_id = ?
         AND (n.status = 'deploying' OR (n.status = 'awaiting_registration'
         AND EXISTS (SELECT 1 FROM node_enrollments e WHERE e.node_id = n.node_id
                     AND e.token_status = 'issued' AND julianday(e.expires_at) > julianday('now')))))",
    ).bind(&identity.node_id).fetch_one(pool).await?;
    if provisioning {
        return Err(ApiError::BadRequest(
            "node deployment awaiting enrollment".into(),
        ));
    }
    let session_replaced = get_active_session_by_agent_id(pool, agent_id)
        .await?
        .is_some();
    close_active_sessions(
        pool,
        &identity.node_id,
        "superseded_by_re_registration",
        "superseded",
    )
    .await?;
    let session = new_session(&identity.node_id, agent_id);
    insert_node_session(pool, &session).await?;
    activate_session(pool, &session, false, &platform, resource).await?;

    Ok(RuntimeRegisterResult {
        node_id: identity.node_id,
        agent_id: agent_id.to_string(),
        session_id: session.session_id,
        lease_id: session.lease_id,
        session_replaced,
    })
}

/// heartbeat：刷新租约与最近可见时间。
#[allow(clippy::too_many_arguments)]
pub async fn heartbeat(
    pool: &DbPool,
    agent_id: &str,
    session_id: &str,
    lease_id: &str,
    sequence: i64,
    resource: Option<HostSystemSummary>,
) -> Result<RuntimeHeartbeatResult, ApiError> {
    if sequence <= 0 {
        return Err(ApiError::BadRequest(
            "heartbeat sequence must be positive".to_string(),
        ));
    }
    let session = get_session_by_id(pool, session_id)
        .await?
        .ok_or_else(|| ApiError::BadRequest("runtime session not found".to_string()))?;
    if session.status != "active" {
        return Err(ApiError::BadRequest(
            "runtime session is not active".to_string(),
        ));
    }
    if session.agent_id != agent_id {
        return Err(ApiError::BadRequest(
            "runtime identity mismatch".to_string(),
        ));
    }
    if session.lease_id != lease_id {
        return Err(ApiError::BadRequest("runtime lease mismatch".to_string()));
    }

    let applied = refresh_session_lease_with_sequence(
        pool,
        session_id,
        lease_id,
        DEFAULT_LEASE_TTL_SECONDS,
        sequence,
    )
    .await?;
    if !applied {
        return Ok(RuntimeHeartbeatResult {
            lease_id: session.lease_id,
            sequence_ignored: true,
        });
    }
    record_node_report(pool, &session, sequence, None, None, resource).await?;

    Ok(RuntimeHeartbeatResult {
        lease_id: session.lease_id,
        sequence_ignored: false,
    })
}

/// deregister：关闭活跃会话并标记节点离线。
pub async fn deregister(pool: &DbPool, session_id: &str, reason: &str) -> Result<(), ApiError> {
    let Some(session) = get_session_by_id(pool, session_id).await? else {
        return Ok(());
    };
    if session.status != "active" {
        return Ok(());
    }
    let _ = close_session_by_id(pool, session_id, reason, "closed").await?;
    settle_node_after_session_loss(pool, &session.node_id).await?;
    Ok(())
}

/// rotate-certificate：校验会话与身份后更新证书绑定。
pub async fn rotate_certificate(
    pool: &DbPool,
    agent_id: &str,
    session_id: &str,
    current_certificate_fingerprint: Option<&str>,
    public_key_algorithm: &str,
    csr_pem: Option<&str>,
) -> Result<RuntimeRotateCertificateResult, ApiError> {
    let session = get_session_by_id(pool, session_id)
        .await?
        .ok_or_else(|| ApiError::BadRequest("runtime session not found".to_string()))?;
    if session.status != "active" {
        return Err(ApiError::BadRequest(
            "runtime session is not active".to_string(),
        ));
    }
    if session.agent_id != agent_id {
        return Err(ApiError::BadRequest(
            "runtime identity mismatch".to_string(),
        ));
    }
    let identity = get_identity_by_agent_id(pool, agent_id)
        .await?
        .ok_or_else(|| ApiError::BadRequest("unknown agent identity".to_string()))?;
    if let Some(expected) = current_certificate_fingerprint
        && expected != identity.certificate_fingerprint
    {
        return Err(ApiError::BadRequest(
            "certificate fingerprint mismatch".to_string(),
        ));
    }

    let now = Utc::now();
    upsert_node_identity(
        pool,
        &NodeIdentityRecord {
            identity_id: identity.identity_id,
            node_id: identity.node_id,
            agent_id: identity.agent_id,
            certificate_serial_number: identity.certificate_serial_number,
            certificate_fingerprint: fingerprint_from_payload(agent_id, csr_pem),
            certificate_status: "active".to_string(),
            public_key_algorithm: public_key_algorithm.to_string(),
            certificate_issued_at: Some(now.to_rfc3339()),
            certificate_expires_at: None,
            rotated_at: Some(now.to_rfc3339()),
            created_at: identity.created_at,
            updated_at: now.to_rfc3339(),
        },
    )
    .await?;

    Ok(RuntimeRotateCertificateResult {
        agent_id: agent_id.to_string(),
        old_certificate_retire_after: (now + Duration::minutes(5)).to_rfc3339(),
    })
}

#[cfg(test)]
mod tests {
    use super::{
        DEFAULT_LEASE_TTL_SECONDS, deregister, enroll_node, heartbeat, register_node,
        rotate_certificate, token_hash,
    };
    use crate::models::node_enrollments::{
        NodeEnrollmentRecord, get_enrollment_by_token_hash, insert_node_enrollment,
    };
    use crate::models::node_identities::get_identity_by_agent_id;
    use crate::models::node_runtime_client::NodeRuntimeClient;
    use crate::models::node_sessions::{
        get_active_session_by_agent_id, get_session_by_id, list_sessions_by_node_id,
    };
    use crate::models::nodes::{
        NewNodeRecord, NodeStatus, get_node_by_id, insert_node, update_node_status,
    };
    use crate::services::node_enrollment::issue_enrollment_token;
    use crate::services::node_session_reaper::reap_expired_sessions;
    use crate::test_support::setup_test_db;
    use chrono::{DateTime, Duration, Utc};
    use uuid::Uuid;

    async fn insert_test_node(pool: &crate::state::DbPool, node_id: &str) {
        insert_node(
            pool,
            &NewNodeRecord {
                node_id: node_id.to_string(),
                tenant_id: None,
                name: format!("node-{node_id}"),
                normalized_name: format!("node-{node_id}"),
                group_name: "default".to_string(),
                labels: "[]".to_string(),
                description: None,
                desired_role: None,
                schedulable: true,
                metadata: "{}".to_string(),
            },
        )
        .await
        .unwrap();
        update_node_status(pool, node_id, NodeStatus::AwaitingRegistration)
            .await
            .unwrap();
    }

    async fn insert_test_enrollment(
        pool: &crate::state::DbPool,
        node_id: &str,
        raw_token: &str,
    ) -> NodeEnrollmentRecord {
        let now = Utc::now();
        let record = NodeEnrollmentRecord {
            enrollment_id: Uuid::new_v4().to_string(),
            node_id: node_id.to_string(),
            token_hash: token_hash(raw_token),
            token_status: "issued".to_string(),
            expires_at: (now + Duration::minutes(10)).to_rfc3339(),
            first_used_at: None,
            last_used_at: None,
            revoked_at: None,
            created_at: now.to_rfc3339(),
            updated_at: now.to_rfc3339(),
        };
        insert_node_enrollment(pool, &record).await.unwrap();
        record
    }

    /// 构造可区分首份上报、重新注册和心跳的节点快照。
    fn snapshot(version: &str, cpu: f32) -> super::HostSystemSummary {
        serde_json::from_value(serde_json::json!({
            "version": version, "cpuPercent": cpu, "memoryUsedBytes": 256,
            "memoryTotalBytes": 1024, "memoryPercent": 25.0
        }))
        .unwrap()
    }

    /// 在任何心跳到达前读取列表和详情，重连后也必须返回本次会话的快照。
    #[tokio::test]
    async fn registration_populates_list_and_detail_before_first_heartbeat() {
        use crate::services::node_read_model::{get_node_detail, list_node_summaries};
        let pool = setup_test_db().await;
        let node_id = Uuid::new_v4().to_string();
        let platform = veydeck_upgrade::current_target_triple();
        insert_test_node(&pool, &node_id).await;
        insert_test_enrollment(&pool, &node_id, "first").await;
        sqlx::query("UPDATE nodes SET metadata = ? WHERE node_id = ?")
            .bind(r#"{"rack":"r1"}"#)
            .bind(&node_id)
            .execute(&pool)
            .await
            .unwrap();
        enroll_node(
            &pool,
            "first",
            platform,
            "ed25519",
            None,
            Some(snapshot("1.0.0", 12.5)),
        )
        .await
        .unwrap();
        for (version, cpu) in [("1.0.0", 12.5), ("1.1.0", 22.5)] {
            if version == "1.1.0" {
                register_node(&pool, &node_id, platform, Some(snapshot(version, cpu)))
                    .await
                    .unwrap();
            }
            let list = list_node_summaries(&pool).await.unwrap();
            let item = list.iter().find(|node| node.node_id == node_id).unwrap();
            let detail = get_node_detail(&pool, &node_id).await.unwrap().unwrap();
            for view in [item, &detail.node] {
                let metadata = view.metadata.as_ref().unwrap();
                assert_eq!(metadata["rack"], "r1");
                assert_eq!(metadata["resource"]["version"], version);
                assert_eq!(metadata["resource"]["cpuPercent"], cpu);
                assert_eq!(metadata["resource"]["memoryPercent"], 25.0);
            }
        }
    }

    /// 新会话采样失败时不能显示旧版本，后续有效心跳补齐，重复心跳不能回退数据。
    #[tokio::test]
    async fn missing_registration_snapshot_is_recovered_by_heartbeat() {
        let pool = setup_test_db().await;
        let id = Uuid::new_v4().to_string();
        let platform = veydeck_upgrade::current_target_triple();
        insert_test_node(&pool, &id).await;
        insert_test_enrollment(&pool, &id, "first").await;
        enroll_node(
            &pool,
            "first",
            platform,
            "ed25519",
            None,
            Some(snapshot("1.0.0", 5.0)),
        )
        .await
        .unwrap();
        let session = register_node(&pool, &id, platform, None).await.unwrap();
        let read = || async {
            let node = get_node_by_id(&pool, &id).await.unwrap().unwrap();
            serde_json::from_str::<serde_json::Value>(&node.metadata).unwrap()
        };
        assert!(read().await.get("resource").is_none());
        for (sequence, sample, ignored) in [
            (1, Some(snapshot("1.1.0", 15.0)), false),
            (1, Some(snapshot("1.0.0", 5.0)), true),
            (2, None, false),
        ] {
            let result = heartbeat(
                &pool,
                &id,
                &session.session_id,
                &session.lease_id,
                sequence,
                sample,
            )
            .await
            .unwrap();
            assert_eq!(result.sequence_ignored, ignored);
            assert_eq!(read().await["resource"]["version"], "1.1.0");
        }
    }

    #[tokio::test]
    async fn enroll_node_creates_identity_session_and_marks_token_used() {
        let pool = setup_test_db().await;
        let node_id = Uuid::new_v4().to_string();
        let token = "enrollment-token";
        insert_test_node(&pool, &node_id).await;
        insert_test_enrollment(&pool, &node_id, token).await;

        let result = enroll_node(
            &pool,
            token,
            veydeck_upgrade::current_target_triple(),
            "ed25519",
            Some("csr"),
            None,
        )
        .await
        .unwrap();

        assert_eq!(result.node_id, node_id);
        assert_eq!(result.agent_id, node_id);
        let platform: String =
            sqlx::query_scalar("SELECT upgrade_platform FROM nodes WHERE node_id=?")
                .bind(&node_id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(platform, veydeck_upgrade::current_target_triple());

        let identity = get_identity_by_agent_id(&pool, &node_id)
            .await
            .unwrap()
            .expect("missing identity");
        assert_eq!(identity.certificate_status, "active");

        let session = get_session_by_id(&pool, &result.session_id)
            .await
            .unwrap()
            .expect("missing session");
        assert_eq!(session.status, "active");

        let enrollment = get_enrollment_by_token_hash(&pool, &token_hash(token))
            .await
            .unwrap()
            .expect("missing enrollment");
        assert_eq!(enrollment.token_status, "used");
        assert!(enrollment.first_used_at.is_some());

        let node = get_node_by_id(&pool, &node_id)
            .await
            .unwrap()
            .expect("missing node");
        assert_eq!(node.status, NodeStatus::Online.as_str());
        assert!(node.registered_at.is_some());
    }

    /// 上传新程序期间，旧会话退出和重试均不能抢占本次 SSH 部署。
    #[tokio::test]
    async fn old_agent_cannot_preempt_redeployment() {
        let pool = setup_test_db().await;
        let id = Uuid::new_v4().to_string();
        insert_test_node(&pool, &id).await;
        insert_test_enrollment(&pool, &id, "first").await;
        let first = enroll_node(
            &pool,
            "first",
            veydeck_upgrade::current_target_triple(),
            "ed25519",
            None,
            None,
        )
        .await
        .unwrap();
        update_node_status(&pool, &id, NodeStatus::Deploying)
            .await
            .unwrap();
        deregister(&pool, &first.session_id, "shutdown")
            .await
            .unwrap();
        assert!(
            register_node(&pool, &id, veydeck_upgrade::current_target_triple(), None)
                .await
                .is_err()
        );
        assert_eq!(
            get_node_by_id(&pool, &id).await.unwrap().unwrap().status,
            "deploying"
        );
        let issued = issue_enrollment_token(&pool, &id).await.unwrap();
        update_node_status(&pool, &id, NodeStatus::AwaitingRegistration)
            .await
            .unwrap();
        assert!(
            register_node(&pool, &id, veydeck_upgrade::current_target_triple(), None)
                .await
                .is_err()
        );
        enroll_node(
            &pool,
            &issued.token,
            veydeck_upgrade::current_target_triple(),
            "ed25519",
            None,
            None,
        )
        .await
        .unwrap();
        assert_eq!(
            get_node_by_id(&pool, &id).await.unwrap().unwrap().status,
            "online"
        );
    }

    /// 回滚后的签名注册应创建新租约，拒绝的注册不能占用活跃会话。
    #[tokio::test]
    async fn rollback_registration_recovers_without_leaking_rejected_session() {
        let pool = setup_test_db().await;
        let node_id = Uuid::new_v4().to_string();
        insert_test_node(&pool, &node_id).await;
        insert_test_enrollment(&pool, &node_id, "rollback-token").await;
        let first = enroll_node(
            &pool,
            "rollback-token",
            veydeck_upgrade::current_target_triple(),
            "ed25519",
            None,
            None,
        )
        .await
        .unwrap();
        update_node_status(&pool, &node_id, NodeStatus::DeployFailed)
            .await
            .unwrap();
        let recovered = register_node(
            &pool,
            &node_id,
            veydeck_upgrade::current_target_triple(),
            None,
        )
        .await
        .unwrap();
        assert_ne!(first.session_id, recovered.session_id);
        assert_eq!(
            get_node_by_id(&pool, &node_id)
                .await
                .unwrap()
                .unwrap()
                .status,
            "online"
        );
        update_node_status(&pool, &node_id, NodeStatus::Retired)
            .await
            .unwrap();
        assert!(
            register_node(
                &pool,
                &node_id,
                veydeck_upgrade::current_target_triple(),
                None
            )
            .await
            .is_err()
        );
        assert!(
            get_active_session_by_agent_id(&pool, &node_id)
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn register_node_replaces_same_endpoint_session_epoch() {
        let pool = setup_test_db().await;
        let node_id = Uuid::new_v4().to_string();
        let token = "register-token";
        insert_test_node(&pool, &node_id).await;
        insert_test_enrollment(&pool, &node_id, token).await;

        let first = enroll_node(
            &pool,
            token,
            veydeck_upgrade::current_target_triple(),
            "ed25519",
            None,
            None,
        )
        .await
        .unwrap();
        let first_heartbeat = heartbeat(
            &pool,
            &node_id,
            &first.session_id,
            &first.lease_id,
            176,
            None,
        )
        .await
        .unwrap();
        assert!(!first_heartbeat.sequence_ignored);

        let second = register_node(
            &pool,
            &node_id,
            veydeck_upgrade::current_target_triple(),
            None,
        )
        .await
        .unwrap();

        assert!(second.session_replaced);
        assert_ne!(second.session_id, first.session_id);
        assert_ne!(second.lease_id, first.lease_id);

        // 模拟旧心跳已通过前置检查，但执行续租时会话已被替换。
        let applied = super::refresh_session_lease_with_sequence(
            &pool,
            &first.session_id,
            &first.lease_id,
            DEFAULT_LEASE_TTL_SECONDS,
            177,
        )
        .await
        .unwrap();
        assert!(!applied);

        let sessions = list_sessions_by_node_id(&pool, &node_id, 10).await.unwrap();
        assert_eq!(sessions.len(), 2);
        let old = get_session_by_id(&pool, &first.session_id)
            .await
            .unwrap()
            .expect("missing old session");
        assert_eq!(old.status, "superseded");
        assert_eq!(
            old.close_reason.as_deref(),
            Some("superseded_by_re_registration")
        );

        let active = get_active_session_by_agent_id(&pool, &node_id)
            .await
            .unwrap()
            .expect("missing active session");
        assert_eq!(active.session_id, second.session_id);
        assert_eq!(active.heartbeat_sequence, 0);

        let recovered_heartbeat = heartbeat(
            &pool,
            &node_id,
            &second.session_id,
            &second.lease_id,
            1,
            None,
        )
        .await
        .unwrap();
        assert!(!recovered_heartbeat.sequence_ignored);

        let stale_heartbeat = heartbeat(
            &pool,
            &node_id,
            &first.session_id,
            &first.lease_id,
            177,
            None,
        )
        .await;
        assert!(stale_heartbeat.is_err());
    }

    #[tokio::test]
    async fn enroll_node_rejects_used_token() {
        let pool = setup_test_db().await;
        let node_id = Uuid::new_v4().to_string();
        let token = "enroll-replay-token";
        insert_test_node(&pool, &node_id).await;
        insert_test_enrollment(&pool, &node_id, token).await;

        enroll_node(
            &pool,
            token,
            veydeck_upgrade::current_target_triple(),
            "ed25519",
            None,
            None,
        )
        .await
        .unwrap();
        assert!(
            enroll_node(
                &pool,
                token,
                veydeck_upgrade::current_target_triple(),
                "ed25519",
                None,
                None,
            )
            .await
            .is_err()
        );
    }

    #[tokio::test]
    async fn heartbeat_refreshes_lease_expiry() {
        let pool = setup_test_db().await;
        let node_id = Uuid::new_v4().to_string();
        let token = "heartbeat-token";
        insert_test_node(&pool, &node_id).await;
        insert_test_enrollment(&pool, &node_id, token).await;

        let session = enroll_node(
            &pool,
            token,
            veydeck_upgrade::current_target_triple(),
            "ed25519",
            None,
            None,
        )
        .await
        .unwrap();
        let before = get_session_by_id(&pool, &session.session_id)
            .await
            .unwrap()
            .expect("missing session");

        let result = heartbeat(
            &pool,
            &node_id,
            &session.session_id,
            &session.lease_id,
            1,
            None,
        )
        .await
        .unwrap();
        assert!(!result.sequence_ignored);

        let after = get_session_by_id(&pool, &session.session_id)
            .await
            .unwrap()
            .expect("missing refreshed session");
        let before_expiry = DateTime::parse_from_rfc3339(&before.lease_expires_at).unwrap();
        let after_expiry = DateTime::parse_from_rfc3339(&after.lease_expires_at).unwrap();
        assert!(after_expiry >= before_expiry);
        assert_eq!(after.status, "active");
        let before_heartbeat = DateTime::parse_from_rfc3339(
            before
                .last_heartbeat_at
                .as_deref()
                .expect("missing heartbeat"),
        )
        .unwrap();
        let after_heartbeat = DateTime::parse_from_rfc3339(
            after
                .last_heartbeat_at
                .as_deref()
                .expect("missing heartbeat"),
        )
        .unwrap();
        assert!(after_heartbeat >= before_heartbeat);
        assert!((after_expiry - after_heartbeat).num_seconds() >= DEFAULT_LEASE_TTL_SECONDS - 1);

        let ignored = heartbeat(
            &pool,
            &node_id,
            &session.session_id,
            &session.lease_id,
            1,
            None,
        )
        .await
        .unwrap();
        assert!(ignored.sequence_ignored);
    }

    #[tokio::test]
    async fn deregister_closes_session_and_marks_node_offline() {
        let pool = setup_test_db().await;
        let node_id = Uuid::new_v4().to_string();
        let token = "deregister-token";
        insert_test_node(&pool, &node_id).await;
        let _ = insert_test_enrollment(&pool, &node_id, token).await;

        let session = enroll_node(
            &pool,
            token,
            veydeck_upgrade::current_target_triple(),
            "ed25519",
            None,
            None,
        )
        .await
        .unwrap();
        deregister(&pool, &session.session_id, "shutdown")
            .await
            .unwrap();
        deregister(&pool, &session.session_id, "shutdown")
            .await
            .unwrap();

        let stored = get_session_by_id(&pool, &session.session_id)
            .await
            .unwrap()
            .expect("missing stored session");
        assert_eq!(stored.status, "closed");
        assert_eq!(stored.close_reason.as_deref(), Some("shutdown"));

        let node = get_node_by_id(&pool, &node_id)
            .await
            .unwrap()
            .expect("missing node");
        assert_eq!(node.status, NodeStatus::Offline.as_str());
    }

    #[tokio::test]
    async fn rotate_certificate_updates_identity_fingerprint() {
        let pool = setup_test_db().await;
        let node_id = Uuid::new_v4().to_string();
        let token = "rotate-cert-token";
        insert_test_node(&pool, &node_id).await;
        insert_test_enrollment(&pool, &node_id, token).await;

        let session = enroll_node(
            &pool,
            token,
            veydeck_upgrade::current_target_triple(),
            "ed25519",
            None,
            None,
        )
        .await
        .unwrap();
        let old = get_identity_by_agent_id(&pool, &node_id)
            .await
            .unwrap()
            .expect("missing identity");

        let result = rotate_certificate(
            &pool,
            &node_id,
            &session.session_id,
            Some(&old.certificate_fingerprint),
            "ed25519",
            Some("csr-rotated"),
        )
        .await
        .unwrap();

        let new_identity = get_identity_by_agent_id(&pool, &node_id)
            .await
            .unwrap()
            .expect("missing rotated identity");
        assert_ne!(
            old.certificate_fingerprint,
            new_identity.certificate_fingerprint
        );
        assert!(new_identity.rotated_at.is_some());
        assert_eq!(result.agent_id, node_id);
        assert!(!result.old_certificate_retire_after.is_empty());
    }

    #[tokio::test]
    async fn enroll_node_rejects_conflict_when_issued_token_has_active_session() {
        let pool = setup_test_db().await;
        let node_id = Uuid::new_v4().to_string();
        let token = "conflict-token";
        insert_test_node(&pool, &node_id).await;
        insert_test_enrollment(&pool, &node_id, token).await;
        let _first = enroll_node(
            &pool,
            token,
            veydeck_upgrade::current_target_triple(),
            "ed25519",
            None,
            None,
        )
        .await
        .unwrap();

        let second_token = format!("conflict-token-{}", Uuid::new_v4().simple());
        insert_test_enrollment(&pool, &node_id, &second_token).await;
        let err = enroll_node(
            &pool,
            &second_token,
            veydeck_upgrade::current_target_triple(),
            "ed25519",
            None,
            None,
        )
        .await
        .expect_err("issued token should fail when node already has active session");
        assert!(format!("{err:?}").contains("runtime session conflict for enrollment"));

        let node = get_node_by_id(&pool, &node_id)
            .await
            .unwrap()
            .expect("missing node");
        assert_eq!(node.status, NodeStatus::Conflict.as_str());
    }

    #[tokio::test]
    async fn e2e_deploy_enroll_heartbeat_and_proxy_route() {
        let pool = setup_test_db().await;
        let node_id = Uuid::new_v4().to_string();
        insert_test_node(&pool, &node_id).await;

        // 模拟部署阶段签发 enrollment token。
        let issued = issue_enrollment_token(&pool, &node_id).await.unwrap();
        let enrolled = enroll_node(
            &pool,
            &issued.token,
            veydeck_upgrade::current_target_triple(),
            "ed25519",
            Some("csr-e2e-enroll"),
            None,
        )
        .await
        .unwrap();
        let heartbeat_result = heartbeat(
            &pool,
            &node_id,
            &enrolled.session_id,
            &enrolled.lease_id,
            1,
            None,
        )
        .await
        .unwrap();
        assert!(!heartbeat_result.sequence_ignored);

        crate::models::node_sessions::upsert_session_command_access(
            &pool,
            &enrolled.session_id,
            crate::models::node_sessions::AgentCommandTransport::Reverse,
            "test-command-credential-which-is-long-enough",
        )
        .await
        .unwrap();

        let runtime_client = NodeRuntimeClient::from_node_route(&pool, Some(&node_id)).await;
        assert!(runtime_client.is_err());
    }

    #[tokio::test]
    async fn e2e_node_restart_and_session_recovery() {
        let pool = setup_test_db().await;
        let node_id = Uuid::new_v4().to_string();
        let token = "e2e-restart-token";
        insert_test_node(&pool, &node_id).await;
        insert_test_enrollment(&pool, &node_id, token).await;

        let first = enroll_node(
            &pool,
            token,
            veydeck_upgrade::current_target_triple(),
            "ed25519",
            None,
            None,
        )
        .await
        .unwrap();
        let recovered = register_node(
            &pool,
            &node_id,
            veydeck_upgrade::current_target_triple(),
            None,
        )
        .await
        .unwrap();
        assert!(recovered.session_replaced);
        assert_ne!(first.session_id, recovered.session_id);

        let old = get_session_by_id(&pool, &first.session_id)
            .await
            .unwrap()
            .expect("missing old session");
        assert_eq!(old.status, "superseded");
        assert_eq!(
            old.close_reason.as_deref(),
            Some("superseded_by_re_registration")
        );

        let active = get_active_session_by_agent_id(&pool, &node_id)
            .await
            .unwrap()
            .expect("missing active recovered session");
        assert_eq!(active.session_id, recovered.session_id);
    }

    #[tokio::test]
    async fn e2e_node_disconnect_then_lease_expired_to_offline() {
        let pool = setup_test_db().await;
        let node_id = Uuid::new_v4().to_string();
        let token = "e2e-lease-expired-token";
        insert_test_node(&pool, &node_id).await;
        insert_test_enrollment(&pool, &node_id, token).await;

        let session = enroll_node(
            &pool,
            token,
            veydeck_upgrade::current_target_triple(),
            "ed25519",
            None,
            None,
        )
        .await
        .unwrap();
        sqlx::query(
            r#"
            UPDATE node_sessions
            SET lease_expires_at = ?
            WHERE session_id = ?
            "#,
        )
        .bind((Utc::now() - Duration::seconds(5)).to_rfc3339())
        .bind(&session.session_id)
        .execute(&pool)
        .await
        .unwrap();

        let reaped = reap_expired_sessions(&pool).await.unwrap();
        assert_eq!(reaped, 1);

        let stored = get_session_by_id(&pool, &session.session_id)
            .await
            .unwrap()
            .expect("missing expired session");
        assert_eq!(stored.status, "expired");
        assert_eq!(stored.close_reason.as_deref(), Some("lease_expired"));

        let node = get_node_by_id(&pool, &node_id)
            .await
            .unwrap()
            .expect("missing node");
        assert_eq!(node.status, NodeStatus::Offline.as_str());
    }

    #[tokio::test]
    async fn e2e_certificate_rotation() {
        let pool = setup_test_db().await;
        let node_id = Uuid::new_v4().to_string();
        let token = "e2e-rotate-cert-token";
        insert_test_node(&pool, &node_id).await;
        insert_test_enrollment(&pool, &node_id, token).await;

        let session = enroll_node(
            &pool,
            token,
            veydeck_upgrade::current_target_triple(),
            "ed25519",
            Some("csr-before-rotate"),
            None,
        )
        .await
        .unwrap();
        let old = get_identity_by_agent_id(&pool, &node_id)
            .await
            .unwrap()
            .expect("missing original identity");

        let rotate = rotate_certificate(
            &pool,
            &node_id,
            &session.session_id,
            Some(&old.certificate_fingerprint),
            "ed25519",
            Some("csr-after-rotate"),
        )
        .await
        .unwrap();
        assert_eq!(rotate.agent_id, node_id);
        assert!(!rotate.old_certificate_retire_after.is_empty());

        let new_identity = get_identity_by_agent_id(&pool, &node_id)
            .await
            .unwrap()
            .expect("missing rotated identity");
        assert_ne!(
            old.certificate_fingerprint,
            new_identity.certificate_fingerprint
        );
        assert!(new_identity.rotated_at.is_some());
    }
}
