-- 主控只保存待协调的任务身份，断线后仍可补记执行结果。
CREATE TABLE traffic_import_audits (
    node_id TEXT NOT NULL,
    task_id TEXT NOT NULL,
    user_id INTEGER NOT NULL,
    actor_name TEXT NOT NULL,
    client_ip TEXT NOT NULL,
    trace_id TEXT NOT NULL,
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    PRIMARY KEY (node_id, task_id)
);
