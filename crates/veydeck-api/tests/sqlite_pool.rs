//! SQLx 升级回归：验证旧迁移历史、事务与单连接池并发维护。

use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};

/// 为每项测试提供独立的文件数据库，并清理 WAL 等临时文件。
struct TestDatabase(PathBuf);

impl TestDatabase {
    /// 创建不会与其他测试共用的临时目录。
    fn new() -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory =
            std::env::temp_dir().join(format!("veydeck-sqlx-{}-{nonce}", std::process::id()));
        std::fs::create_dir(&directory).unwrap();
        Self(directory)
    }

    /// 文件数据库在连接轮换时仍保留内容，使用与服务一致的 WAL 模式。
    fn options(&self) -> SqliteConnectOptions {
        SqliteConnectOptions::new()
            .filename(self.0.join("test.db"))
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .foreign_keys(true)
    }
}

impl Drop for TestDatabase {
    /// 测试结束后删除专属目录。
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// 主控与 Agent 均能识别 SQLx 0.8 的迁移表格式，重新打开后保留已有数据。
#[tokio::test]
async fn accepts_existing_sqlx_08_migration_history() {
    for migrator in [
        sqlx::migrate!("../veydeck/migrations"),
        sqlx::migrate!("../veydeck-agent/migrations"),
    ] {
        let database = TestDatabase::new();
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(database.options())
            .await
            .unwrap();
        // 此结构与 SQLx 0.8.6 创建的迁移历史表一致。
        sqlx::query("CREATE TABLE _sqlx_migrations (version BIGINT PRIMARY KEY, description TEXT NOT NULL, installed_on TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP, success BOOLEAN NOT NULL, checksum BLOB NOT NULL, execution_time BIGINT NOT NULL)")
            .execute(&pool).await.unwrap();
        for migration in migrator.iter() {
            let mut transaction = pool.begin().await.unwrap();
            // 迁移 SQL 来自编译期嵌入的仓库文件，不含运行时输入。
            sqlx::raw_sql(migration.sql.clone())
                .execute(&mut *transaction)
                .await
                .unwrap();
            sqlx::query("INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time) VALUES (?, ?, true, ?, 0)")
                .bind(migration.version).bind(migration.description.to_string()).bind(migration.checksum.to_vec())
                .execute(&mut *transaction).await.unwrap();
            transaction.commit().await.unwrap();
        }
        sqlx::query("CREATE TABLE upgrade_fixture (value TEXT NOT NULL)")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO upgrade_fixture VALUES ('preserved')")
            .execute(&pool)
            .await
            .unwrap();
        pool.close().await;

        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(database.options())
            .await
            .unwrap();
        migrator.run(&pool).await.unwrap();
        let value: String = sqlx::query_scalar("SELECT value FROM upgrade_fixture")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(value, "preserved");
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM _sqlx_migrations")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count as usize, migrator.iter().count());
        pool.close().await;
    }
}

/// 多线程竞争单连接，并频繁轮换连接，验证维护任务不会使业务查询失去进展。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn single_connection_pool_survives_concurrent_maintenance() {
    let database = TestDatabase::new();
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .min_connections(1)
        .idle_timeout(Duration::from_millis(10))
        .max_lifetime(Duration::from_millis(30))
        .acquire_timeout(Duration::from_secs(5))
        .connect_with(database.options())
        .await
        .unwrap();
    sqlx::query("CREATE TABLE transaction_fixture (value INTEGER NOT NULL)")
        .execute(&pool)
        .await
        .unwrap();

    tokio::time::timeout(Duration::from_secs(30), async {
        let mut workers = tokio::task::JoinSet::new();
        for _ in 0..16 {
            let pool = pool.clone();
            workers.spawn(async move {
                for _ in 0..300 {
                    let mut connection = pool.acquire().await.unwrap();
                    let value: i64 = sqlx::query_scalar("SELECT 1")
                        .fetch_one(&mut *connection)
                        .await
                        .unwrap();
                    assert_eq!(value, 1);
                    drop(connection);
                    assert!(pool.num_idle() <= 1, "空闲连接计数异常，可能发生下溢");
                }
            });
        }
        while let Some(result) = workers.join_next().await {
            result.unwrap();
        }
        let mut transaction = pool.begin().await.unwrap();
        sqlx::query("INSERT INTO transaction_fixture VALUES (1)")
            .execute(&mut *transaction)
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        let mut transaction = pool.begin().await.unwrap();
        sqlx::query("INSERT INTO transaction_fixture VALUES (2)")
            .execute(&mut *transaction)
            .await
            .unwrap();
        drop(transaction);
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM transaction_fixture")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 1, "丢弃事务后应完成回滚并归还连接");
        pool.close().await;
    })
    .await
    .expect("单连接池并发维护或事务归还未能在时限内完成");
}
