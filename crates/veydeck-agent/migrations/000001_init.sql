-- Agent 数据库初始结构与种子数据。

-- 身份与设置

-- Agent 身份与本地设置。
CREATE TABLE IF NOT EXISTS agent_identity (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    mode TEXT NOT NULL,
    listen_addr TEXT,
    agent_ip TEXT,
    agent_id TEXT,
    cert_pem_enc TEXT,
    key_pem_enc TEXT,
    veydeck_url TEXT,
    enrollment_token TEXT,
    session_id TEXT,
    lease_id TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE TRIGGER IF NOT EXISTS set_agent_identity_updated_at
AFTER UPDATE ON agent_identity FOR EACH ROW
BEGIN
    UPDATE agent_identity
       SET updated_at = (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
     WHERE id = OLD.id;
END;

CREATE TABLE IF NOT EXISTS agent_settings (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);

-- Docker

-- Agent Docker 领域数据。

-- Docker Compose 项目注册。
CREATE TABLE IF NOT EXISTS docker_compose_projects (
    name TEXT PRIMARY KEY,
    compose_dir TEXT NOT NULL UNIQUE,
    management_kind TEXT NOT NULL CHECK (management_kind IN ('custom', 'suite', 'system')),
    owner_name TEXT,
    config_revision INTEGER NOT NULL DEFAULT 1 CHECK (config_revision > 0),
    applied_revision INTEGER CHECK (applied_revision IS NULL OR applied_revision > 0),
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    updated_at INTEGER NOT NULL DEFAULT (unixepoch())
);

CREATE TRIGGER IF NOT EXISTS set_docker_compose_projects_updated_at
AFTER UPDATE ON docker_compose_projects FOR EACH ROW
BEGIN
    UPDATE docker_compose_projects
       SET updated_at = unixepoch()
     WHERE name = OLD.name;
END;

-- Compose 项目后台任务；不保存 YAML、环境变量或命令等敏感内容。
CREATE TABLE IF NOT EXISTS docker_compose_project_tasks (
    id TEXT PRIMARY KEY,
    project_name TEXT NOT NULL,
    operation TEXT NOT NULL CHECK (
        operation IN ('create', 'start', 'stop', 'restart', 'redeploy', 'scale', 'remove')
    ),
    status TEXT NOT NULL CHECK (
        status IN ('queued', 'running', 'succeeded', 'failed', 'cancelled')
    ),
    stage TEXT NOT NULL CHECK (
        stage IN (
            'validating', 'preparing', 'pulling', 'applying', 'verifying',
            'rolling_back', 'cleaning_up', 'completed', 'cancelled', 'interrupted'
        )
    ),
    progress_percent INTEGER NOT NULL DEFAULT 0 CHECK (
        progress_percent >= 0 AND progress_percent <= 100
    ),
    progress_mode TEXT NOT NULL DEFAULT 'unavailable' CHECK (
        progress_mode IN ('structured', 'text', 'unavailable')
    ),
    progress_items TEXT NOT NULL DEFAULT '[]',
    service_name TEXT,
    replicas INTEGER CHECK (replicas IS NULL OR replicas >= 0),
    pull_images INTEGER NOT NULL DEFAULT 0 CHECK (pull_images IN (0, 1)),
    actor_kind TEXT NOT NULL CHECK (actor_kind IN ('user', 'system')),
    actor_user_id INTEGER,
    actor_name TEXT NOT NULL,
    client_ip TEXT,
    trace_id TEXT,
    error_summary TEXT,
    cleanup_warning TEXT,
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    started_at INTEGER,
    finished_at INTEGER
);

CREATE INDEX IF NOT EXISTS idx_docker_compose_project_tasks_project_status
    ON docker_compose_project_tasks (project_name, status, created_at DESC);

CREATE INDEX IF NOT EXISTS idx_docker_compose_project_tasks_created_at
    ON docker_compose_project_tasks (created_at DESC);

-- Docker 宿主机资源汇总缓存。
CREATE TABLE IF NOT EXISTS docker_metrics_summary (
    created_at INTEGER PRIMARY KEY,
    cpu_core_percent REAL NOT NULL,
    cpu_host_percent REAL NOT NULL,
    memory_working_set_bytes INTEGER NOT NULL,
    memory_limit_bytes INTEGER NOT NULL,
    memory_percent REAL NOT NULL,
    running_container_count INTEGER NOT NULL,
    sampled_container_count INTEGER NOT NULL
);

-- Docker 容器资源时间序列；网络字段保存累计计数，由查询层计算速率。
CREATE TABLE IF NOT EXISTS docker_metrics_container (
    container_id TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    cpu_core_percent REAL NOT NULL,
    memory_working_set_bytes INTEGER NOT NULL,
    memory_limit_bytes INTEGER NOT NULL,
    memory_percent REAL NOT NULL,
    network_rx_bytes INTEGER NOT NULL,
    network_tx_bytes INTEGER NOT NULL,
    PRIMARY KEY (container_id, created_at)
);

CREATE INDEX IF NOT EXISTS idx_docker_metrics_container_created_at
    ON docker_metrics_container (created_at);

-- 系统监控

-- Agent 宿主机系统监控设置、历史采样与采集状态。

-- 系统监控设置表：保存历史采集开关、采样间隔与保留天数。
CREATE TABLE IF NOT EXISTS system_monitoring_settings (
    singleton_id INTEGER PRIMARY KEY CHECK (singleton_id = 1),
    history_collection_enabled INTEGER NOT NULL CHECK (history_collection_enabled IN (0, 1)),
    retention_days INTEGER NOT NULL CHECK (retention_days IN (1, 3, 7)),
    sample_interval_minutes INTEGER NOT NULL DEFAULT 5 CHECK (sample_interval_minutes BETWEEN 1 AND 1440),
    updated_at INTEGER NOT NULL
);

INSERT OR IGNORE INTO system_monitoring_settings (
    singleton_id,
    history_collection_enabled,
    retention_days,
    updated_at
) VALUES (1, 1, 7, unixepoch());

-- 保留期缩短后安排的后台清理任务。
CREATE TABLE IF NOT EXISTS system_monitoring_cleanup_tasks (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    created_at INTEGER NOT NULL,
    finished_at INTEGER,
    status TEXT NOT NULL DEFAULT 'queued',
    error TEXT
);

-- 系统监控历史采样表：保存实际采样值及采集源覆盖情况。
CREATE TABLE IF NOT EXISTS system_monitoring_samples (
    sampled_at INTEGER PRIMARY KEY,
    cpu_percent REAL,
    memory_used_bytes INTEGER,
    memory_total_bytes INTEGER,
    memory_percent REAL,
    load_average_1m REAL,
    load_average_5m REAL,
    load_average_15m REAL,
    disk_read_bytes_per_second REAL,
    disk_write_bytes_per_second REAL,
    network_receive_bytes_per_second REAL,
    network_transmit_bytes_per_second REAL,
    available_source_count INTEGER NOT NULL CHECK (available_source_count BETWEEN 0 AND 5),
    source_count INTEGER NOT NULL DEFAULT 5 CHECK (source_count = 5),
    swap_percent REAL
);

-- 系统监控采集状态表：保存最近采集尝试、成功时间与错误摘要，固定使用单例记录。
CREATE TABLE IF NOT EXISTS system_monitoring_collector_state (
    singleton_id INTEGER PRIMARY KEY CHECK (singleton_id = 1),
    last_attempted_at INTEGER,
    last_sampled_at INTEGER,
    last_error_summary TEXT
);

INSERT OR IGNORE INTO system_monitoring_collector_state (singleton_id)
VALUES (1);

-- 操作事件队列

-- Agent 操作审计持久 outbox；最终结果由 Master 统一查询。
CREATE TABLE operation_event_outbox (
    event_id TEXT PRIMARY KEY,
    event_json TEXT NOT NULL,
    created_at TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    next_attempt_at TEXT NOT NULL,
    delivered_at TEXT
);

CREATE INDEX idx_operation_event_outbox_pending
    ON operation_event_outbox (next_attempt_at, created_at, event_id)
    WHERE delivered_at IS NULL;

-- 套件代理请求的可信用户上下文；仅允许匹配的套件实例在有效期内引用。
CREATE TABLE suite_operation_contexts (
    context_id TEXT PRIMARY KEY,
    suite_id TEXT NOT NULL,
    instance_id TEXT NOT NULL,
    actor_user_id INTEGER NOT NULL,
    actor_name TEXT NOT NULL,
    client_ip TEXT NOT NULL,
    trace_id TEXT NOT NULL,
    created_at TEXT NOT NULL,
    expires_at TEXT NOT NULL
);

CREATE INDEX idx_suite_operation_contexts_expiry
    ON suite_operation_contexts (expires_at);

-- 计划任务

-- Agent 计划任务定义：保存 Master 下发的任务修订、调度规则和资源归属。
CREATE TABLE scheduled_tasks (
    task_id TEXT PRIMARY KEY,
    revision INTEGER NOT NULL CHECK(revision > 0),
    name TEXT NOT NULL CHECK(length(name) BETWEEN 1 AND 80),
    command TEXT NOT NULL CHECK(length(command) BETWEEN 1 AND 65536),
    cron_expr TEXT NOT NULL,
    time_zone TEXT NOT NULL,
    desired_state TEXT NOT NULL CHECK(desired_state IN ('enabled', 'disabled')),
    timeout_seconds INTEGER NOT NULL CHECK(timeout_seconds BETWEEN 1 AND 86400),
    prevent_overlap INTEGER NOT NULL CHECK(prevent_overlap IN (0, 1)),
    ownership_kind TEXT NOT NULL CHECK(ownership_kind IN ('custom', 'compose', 'suite', 'system')),
    owner_id TEXT,
    owner_name TEXT,
    manager_path TEXT,
    last_run_at TEXT,
    next_run_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX idx_agent_scheduled_tasks_due
    ON scheduled_tasks(desired_state, next_run_at, task_id);

-- Agent 计划任务运行记录：保存本地进程生命周期、取消请求和防重入占用状态。
CREATE TABLE task_runs (
    run_id TEXT PRIMARY KEY,
    task_id TEXT NOT NULL,
    trigger_source TEXT NOT NULL CHECK(trigger_source IN ('schedule', 'manual', 'batch')),
    status TEXT NOT NULL CHECK(status IN (
        'queued', 'starting', 'running', 'cancelling', 'succeeded', 'failed', 'timed_out', 'cancelled'
    )),
    phase TEXT,
    queued_at TEXT NOT NULL,
    started_at TEXT,
    finished_at TEXT,
    exit_code INTEGER,
    error_code TEXT,
    error_summary TEXT,
    output_size_bytes INTEGER NOT NULL DEFAULT 0 CHECK(output_size_bytes >= 0),
    output_truncated INTEGER NOT NULL DEFAULT 0 CHECK(output_truncated IN (0, 1)),
    overlap_guard TEXT,
    cancel_requested INTEGER NOT NULL DEFAULT 0 CHECK(cancel_requested IN (0, 1)),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    FOREIGN KEY(task_id) REFERENCES scheduled_tasks(task_id) ON DELETE CASCADE
);

CREATE INDEX idx_agent_task_runs_task
    ON task_runs(task_id, queued_at DESC, run_id DESC);
CREATE INDEX idx_agent_task_runs_active
    ON task_runs(status, updated_at)
    WHERE status IN ('queued', 'starting', 'running', 'cancelling');
CREATE UNIQUE INDEX idx_agent_task_runs_overlap_guard
    ON task_runs(overlap_guard)
    WHERE overlap_guard IS NOT NULL AND status IN ('queued', 'starting', 'running', 'cancelling');

-- Agent 计划任务运行输出：以固定上限保存 stdout 和 stderr 的合并输出。
CREATE TABLE task_run_outputs (
    run_id TEXT PRIMARY KEY,
    content BLOB NOT NULL,
    size_bytes INTEGER NOT NULL CHECK(size_bytes >= 0 AND size_bytes <= 262144),
    truncated INTEGER NOT NULL CHECK(truncated IN (0, 1)),
    updated_at TEXT NOT NULL,
    FOREIGN KEY(run_id) REFERENCES task_runs(run_id) ON DELETE CASCADE
);

-- Agent 运行上报箱：持久化等待 Master 确认的幂等运行状态和结果。
CREATE TABLE task_run_outbox (
    run_id TEXT PRIMARY KEY,
    payload TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0 CHECK(attempts >= 0),
    last_attempt_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    FOREIGN KEY(run_id) REFERENCES task_runs(run_id) ON DELETE CASCADE
);

-- Agent 操作回执：记录已处理的 Master operationId，保证重复下发安全幂等。
CREATE TABLE scheduled_task_operation_receipts (
    operation_id TEXT PRIMARY KEY,
    task_id TEXT NOT NULL,
    operation_kind TEXT NOT NULL,
    completed_at TEXT NOT NULL
);

-- 文件

-- 文件操作任务和可恢复传输；不保存文件内容、Token 或完整请求体。

CREATE TABLE file_operation_tasks (
    id TEXT PRIMARY KEY,
    node_id TEXT NOT NULL,
    idempotency_key TEXT NOT NULL UNIQUE,
    operation TEXT NOT NULL CHECK (operation IN ('copy', 'move', 'remove')),
    status TEXT NOT NULL CHECK (
        status IN ('queued', 'running', 'cancelling', 'succeeded', 'failed', 'cancelled')
    ),
    stage TEXT NOT NULL CHECK (
        stage IN (
            'validating', 'preparing', 'copying', 'moving', 'deleting',
            'rollingBack', 'cleaningUp', 'completed', 'failed', 'cancelled', 'interrupted'
        )
    ),
    progress_percent INTEGER NOT NULL DEFAULT 0 CHECK (
        progress_percent >= 0 AND progress_percent <= 100
    ),
    total_item_count INTEGER NOT NULL,
    completed_item_count INTEGER NOT NULL DEFAULT 0,
    failed_item_count INTEGER NOT NULL DEFAULT 0,
    total_bytes INTEGER NOT NULL DEFAULT 0,
    processed_bytes INTEGER NOT NULL DEFAULT 0,
    target_directory TEXT,
    recursive INTEGER NOT NULL CHECK (recursive IN (0, 1)),
    actor_name TEXT NOT NULL,
    client_ip TEXT,
    trace_id TEXT,
    error_summary TEXT,
    cleanup_warning TEXT,
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    started_at INTEGER,
    finished_at INTEGER
);

CREATE INDEX idx_file_operation_tasks_active_created
    ON file_operation_tasks (created_at)
    WHERE status IN ('queued', 'running', 'cancelling');

CREATE TABLE file_operation_task_items (
    task_id TEXT NOT NULL,
    ordinal INTEGER NOT NULL,
    source_path TEXT NOT NULL,
    expected_revision TEXT,
    target_path TEXT,
    planned_bytes INTEGER NOT NULL DEFAULT 0,
    status TEXT NOT NULL DEFAULT 'pending' CHECK (
        status IN ('pending', 'running', 'succeeded', 'failed', 'cancelled')
    ),
    error_code TEXT,
    error_summary TEXT,
    PRIMARY KEY (task_id, ordinal),
    FOREIGN KEY (task_id) REFERENCES file_operation_tasks(id) ON DELETE CASCADE
);

CREATE TABLE file_transfers (
    id TEXT PRIMARY KEY,
    node_id TEXT NOT NULL,
    direction TEXT NOT NULL CHECK (direction IN ('upload', 'download')),
    status TEXT NOT NULL CHECK (
        status IN ('created', 'receiving', 'ready', 'streaming', 'completed', 'failed', 'cancelled', 'expired')
    ),
    path TEXT NOT NULL,
    temporary_path TEXT,
    size_bytes INTEGER NOT NULL,
    transferred_bytes INTEGER NOT NULL DEFAULT 0,
    revision TEXT,
    sha256 TEXT,
    actor_name TEXT NOT NULL,
    client_ip TEXT,
    trace_id TEXT,
    error_summary TEXT,
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    updated_at INTEGER NOT NULL DEFAULT (unixepoch()),
    expires_at INTEGER NOT NULL
);

CREATE INDEX idx_file_transfers_active_expires
    ON file_transfers (expires_at)
    WHERE status IN ('created', 'receiving', 'ready', 'streaming');

-- 进程

-- 进程信号请求事实：用于幂等、终态查询与 Agent 重启后的不确定结果恢复。
CREATE TABLE process_signal_operations (
    idempotency_key TEXT PRIMARY KEY NOT NULL,
    process_id TEXT NOT NULL,
    pid INTEGER,
    process_name TEXT,
    signal TEXT NOT NULL CHECK (signal IN ('term', 'kill')),
    status TEXT NOT NULL CHECK (status IN ('submitting', 'delivered', 'failed', 'outcome_unknown')),
    delivered_at TEXT,
    error_code TEXT,
    error_summary TEXT,
    actor_name TEXT NOT NULL,
    client_ip TEXT NOT NULL,
    trace_id TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

-- 脚本运行

-- 脚本运行：保存 Master 下发的不可变脚本快照、生命周期和取消请求。
CREATE TABLE script_runs (
    run_id TEXT PRIMARY KEY,
    script_id TEXT NOT NULL,
    script_name TEXT NOT NULL,
    script_revision INTEGER NOT NULL CHECK(script_revision > 0),
    source_sha256 TEXT NOT NULL CHECK(length(source_sha256) = 64),
    source_content TEXT NOT NULL CHECK(length(CAST(source_content AS BLOB)) BETWEEN 1 AND 262144),
    timeout_seconds INTEGER NOT NULL CHECK(timeout_seconds BETWEEN 1 AND 86400),
    status TEXT NOT NULL CHECK(status IN ('queued', 'starting', 'running', 'cancelling', 'succeeded', 'failed', 'timed_out', 'cancelled')),
    phase TEXT,
    queued_at TEXT NOT NULL,
    started_at TEXT,
    finished_at TEXT,
    exit_code INTEGER,
    error_code TEXT,
    error_summary TEXT,
    cancel_requested INTEGER NOT NULL DEFAULT 0 CHECK(cancel_requested IN (0, 1)),
    attached_at TEXT,
    overlap_guard TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE UNIQUE INDEX idx_agent_script_runs_overlap_guard
    ON script_runs(overlap_guard)
    WHERE overlap_guard IS NOT NULL AND status IN ('queued', 'starting', 'running', 'cancelling');
CREATE INDEX idx_agent_script_runs_active
    ON script_runs(status, updated_at)
    WHERE status IN ('queued', 'starting', 'running', 'cancelling');

-- 脚本运行上报箱：在 Master 确认前可靠保留最新运行事实。
CREATE TABLE script_run_outbox (
    run_id TEXT PRIMARY KEY,
    payload TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0 CHECK(attempts >= 0),
    last_attempt_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    FOREIGN KEY(run_id) REFERENCES script_runs(run_id) ON DELETE CASCADE
);

-- 磁盘

-- Veydeck 受管数据卷：仅记录由本模块创建或显式接管的 ext4 文件系统。
CREATE TABLE managed_disk_volumes (
    volume_id TEXT PRIMARY KEY, -- UUIDv7 数据卷标识。
    disk_id TEXT NOT NULL, -- 提交时不透明磁盘标识。
    disk_fingerprint TEXT NOT NULL, -- 最近确认的稳定设备指纹。
    partition_id TEXT NOT NULL, -- PARTUUID 派生的分区标识。
    filesystem_uuid TEXT NOT NULL UNIQUE, -- ext4 文件系统 UUID。
    mount_name TEXT COLLATE NOCASE UNIQUE, -- 已分配的 /mnt 下一级目录名称；未挂载时为空。
    mount_path TEXT UNIQUE, -- 已分配的规范化绝对挂载路径；未挂载时为空。
    desired_state TEXT NOT NULL CHECK (desired_state IN ('mounted', 'unmounted')), -- 期望挂载状态。
    runtime_state TEXT NOT NULL CHECK (runtime_state IN ('mounted', 'unmounted', 'unavailable', 'conflict')), -- 最近观测到的实际状态。
    created_at TEXT NOT NULL, -- RFC 3339 UTC 创建时间。
    updated_at TEXT NOT NULL -- RFC 3339 UTC 更新时间。
);

-- Agent 磁盘操作事实：保存执行阶段、设备锁和重启恢复检查点。
CREATE TABLE disk_operations (
    operation_id TEXT PRIMARY KEY, -- Master 生成的 UUIDv7 操作标识。
    node_id TEXT NOT NULL, -- 操作声明的节点标识。
    kind TEXT NOT NULL CHECK (kind IN ('createPartition', 'eraseAndCreatePartition', 'formatPartition', 'adoptFilesystem', 'adoptMounted', 'mountVolume', 'unmountVolume', 'changeMountLocation', 'removeManagedVolume')), -- 操作类型。
    request_json TEXT NOT NULL, -- 已校验领域请求。
    target_lock_key TEXT NOT NULL, -- 磁盘或数据卷的互斥锁键。
    mount_lock_key TEXT, -- 新建或接管时不区分大小写的挂载名称互斥键。
    status TEXT NOT NULL CHECK (status IN ('queued', 'validating', 'preparing', 'applying', 'verifying', 'canceling', 'succeeded', 'partial', 'failed', 'canceled')), -- 当前状态。
    phase TEXT, -- 非终态阶段。
    target_json TEXT NOT NULL DEFAULT '{}', -- 安全目标摘要。
    checkpoint_json TEXT NOT NULL DEFAULT '{}', -- 重启恢复所需的最小检查点。
    completed_steps INTEGER NOT NULL DEFAULT 0 CHECK (completed_steps >= 0), -- 已完成步骤数。
    total_steps INTEGER NOT NULL DEFAULT 0 CHECK (total_steps >= 0), -- 总步骤数。
    cancel_requested INTEGER NOT NULL DEFAULT 0 CHECK (cancel_requested IN (0, 1)), -- 安全取消请求。
    error_code TEXT, -- 稳定领域错误码。
    error_summary TEXT, -- 不含命令输出的错误摘要。
    warning_summary TEXT, -- partial 或恢复提示。
    created_at TEXT NOT NULL, -- RFC 3339 UTC 创建时间。
    updated_at TEXT NOT NULL, -- RFC 3339 UTC 更新时间。
    finished_at TEXT -- RFC 3339 UTC 终态时间。
);

-- 同一目标只允许一个非终态操作，防止并发破坏块设备。
CREATE UNIQUE INDEX idx_disk_operations_active_target
    ON disk_operations(target_lock_key)
    WHERE status IN ('queued', 'validating', 'preparing', 'applying', 'verifying', 'canceling');

-- 不同磁盘并发创建时也不能竞争同一挂载名称。
CREATE UNIQUE INDEX idx_disk_operations_active_mount
    ON disk_operations(mount_lock_key COLLATE NOCASE)
    WHERE mount_lock_key IS NOT NULL
      AND status IN ('queued', 'validating', 'preparing', 'applying', 'verifying', 'canceling');

-- Agent 重启时按状态恢复未完成操作。
CREATE INDEX idx_disk_operations_active
    ON disk_operations(status, updated_at, operation_id)
    WHERE status IN ('queued', 'validating', 'preparing', 'applying', 'verifying', 'canceling');

-- 套件生命周期

-- 依赖 Agent 的套件运行意图；安装时创建，独立于容器实际状态。
CREATE TABLE suite_lifecycle (
    project_name TEXT PRIMARY KEY REFERENCES docker_compose_projects(name) ON DELETE CASCADE,
    desired_state TEXT NOT NULL DEFAULT 'disabled' CHECK (desired_state IN ('enabled', 'disabled')),
    last_error TEXT,
    updated_at INTEGER NOT NULL DEFAULT (unixepoch())
);
