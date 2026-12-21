//! 身份模型：节点身份与认证信息。

use crate::config::AgentConfig;
use crate::state::DbPool;
use crate::types::AgentMode;
use sqlx::FromRow;

/// 数据库存储的身份记录。
#[derive(Debug, Clone, FromRow)]
pub struct AgentIdentityRecord {
    pub id: i64,
    pub mode: String,
    pub agent_id: Option<String>,
    pub veydeck_url: Option<String>,
    pub session_id: Option<String>,
    pub lease_id: Option<String>,
}

/// 运行时使用的身份配置。
#[derive(Debug, Clone)]
pub struct AgentIdentity {
    pub mode: AgentMode,
    pub agent_id: Option<String>,
    pub veydeck_url: Option<String>,
    pub enrollment_token: Option<String>,
    pub session_id: Option<String>,
    pub lease_id: Option<String>,
}

/// 从数据库读取身份信息，不存在则初始化。
pub async fn load_or_init_identity(
    pool: &DbPool,
    config: &AgentConfig,
) -> anyhow::Result<AgentIdentity> {
    // 配置回滚时也可能重新出现更早的令牌。只允许本机未消费的令牌发起纳管。
    let enrollment_token = if let Some(token) = config.enrollment_token.as_deref() {
        let consumed: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM agent_consumed_enrollments WHERE token_hash = ?)",
        )
        .bind(veydeck_upgrade::compute_sha256_hex(token.as_bytes()))
        .fetch_one(pool)
        .await?;
        (!consumed).then(|| token.to_owned())
    } else {
        None
    };
    let mode = config
        .mode
        .as_deref()
        .and_then(|value| value.parse::<AgentMode>().ok());
    let record = sqlx::query_as::<_, AgentIdentityRecord>(
        "SELECT id, mode, agent_id, veydeck_url, session_id, lease_id FROM agent_identity ORDER BY id LIMIT 1",
    ).fetch_optional(pool).await?;
    if let Some(record) = record {
        let mode = mode.unwrap_or(record.mode.parse()?);
        let agent_id = config.agent_id.clone().or_else(|| record.agent_id.clone());
        let veydeck_url = config
            .veydeck_url
            .clone()
            .or_else(|| record.veydeck_url.clone());
        if mode.as_str() != record.mode
            || agent_id != record.agent_id
            || veydeck_url != record.veydeck_url
        {
            sqlx::query(
                "UPDATE agent_identity SET mode = ?, agent_id = ?, veydeck_url = ? WHERE id = ?",
            )
            .bind(mode.as_str())
            .bind(&agent_id)
            .bind(&veydeck_url)
            .bind(record.id)
            .execute(pool)
            .await?;
        }
        return Ok(AgentIdentity {
            mode,
            agent_id,
            veydeck_url,
            enrollment_token,
            session_id: record.session_id,
            lease_id: record.lease_id,
        });
    }
    let mode = mode.unwrap_or(AgentMode::Local);
    sqlx::query("INSERT INTO agent_identity (mode, agent_id, veydeck_url) VALUES (?, ?, ?)")
        .bind(mode.as_str())
        .bind(&config.agent_id)
        .bind(&config.veydeck_url)
        .execute(pool)
        .await?;
    Ok(AgentIdentity {
        mode,
        agent_id: config.agent_id.clone(),
        veydeck_url: config.veydeck_url.clone(),
        enrollment_token,
        session_id: None,
        lease_id: None,
    })
}

/// 在同一事务中写入新会话和已消费令牌摘要，普通签名重连不写入令牌。
pub async fn update_runtime_session(
    pool: &DbPool,
    agent_id: &str,
    session_id: &str,
    lease_id: &str,
    consumed_token: Option<&str>,
) -> anyhow::Result<()> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        "UPDATE agent_identity SET agent_id = ?, session_id = ?, lease_id = ?
         WHERE id = (SELECT id FROM agent_identity ORDER BY id LIMIT 1)",
    )
    .bind(agent_id)
    .bind(session_id)
    .bind(lease_id)
    .execute(&mut *tx)
    .await?;
    if let Some(token) = consumed_token {
        sqlx::query("INSERT INTO agent_consumed_enrollments (token_hash) VALUES (?)")
            .bind(veydeck_upgrade::compute_sha256_hex(token.as_bytes()))
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// 清空当前 runtime session 字段。
pub async fn clear_runtime_session(pool: &DbPool) -> anyhow::Result<()> {
    sqlx::query(
        r#"UPDATE agent_identity
           SET session_id = NULL, lease_id = NULL
           WHERE id = (SELECT id FROM agent_identity ORDER BY id LIMIT 1)"#,
    )
    .execute(pool)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{load_or_init_identity, update_runtime_session};
    use crate::config::AgentConfig;
    use crate::test_support::setup_test_db;
    use crate::types::AgentMode;

    #[tokio::test]
    async fn init_identity_inserts_default_row() {
        let pool = setup_test_db().await;
        let config = AgentConfig::default();

        let identity = load_or_init_identity(&pool, &config).await.unwrap();
        assert_eq!(identity.mode, AgentMode::Local);
        assert!(identity.agent_id.is_none());

        let identity_again = load_or_init_identity(&pool, &config).await.unwrap();
        assert_eq!(identity_again.mode, AgentMode::Local);
    }

    #[tokio::test]
    async fn restart_does_not_rehydrate_enrollment_token_after_runtime_initialized() {
        let pool = setup_test_db().await;
        let config = AgentConfig {
            mode: Some("remote".to_string()),
            agent_id: None,
            veydeck_url: Some("http://10.0.0.43:7310".to_string()),
            enrollment_token: Some("ldt_token_bootstrap".to_string()),
            suite_root_dir: None,
            stats_sample_interval_secs: None,
            stats_retention_hours: None,
            ..AgentConfig::default()
        };

        let _ = load_or_init_identity(&pool, &config).await.unwrap();
        update_runtime_session(
            &pool,
            "node-1",
            "session-1",
            "lease-1",
            config.enrollment_token.as_deref(),
        )
        .await
        .unwrap();

        let reloaded = load_or_init_identity(&pool, &config).await.unwrap();
        assert_eq!(reloaded.agent_id.as_deref(), Some("node-1"));
        assert!(
            reloaded.enrollment_token.is_none(),
            "enrollment token should not be written back from config after runtime initialized"
        );
    }

    /// SSH 重新部署签发新令牌，恢复更早的配置时仍须走签名注册。
    #[tokio::test]
    async fn redeployment_consumes_only_unseen_tokens() {
        let pool = setup_test_db().await;
        let mut config = AgentConfig {
            mode: Some("remote".into()),
            agent_id: Some("node".into()),
            ..Default::default()
        };
        for token in ["first", "repair"] {
            config.enrollment_token = Some(token.into());
            let identity = load_or_init_identity(&pool, &config).await.unwrap();
            assert_eq!(identity.enrollment_token.as_deref(), Some(token));
            update_runtime_session(&pool, "node", "session", "lease", Some(token))
                .await
                .unwrap();
        }
        for token in ["repair", "first"] {
            config.enrollment_token = Some(token.into());
            assert!(
                load_or_init_identity(&pool, &config)
                    .await
                    .unwrap()
                    .enrollment_token
                    .is_none()
            );
        }
    }
}
