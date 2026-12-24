//! 在 SQLite 一致性副本上预演新程序的迁移，禁止对原库执行迁移或修复。

use sqlx::{
    Connection, SqliteConnection,
    migrate::{MigrateError, Migrator},
    sqlite::SqliteConnectOptions,
};
use std::path::Path;

/// 安装终端可展示路径和迁移编号，不输出 SQL 语句、配置内容或数据库记录。
pub fn migration_failure_message(path: &Path, error: &MigrateError) -> String {
    let reason = match error {
        MigrateError::VersionMissing(n) => format!("removed migration version {n}"),
        MigrateError::VersionMismatch(n) => format!(
            "migration checksum mismatch: migration version {n} differs from the current migration file"
        ),
        MigrateError::Dirty(n) => format!("incomplete migration version {n}"),
        _ => "database migration failed; check database integrity, disk space and permissions"
            .to_owned(),
    };
    format!(
        "Database '{}': {reason}. Back up the database and use a compatible build or a reviewed data migration. Do not delete the database or edit migration checksums.",
        path.display()
    )
}

/// 只读打开原库，通过 SQLite 读取 WAL 中已提交的数据。临时副本由私有目录托管。
pub async fn check_database(path: &Path, migrations: &Migrator) -> Result<(), String> {
    let failure = |step: &str| {
        format!(
            "Database '{}': {step}. Check permissions, free space and SQLite integrity.",
            path.display()
        )
    };
    let dir = tempfile::tempdir().map_err(|_| failure("cannot create temporary directory"))?;
    let copy = dir.path().join("preflight.db");
    if path
        .try_exists()
        .map_err(|_| failure("cannot inspect database"))?
    {
        let mut source = SqliteConnection::connect_with(
            &SqliteConnectOptions::new().filename(path).read_only(true),
        )
        .await
        .map_err(|_| failure("cannot open database read-only"))?;
        check_integrity(&mut source)
            .await
            .map_err(|_| failure("integrity check failed"))?;
        sqlx::query("VACUUM INTO ?")
            .bind(
                copy.to_str()
                    .ok_or_else(|| failure("invalid temporary path"))?,
            )
            .execute(&mut source)
            .await
            .map_err(|_| failure("cannot snapshot database"))?;
        source
            .close()
            .await
            .map_err(|_| failure("cannot close source"))?;
    }
    let mut database = SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(copy)
            .create_if_missing(true),
    )
    .await
    .map_err(|_| failure("cannot open snapshot"))?;
    migrations
        .run(&mut database)
        .await
        .map_err(|err| migration_failure_message(path, &err))?;
    check_integrity(&mut database)
        .await
        .map_err(|_| failure("migrated snapshot failed integrity check"))?;
    database
        .close()
        .await
        .map_err(|_| failure("cannot close snapshot"))?;
    println!("Database preflight passed: {}", path.display());
    Ok(())
}

/// 在线升级仅在校验目标二进制后调用，使用当前服务环境检查实际数据库。
pub async fn check_staged_binary(path: &Path) -> std::io::Result<()> {
    let mut child = tokio::process::Command::new(path);
    child.arg("preflight").kill_on_drop(true);
    let output = tokio::time::timeout(std::time::Duration::from_secs(120), child.output())
        .await
        .map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "upgrade database preflight timed out",
            )
        })??;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr);
        let message = detail
            .lines()
            .find(|line| {
                line.starts_with("Database '")
                    || line.starts_with("Invalid ")
                    || line.starts_with("Cannot read ")
            })
            .unwrap_or("check configuration and database compatibility");
        return Err(std::io::Error::other(format!(
            "Upgrade preflight failed: {message}"
        )));
    }
    Ok(())
}

/// 同时发现物理损坏和外键缺失，避免将错误数据带入迁移。
async fn check_integrity(db: &mut SqliteConnection) -> Result<(), ()> {
    let result: String = sqlx::query_scalar("PRAGMA integrity_check")
        .fetch_one(&mut *db)
        .await
        .map_err(|_| ())?;
    if result != "ok"
        || sqlx::query("PRAGMA foreign_key_check")
            .fetch_optional(db)
            .await
            .map_err(|_| ())?
            .is_some()
    {
        return Err(());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::Executor;

    /// 未建库、正常迁移、在线 WAL 和不兼容迁移均不能更改原始业务数据。
    #[tokio::test]
    async fn rehearsal_preserves_live_database() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("live.db");
        let migration = dir.path().join("1_init.sql");
        std::fs::write(&migration, "CREATE TABLE example(id INTEGER);").unwrap();
        let migrator = Migrator::new(dir.path()).await.unwrap();
        check_database(&path, &migrator).await.unwrap();
        assert!(!path.exists());
        let mut db = SqliteConnection::connect_with(
            &SqliteConnectOptions::new()
                .filename(&path)
                .create_if_missing(true)
                .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal),
        )
        .await
        .unwrap();
        check_database(&path, &migrator).await.unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM sqlite_schema WHERE name='example'")
                .fetch_one(&mut db)
                .await
                .unwrap(),
            0
        );
        migrator.run(&mut db).await.unwrap();
        db.execute("INSERT INTO example VALUES(42)").await.unwrap();
        check_database(&path, &migrator).await.unwrap();
        std::fs::write(&migration, "CREATE TABLE changed(id INTEGER);").unwrap();
        let changed = Migrator::new(dir.path()).await.unwrap();
        assert!(
            check_database(&path, &changed)
                .await
                .unwrap_err()
                .contains("checksum mismatch")
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT id FROM example")
                .fetch_one(&mut db)
                .await
                .unwrap(),
            42
        );
        std::fs::remove_file(migration).unwrap();
        let removed = Migrator::new(dir.path()).await.unwrap();
        assert!(
            check_database(&path, &removed)
                .await
                .unwrap_err()
                .contains("removed migration version 1")
        );
    }
}
