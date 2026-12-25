-- 节点只保存任务状态和文件引用，PCAP 内容直接流向本机套件。
CREATE TABLE traffic_imports (
    task_id TEXT PRIMARY KEY,
    actor_id INTEGER NOT NULL,
    path TEXT NOT NULL,
    revision TEXT NOT NULL,
    target_instance_id TEXT NOT NULL,
    status TEXT NOT NULL CHECK(status IN ('queued','running','committing','completed','failed','cancelled')),
    total_bytes INTEGER NOT NULL,
    transferred_bytes INTEGER NOT NULL DEFAULT 0,
    import_id TEXT,
    error_summary TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    finished_at INTEGER
);
CREATE UNIQUE INDEX traffic_import_active ON traffic_imports(actor_id, path)
    WHERE finished_at IS NULL;
CREATE INDEX traffic_import_expiry ON traffic_imports(finished_at);
