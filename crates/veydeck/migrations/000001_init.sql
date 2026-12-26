-- Master 数据库初始结构与种子数据。

-- 认证

-- 用户与服务端会话。
CREATE TABLE IF NOT EXISTS users (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    username TEXT NOT NULL,
    password_hash TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'active',
    password_changed_at TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE TRIGGER IF NOT EXISTS set_users_updated_at
AFTER UPDATE ON users FOR EACH ROW
BEGIN
    UPDATE users
       SET updated_at = (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
     WHERE id = OLD.id;
END;

CREATE TABLE IF NOT EXISTS auth_sessions (
    id TEXT PRIMARY KEY,
    session_token_hash TEXT NOT NULL UNIQUE,
    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    expires_at TEXT NOT NULL,
    last_seen_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    revoked_at TEXT,
    revoked_reason TEXT,
    client_ip TEXT,
    user_agent TEXT
);

CREATE INDEX IF NOT EXISTS idx_auth_sessions_user_id ON auth_sessions (user_id);
CREATE INDEX IF NOT EXISTS idx_auth_sessions_expires_at ON auth_sessions (expires_at);
CREATE INDEX IF NOT EXISTS idx_auth_sessions_active ON auth_sessions (user_id, expires_at) WHERE revoked_at IS NULL;

-- 系统配置

-- 系统安全配置。单行宽表，id 固定为 1。
CREATE TABLE IF NOT EXISTS suite_index (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    body BLOB NOT NULL,
    signature BLOB NOT NULL,
    refreshed_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS system_config (
    -- 仅首次启动按主控版本或指定通道初始化，后续保留管理员的选择。
    upgrade_include_prerelease INTEGER CHECK (upgrade_include_prerelease IN (0,1)),
    suite_test_channel INTEGER NOT NULL DEFAULT 0 CHECK (suite_test_channel IN (0,1)),
    suite_online_enabled INTEGER NOT NULL DEFAULT 1 CHECK (suite_online_enabled IN (0,1)),
    id INTEGER PRIMARY KEY CHECK (id = 1),

    -- 当前安全入口路径，空字符串表示关闭。
    safe_entry TEXT NOT NULL DEFAULT '',
    -- 是否启用密码复杂度校验：0 关闭，1 开启。
    password_complexity INTEGER NOT NULL DEFAULT 0,

    -- 授权访问 IP 或 CIDR 列表，JSON 数组。
    allowed_ips TEXT NOT NULL DEFAULT '[]',
    -- 是否启用域名绑定：0 关闭，1 开启。
    domain_binding_enabled INTEGER NOT NULL DEFAULT 0,
    -- 允许访问服务的绑定域名列表，JSON 数组。
    bound_domains TEXT NOT NULL DEFAULT '[]',

    -- 密码过期天数，0 表示不过期。
    password_expires_days INTEGER NOT NULL DEFAULT 0,
    -- 触发登录锁定的失败次数。
    login_lockout_threshold INTEGER NOT NULL DEFAULT 5,
    -- 登录锁定时长，单位分钟。
    login_lockout_minutes INTEGER NOT NULL DEFAULT 15,
    -- 是否启用验证码功能：0 关闭，1 开启。
    captcha_enabled INTEGER NOT NULL DEFAULT 1,

    -- 两步验证总开关：0 关闭，1 开启。
    two_factor_enabled INTEGER NOT NULL DEFAULT 0,
    -- 启用的两步验证方式列表，JSON 数组。
    two_factor_methods TEXT NOT NULL DEFAULT '[]',
    -- TOTP 发行方名称。
    totp_issuer TEXT NOT NULL DEFAULT 'Veydeck',

    -- 通行密钥登录开关：0 关闭，1 开启。
    passkey_enabled INTEGER NOT NULL DEFAULT 0,
    -- 通行密钥策略配置，JSON 对象。
    passkey_policy TEXT NOT NULL DEFAULT '{}',

    -- API 接口访问总开关：0 关闭，1 开启。
    api_access_enabled INTEGER NOT NULL DEFAULT 0,
    -- API Token 认证开关：0 关闭，1 开启。
    api_token_enabled INTEGER NOT NULL DEFAULT 0,
    -- API Token 默认过期天数，0 表示不过期。
    api_token_expires_days INTEGER NOT NULL DEFAULT 0,
    -- API CORS 授权来源列表，JSON 数组。
    api_allowed_origins TEXT NOT NULL DEFAULT '[]',
    -- API 限流策略配置，JSON 对象。
    api_rate_limit TEXT NOT NULL DEFAULT '{}',

    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

INSERT OR IGNORE INTO system_config (id) VALUES (1);

CREATE TRIGGER IF NOT EXISTS set_system_config_updated_at
AFTER UPDATE ON system_config FOR EACH ROW
BEGIN
    UPDATE system_config
       SET updated_at = (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
     WHERE id = OLD.id;
END;

-- 节点

-- 节点资产、注册、会话、观测和节点任务。
CREATE TABLE IF NOT EXISTS nodes (
    node_id TEXT PRIMARY KEY,
    tenant_id TEXT,
    name TEXT NOT NULL,
    normalized_name TEXT NOT NULL,
    group_name TEXT NOT NULL DEFAULT 'default',
    labels TEXT NOT NULL DEFAULT '[]',
    description TEXT,
    status TEXT NOT NULL DEFAULT 'draft' CHECK (
        status IN (
            'draft',
            'deploying',
            'deploy_failed',
            'awaiting_registration',
            'registered',
            'online',
            'degraded',
            'offline',
            'unreachable',
            'conflict',
            'retired'
        )
    ),
    desired_role TEXT,
    schedulable INTEGER NOT NULL DEFAULT 1 CHECK (schedulable IN (0, 1)),
    metadata TEXT NOT NULL DEFAULT '{}',
    -- 平台信息只由注册流程写入，离线后保留，不允许编辑节点资料时覆盖。
    upgrade_platform TEXT CHECK (upgrade_platform IN ('linux-x86_64', 'linux-aarch64')),
    registered_at TEXT,
    last_seen_at TEXT,
    last_probe_at TEXT,
    last_deploy_at TEXT,
    retired_at TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_nodes_normalized_name ON nodes (normalized_name);
CREATE INDEX IF NOT EXISTS idx_nodes_status ON nodes (status);
CREATE INDEX IF NOT EXISTS idx_nodes_group_name ON nodes (group_name);

CREATE TRIGGER IF NOT EXISTS set_nodes_updated_at
AFTER UPDATE ON nodes FOR EACH ROW
BEGIN
    UPDATE nodes
       SET updated_at = (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
     WHERE node_id = OLD.node_id;
END;

CREATE TABLE IF NOT EXISTS node_provisioning (
    provisioning_id TEXT PRIMARY KEY,
    node_id TEXT NOT NULL UNIQUE,
    deploy_method TEXT NOT NULL,
    ssh_addr TEXT,
    ssh_port INTEGER,
    ssh_user TEXT,
    ssh_auth_mode TEXT,
    ssh_password_ciphertext TEXT,
    ssh_private_key_ciphertext TEXT,
    ssh_private_key_passphrase_ciphertext TEXT,
    install_dir TEXT NOT NULL DEFAULT '/opt/veydeck',
    systemd_service_name TEXT NOT NULL DEFAULT 'veydeck-agent.service',
    -- 节点实际回连主控使用的 URL，用于多网卡、跨网段和 NAT 场景下生成节点侧制品下载地址。
    veydeck_url TEXT,
    revision INTEGER NOT NULL DEFAULT 1 CHECK (revision > 0),
    validated_revision INTEGER,
    precheck_valid_until TEXT,
    last_deploy_task_id TEXT,
    last_deploy_result_status TEXT,
    last_deploy_error_summary TEXT,
    last_deploy_at TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    FOREIGN KEY (node_id) REFERENCES nodes(node_id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_node_provisioning_last_deploy_at ON node_provisioning (last_deploy_at);

CREATE TRIGGER IF NOT EXISTS set_node_provisioning_updated_at
AFTER UPDATE ON node_provisioning FOR EACH ROW
BEGIN
    UPDATE node_provisioning
       SET updated_at = (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
     WHERE provisioning_id = OLD.provisioning_id;
END;

CREATE TABLE IF NOT EXISTS node_enrollments (
    enrollment_id TEXT PRIMARY KEY,
    node_id TEXT NOT NULL,
    token_hash TEXT NOT NULL,
    token_status TEXT NOT NULL CHECK (
        token_status IN ('issued', 'used', 'expired', 'revoked')
    ),
    expires_at TEXT NOT NULL,
    first_used_at TEXT,
    last_used_at TEXT,
    revoked_at TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    FOREIGN KEY (node_id) REFERENCES nodes(node_id) ON DELETE CASCADE
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_node_enrollments_token_hash ON node_enrollments (token_hash);
CREATE INDEX IF NOT EXISTS idx_node_enrollments_node_id ON node_enrollments (node_id);
CREATE INDEX IF NOT EXISTS idx_node_enrollments_status_expires_at ON node_enrollments (token_status, expires_at);

CREATE TRIGGER IF NOT EXISTS set_node_enrollments_updated_at
AFTER UPDATE ON node_enrollments FOR EACH ROW
BEGIN
    UPDATE node_enrollments
       SET updated_at = (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
     WHERE enrollment_id = OLD.enrollment_id;
END;

CREATE TABLE IF NOT EXISTS node_identities (
    signing_public_key TEXT,
    register_sequence INTEGER NOT NULL DEFAULT 0,
    identity_id TEXT PRIMARY KEY,
    node_id TEXT NOT NULL,
    agent_id TEXT NOT NULL,
    certificate_serial_number TEXT,
    certificate_fingerprint TEXT NOT NULL,
    certificate_status TEXT NOT NULL CHECK (
        certificate_status IN ('active', 'rotating', 'revoked', 'expired')
    ),
    public_key_algorithm TEXT NOT NULL,
    certificate_issued_at TEXT,
    certificate_expires_at TEXT,
    rotated_at TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    FOREIGN KEY (node_id) REFERENCES nodes(node_id) ON DELETE CASCADE
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_node_identities_agent_id ON node_identities (agent_id);
CREATE UNIQUE INDEX IF NOT EXISTS idx_node_identities_certificate_fingerprint ON node_identities (certificate_fingerprint);
CREATE INDEX IF NOT EXISTS idx_node_identities_status_expires_at ON node_identities (certificate_status, certificate_expires_at);

CREATE TRIGGER IF NOT EXISTS set_node_identities_updated_at
AFTER UPDATE ON node_identities FOR EACH ROW
BEGIN
    UPDATE node_identities
       SET updated_at = (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
     WHERE identity_id = OLD.identity_id;
END;

CREATE TABLE IF NOT EXISTS node_sessions (
    session_id TEXT PRIMARY KEY,
    node_id TEXT NOT NULL,
    agent_id TEXT NOT NULL,
    lease_id TEXT NOT NULL,
    server_name TEXT,
    registered_at TEXT NOT NULL,
    lease_expires_at TEXT NOT NULL,
    last_heartbeat_at TEXT,
    heartbeat_sequence INTEGER NOT NULL DEFAULT 0,
    last_seen_at TEXT,
    status TEXT NOT NULL CHECK (
        status IN ('active', 'draining', 'closed', 'expired', 'superseded')
    ),
    close_reason TEXT,
    closed_at TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    FOREIGN KEY (node_id) REFERENCES nodes(node_id) ON DELETE CASCADE,
    FOREIGN KEY (agent_id) REFERENCES node_identities(agent_id) ON DELETE RESTRICT
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_node_sessions_lease_id ON node_sessions (lease_id);
CREATE INDEX IF NOT EXISTS idx_node_sessions_agent_id ON node_sessions (agent_id);
CREATE INDEX IF NOT EXISTS idx_node_sessions_status_lease_expires_at ON node_sessions (status, lease_expires_at);
CREATE UNIQUE INDEX IF NOT EXISTS idx_node_sessions_active_node_id ON node_sessions (node_id) WHERE status = 'active';

CREATE TABLE IF NOT EXISTS node_session_command_access (
    session_id TEXT PRIMARY KEY,
    transport TEXT NOT NULL CHECK (transport IN ('uds', 'reverse')),
    credential_ciphertext TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    FOREIGN KEY (session_id) REFERENCES node_sessions(session_id) ON DELETE CASCADE
);

CREATE TRIGGER IF NOT EXISTS set_node_sessions_updated_at
AFTER UPDATE ON node_sessions FOR EACH ROW
BEGIN
    UPDATE node_sessions
       SET updated_at = (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
     WHERE session_id = OLD.session_id;
END;

CREATE TABLE IF NOT EXISTS node_observations (
    observation_id TEXT PRIMARY KEY,
    node_id TEXT NOT NULL,
    session_id TEXT,
    source TEXT NOT NULL CHECK (
        source IN ('heartbeat', 'probe', 'manual_check')
    ),
    system_snapshot TEXT,
    docker_snapshot TEXT,
    probe_result TEXT,
    observed_at TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    FOREIGN KEY (node_id) REFERENCES nodes(node_id) ON DELETE CASCADE,
    FOREIGN KEY (session_id) REFERENCES node_sessions(session_id) ON DELETE SET NULL
);

CREATE INDEX IF NOT EXISTS idx_node_observations_node_id_observed_at ON node_observations (node_id, observed_at);
CREATE INDEX IF NOT EXISTS idx_node_observations_session_id ON node_observations (session_id);

CREATE TRIGGER IF NOT EXISTS set_node_observations_updated_at
AFTER UPDATE ON node_observations FOR EACH ROW
BEGIN
    UPDATE node_observations
       SET updated_at = (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
     WHERE observation_id = OLD.observation_id;
END;

CREATE TABLE IF NOT EXISTS node_tasks (
    task_id TEXT PRIMARY KEY,
    node_id TEXT NOT NULL,
    task_type TEXT NOT NULL,
    started_at TEXT,
    finished_at TEXT,
    status TEXT NOT NULL CHECK (
        status IN ('queued', 'running', 'cancel_requested', 'succeeded', 'failed', 'canceled')
    ),
    phase TEXT NOT NULL DEFAULT 'queued',
    progress_percent INTEGER CHECK (
        progress_percent IS NULL OR progress_percent BETWEEN 0 AND 100
    ),
    progress_logs TEXT NOT NULL DEFAULT '[]',
    cancellable INTEGER NOT NULL DEFAULT 0 CHECK (cancellable IN (0, 1)),
    result_summary TEXT,
    error_code TEXT,
    error_summary TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    FOREIGN KEY (node_id) REFERENCES nodes(node_id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_node_tasks_node_id_created_at ON node_tasks (node_id, created_at DESC);
CREATE UNIQUE INDEX IF NOT EXISTS idx_node_tasks_one_active_per_node
    ON node_tasks (node_id)
    WHERE status IN ('queued', 'running', 'cancel_requested');

CREATE TRIGGER IF NOT EXISTS set_node_tasks_updated_at
AFTER UPDATE ON node_tasks FOR EACH ROW
BEGIN
    UPDATE node_tasks
       SET updated_at = (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
     WHERE task_id = OLD.task_id;
END;

-- 桌面应用

-- 桌面应用注册表与用户桌面配置。
CREATE TABLE IF NOT EXISTS apps (
    app_id TEXT PRIMARY KEY,
    i18n_title_key TEXT NOT NULL,
    icon TEXT NOT NULL,
    default_width INTEGER NOT NULL,
    default_height INTEGER NOT NULL,
    min_width INTEGER NOT NULL,
    min_height INTEGER NOT NULL,
    hidden INTEGER NOT NULL DEFAULT 0,
    sort_order INTEGER NOT NULL DEFAULT 0,
    app_type TEXT NOT NULL DEFAULT 'builtin', -- 应用来源类型，例如内置应用、套件应用或系统入口。
    source_id TEXT, -- 来源标识，套件应用可记录 suite_id 或实例 ID。
    metadata TEXT NOT NULL DEFAULT '{}', -- 应用窗口、权限和展示策略的扩展配置。
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE TRIGGER IF NOT EXISTS set_apps_updated_at
AFTER UPDATE ON apps FOR EACH ROW
BEGIN
    UPDATE apps
       SET updated_at = (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
     WHERE app_id = OLD.app_id;
END;

CREATE TABLE IF NOT EXISTS desktop_apps (
    node_id TEXT NOT NULL DEFAULT 'local',
    app_id TEXT NOT NULL,
    sort_order INTEGER NOT NULL DEFAULT 0,
    pinned INTEGER NOT NULL DEFAULT 0,
    visible INTEGER NOT NULL DEFAULT 1,
    metadata TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    PRIMARY KEY (node_id, app_id)
);

CREATE INDEX IF NOT EXISTS idx_desktop_apps_node_sort
    ON desktop_apps (node_id, sort_order, app_id);

CREATE TRIGGER IF NOT EXISTS set_desktop_apps_updated_at
AFTER UPDATE ON desktop_apps FOR EACH ROW
BEGIN
    UPDATE desktop_apps
       SET updated_at = (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
     WHERE node_id = OLD.node_id
       AND app_id = OLD.app_id;
END;

INSERT OR IGNORE INTO apps (
    app_id,
    i18n_title_key,
    icon,
    default_width,
    default_height,
    min_width,
    min_height,
    hidden,
    sort_order
)
VALUES
    ('suite-center', 'app.suiteCenter.appName', '/images/apps/suite-center.png', 1120, 760, 900, 620, 0, 10),
    ('node-manager', 'app.nodes.appName', '/images/apps/node-manager.png', 1024, 720, 860, 560, 0, 20),
    ('docker-manager', 'app.docker.appName', '/images/apps/docker-manager.png', 1024, 720, 860, 560, 0, 30),
    ('system-monitor', 'app.systemMonitor.appName', '/images/apps/system-monitor.png', 1024, 720, 860, 560, 0, 40),
    ('terminal', 'app.terminal.appName', '/images/apps/terminal.png', 1024, 720, 860, 560, 0, 50),
    ('file-manager', 'app.fileManager.appName', '/images/apps/file-manager.png', 1024, 720, 860, 560, 0, 60),
    ('file-editor', 'app.fileEditor.appName', '/images/apps/file-editor.png', 1024, 720, 860, 560, 0, 70),
    ('process-manager', 'app.processManager.appName', '/images/apps/process-manager.png', 1024, 720, 860, 560, 0, 80),
    ('disk-manager', 'app.diskManager.appName', '/images/apps/disk-manager.png', 1024, 720, 860, 560, 0, 90),
    ('firewall-manager', 'app.firewallManager.appName', '/images/apps/firewall-manager.png', 1024, 720, 860, 560, 0, 100),
    ('task-scheduler', 'app.taskScheduler.appName', '/images/apps/task-scheduler.png', 1024, 720, 860, 560, 0, 110),
    ('script-manager', 'app.scriptManager.appName', '/images/apps/script-manager.png', 1024, 720, 860, 560, 0, 120),
    ('operation-log', 'app.operationLog.appName', '/images/apps/platform-log.png', 1024, 720, 860, 560, 0, 130),
    ('runtime-log', 'app.runtimeLog.appName', '/images/apps/runtime-log.png', 1024, 720, 860, 560, 0, 140),
    ('notification-center', 'app.notificationCenter.appName', '/images/apps/notification-center.png', 1024, 720, 860, 560, 0, 150),
    ('settings', 'app.settings.appName', '/images/apps/settings.png', 1024, 720, 860, 560, 0, 160);

-- 套件

-- Compose 套件中心：套件目录、实例和应用入口。
CREATE TABLE IF NOT EXISTS suite_catalog (
    suite_id TEXT PRIMARY KEY,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

-- 每份版本包不可变，实例必须引用明确的包身份。
CREATE TABLE IF NOT EXISTS suite_packages (
    package_id TEXT PRIMARY KEY,
    suite_id TEXT NOT NULL REFERENCES suite_catalog(suite_id) ON DELETE RESTRICT,
    version TEXT NOT NULL,
    name TEXT NOT NULL,
    summary TEXT NOT NULL DEFAULT '',
    manifest_json TEXT NOT NULL,
    package_json TEXT NOT NULL,
    checksum TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'available',
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    UNIQUE (suite_id, version),
    UNIQUE (package_id, suite_id, version)
);

CREATE TRIGGER IF NOT EXISTS suite_packages_immutable
BEFORE UPDATE ON suite_packages
BEGIN
    SELECT RAISE(ABORT, 'suite packages are immutable');
END;

CREATE TABLE IF NOT EXISTS suite_instances (
    instance_id TEXT PRIMARY KEY,
    suite_id TEXT NOT NULL,
    package_id TEXT NOT NULL,
    version TEXT NOT NULL,
    platform_contract_version INTEGER NOT NULL CHECK (platform_contract_version >= 1),
    node_id TEXT NOT NULL,
    compose_project_name TEXT NOT NULL,
    status TEXT NOT NULL,
    config_json TEXT NOT NULL DEFAULT '{}',
    last_error TEXT,
    enabled INTEGER NOT NULL DEFAULT 0, -- 套件是否处于启用状态。
    enabled_at TEXT, -- 最近一次启用时间。
    disabled_at TEXT, -- 最近一次停用时间。
    uninstalled_at TEXT, -- 套件卸载时间，保留实例记录时用于生命周期展示。
    last_started_at TEXT, -- 最近一次 Compose 启动时间。
    last_stopped_at TEXT, -- 最近一次 Compose 停止时间。
    metadata TEXT NOT NULL DEFAULT '{}', -- 套件实例运行、桌面恢复和扩展状态信息。
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    FOREIGN KEY (package_id, suite_id, version) REFERENCES suite_packages(package_id, suite_id, version) ON DELETE RESTRICT
);

CREATE TRIGGER IF NOT EXISTS set_suite_instances_updated_at
AFTER UPDATE ON suite_instances FOR EACH ROW
BEGIN
    UPDATE suite_instances
       SET updated_at = (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
     WHERE instance_id = OLD.instance_id;
END;

CREATE TABLE IF NOT EXISTS suite_app_entries (
    app_id TEXT PRIMARY KEY,
    suite_instance_id TEXT NOT NULL,
    node_id TEXT NOT NULL DEFAULT 'local',
    app_entry_id TEXT NOT NULL,
    title TEXT NOT NULL,
    icon TEXT NOT NULL,
    entry_type TEXT NOT NULL,
    entry_target TEXT NOT NULL,
    i18n_title_key TEXT, -- 应用入口标题国际化键，存在时优先用于界面渲染。
    default_width INTEGER NOT NULL DEFAULT 1024,
    default_height INTEGER NOT NULL DEFAULT 720,
    min_width INTEGER NOT NULL DEFAULT 860,
    min_height INTEGER NOT NULL DEFAULT 560,
    sort_order INTEGER NOT NULL DEFAULT 10000,
    enabled INTEGER NOT NULL DEFAULT 1,
    metadata TEXT NOT NULL DEFAULT '{}', -- 入口窗口策略、权限和展示扩展信息。
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    UNIQUE (suite_instance_id, app_entry_id),
    FOREIGN KEY (suite_instance_id) REFERENCES suite_instances(instance_id) ON DELETE CASCADE
);

CREATE TRIGGER IF NOT EXISTS set_suite_app_entries_updated_at
AFTER UPDATE ON suite_app_entries FOR EACH ROW
BEGIN
    UPDATE suite_app_entries
       SET updated_at = (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
     WHERE app_id = OLD.app_id;
END;

CREATE UNIQUE INDEX IF NOT EXISTS idx_suite_instances_suite_node
    ON suite_instances (suite_id, node_id);

CREATE INDEX IF NOT EXISTS idx_suite_instances_node
    ON suite_instances (node_id);

CREATE INDEX IF NOT EXISTS idx_suite_app_entries_node
    ON suite_app_entries (node_id, enabled);

-- 升级

-- 在线升级发布、计划、目标、事件和下载令牌。
CREATE TABLE IF NOT EXISTS upgrade_releases (
    release_id TEXT PRIMARY KEY,
    version TEXT NOT NULL UNIQUE,
    tag_name TEXT NOT NULL,
    channel TEXT NOT NULL CHECK (channel IN ('stable', 'prerelease')),
    source TEXT NOT NULL DEFAULT 'github',
    release_url TEXT NOT NULL,
    assets TEXT NOT NULL DEFAULT '[]',
    checksum_status TEXT NOT NULL CHECK (
        checksum_status IN ('unknown', 'missing', 'verified', 'failed')
    ) DEFAULT 'unknown',
    signature_status TEXT NOT NULL CHECK (
        signature_status IN ('unknown', 'missing', 'verified', 'failed')
    ) DEFAULT 'unknown',
    supported_suite_contract_versions TEXT NOT NULL,
    -- 契约版本 1 的旧版本可能只支持 HTTP，独立记录已验证制品的入口能力。
    suite_entry_https INTEGER NOT NULL DEFAULT 0,
    synced_at TEXT NOT NULL,
    published_at TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE INDEX IF NOT EXISTS idx_upgrade_releases_channel_version
    ON upgrade_releases (channel, version);

CREATE TRIGGER IF NOT EXISTS set_upgrade_releases_updated_at
AFTER UPDATE ON upgrade_releases FOR EACH ROW
BEGIN
    UPDATE upgrade_releases
       SET updated_at = (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
     WHERE release_id = OLD.release_id;
END;

CREATE TABLE IF NOT EXISTS upgrade_plans (
    plan_id TEXT PRIMARY KEY,
    target_version TEXT NOT NULL,
    component TEXT NOT NULL CHECK (component IN ('controller', 'agent', 'cluster')),
    scope TEXT NOT NULL DEFAULT '{}',
    strategy TEXT NOT NULL DEFAULT '{}',
    status TEXT NOT NULL CHECK (
        status IN ('draft', 'running', 'paused', 'succeeded', 'failed', 'canceled')
    ) DEFAULT 'draft',
    requested_by_user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    requested_by TEXT NOT NULL,
    client_ip TEXT,
    trace_id TEXT,
    started_at TEXT,
    finished_at TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE INDEX IF NOT EXISTS idx_upgrade_plans_status_created_at
    ON upgrade_plans (status, created_at);

CREATE TRIGGER IF NOT EXISTS set_upgrade_plans_updated_at
AFTER UPDATE ON upgrade_plans FOR EACH ROW
BEGIN
    UPDATE upgrade_plans
       SET updated_at = (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
     WHERE plan_id = OLD.plan_id;
END;

CREATE TABLE IF NOT EXISTS upgrade_targets (
    target_id TEXT PRIMARY KEY,
    plan_id TEXT NOT NULL,
    target_type TEXT NOT NULL CHECK (target_type IN ('controller', 'agent')),
    node_id TEXT,
    current_version TEXT,
    target_version TEXT NOT NULL,
    status TEXT NOT NULL CHECK (
        status IN (
            'pending',
            'deferred',
            'running',
            'succeeded',
            'failed',
            'rollbacked',
            'canceled'
        )
    ) DEFAULT 'pending',
    sub_status TEXT,
    retry_count INTEGER NOT NULL DEFAULT 0,
    error_detail TEXT,
    started_at TEXT,
    finished_at TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    FOREIGN KEY (plan_id) REFERENCES upgrade_plans(plan_id) ON DELETE CASCADE,
    FOREIGN KEY (node_id) REFERENCES nodes(node_id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_upgrade_targets_plan_status
    ON upgrade_targets (plan_id, status);
CREATE INDEX IF NOT EXISTS idx_upgrade_targets_node_status
    ON upgrade_targets (node_id, status);

CREATE TRIGGER IF NOT EXISTS set_upgrade_targets_updated_at
AFTER UPDATE ON upgrade_targets FOR EACH ROW
BEGIN
    UPDATE upgrade_targets
       SET updated_at = (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
     WHERE target_id = OLD.target_id;
END;

CREATE TABLE IF NOT EXISTS upgrade_events (
    event_id TEXT PRIMARY KEY,
    plan_id TEXT NOT NULL,
    target_id TEXT,
    event_type TEXT NOT NULL,
    message TEXT NOT NULL,
    metadata TEXT NOT NULL DEFAULT '{}',
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    FOREIGN KEY (plan_id) REFERENCES upgrade_plans(plan_id) ON DELETE CASCADE,
    FOREIGN KEY (target_id) REFERENCES upgrade_targets(target_id) ON DELETE SET NULL
);

CREATE INDEX IF NOT EXISTS idx_upgrade_events_plan_created_at
    ON upgrade_events (plan_id, created_at);

CREATE TABLE IF NOT EXISTS upgrade_artifact_tokens (
    token_id TEXT PRIMARY KEY,
    token_hash TEXT NOT NULL UNIQUE,
    plan_id TEXT NOT NULL,
    target_id TEXT NOT NULL,
    node_id TEXT,
    version TEXT NOT NULL,
    component TEXT NOT NULL CHECK (component IN ('controller', 'agent')),
    target_triple TEXT NOT NULL,
    expires_at TEXT NOT NULL,
    used_at TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    FOREIGN KEY (plan_id) REFERENCES upgrade_plans(plan_id) ON DELETE CASCADE,
    FOREIGN KEY (target_id) REFERENCES upgrade_targets(target_id) ON DELETE CASCADE,
    FOREIGN KEY (node_id) REFERENCES nodes(node_id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_upgrade_artifact_tokens_hash_expires_at
    ON upgrade_artifact_tokens (token_hash, expires_at);

-- 任务与脚本

-- 计划任务定义：保存 Master 管理的任务配置、资源归属和部署读模型。
CREATE TABLE scheduled_tasks (
    task_id TEXT PRIMARY KEY,
    name TEXT NOT NULL CHECK(length(name) BETWEEN 1 AND 80),
    name_key TEXT NOT NULL,
    description TEXT CHECK(description IS NULL OR length(description) <= 500),
    node_id TEXT NOT NULL,
    command TEXT NOT NULL CHECK(length(command) BETWEEN 1 AND 65536),
    cron_expr TEXT NOT NULL,
    time_zone TEXT NOT NULL DEFAULT 'Asia/Shanghai',
    desired_state TEXT NOT NULL CHECK(desired_state IN ('enabled', 'disabled')),
    timeout_seconds INTEGER NOT NULL CHECK(timeout_seconds BETWEEN 1 AND 86400),
    prevent_overlap INTEGER NOT NULL CHECK(prevent_overlap IN (0, 1)),
    ownership_kind TEXT NOT NULL CHECK(ownership_kind IN ('custom', 'compose', 'suite', 'system')),
    owner_id TEXT,
    owner_name TEXT,
    manager_path TEXT,
    created_by_user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    created_by_name TEXT NOT NULL,
    revision INTEGER NOT NULL DEFAULT 1 CHECK(revision > 0),
    deployment_status TEXT NOT NULL CHECK(deployment_status IN (
        'pending', 'applying', 'ready', 'waiting_for_node', 'failed', 'deleting', 'migrating'
    )),
    deployment_error_summary TEXT,
    last_synced_at TEXT,
    next_run_status TEXT NOT NULL CHECK(next_run_status IN (
        'scheduled', 'disabled', 'not_deployed', 'unavailable'
    )),
    next_run_at TEXT,
    last_run_id TEXT,
    deleted_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE(node_id, name_key)
);

CREATE INDEX idx_scheduled_tasks_custom_list
    ON scheduled_tasks(ownership_kind, deleted_at, node_id, updated_at DESC, task_id);
CREATE INDEX idx_scheduled_tasks_deployment
    ON scheduled_tasks(deployment_status, updated_at, task_id);

-- 计划任务运行记录：保存每次触发的生命周期、可信操作人上下文和输出摘要。
CREATE TABLE scheduled_task_runs (
    run_id TEXT PRIMARY KEY,
    task_id TEXT NOT NULL,
    node_id TEXT NOT NULL,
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
    actor_user_id INTEGER,
    actor_name TEXT,
    client_ip TEXT,
    trace_id TEXT,
    terminal_logged_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    FOREIGN KEY(task_id) REFERENCES scheduled_tasks(task_id) ON DELETE CASCADE
);

CREATE INDEX idx_scheduled_task_runs_task
    ON scheduled_task_runs(task_id, queued_at DESC, run_id DESC);
CREATE INDEX idx_scheduled_task_runs_active
    ON scheduled_task_runs(status, updated_at) WHERE status IN ('queued', 'starting', 'running', 'cancelling');
CREATE UNIQUE INDEX idx_scheduled_task_runs_overlap_guard
    ON scheduled_task_runs(overlap_guard)
    WHERE overlap_guard IS NOT NULL AND status IN ('queued', 'starting', 'running', 'cancelling');

-- 计划任务运行输出：保存 Master 可分页读取的有界命令输出。
CREATE TABLE scheduled_task_run_outputs (
    run_id TEXT PRIMARY KEY,
    content BLOB NOT NULL,
    size_bytes INTEGER NOT NULL CHECK(size_bytes >= 0 AND size_bytes <= 262144),
    truncated INTEGER NOT NULL CHECK(truncated IN (0, 1)),
    updated_at TEXT NOT NULL,
    FOREIGN KEY(run_id) REFERENCES scheduled_task_runs(run_id) ON DELETE CASCADE
);

-- 脚本库：保存 Master 管理的脚本正文、修订、资源归属和可信变更用户。
CREATE TABLE scripts (
    script_id TEXT PRIMARY KEY,
    name TEXT NOT NULL CHECK(length(name) BETWEEN 1 AND 80),
    name_key TEXT NOT NULL,
    description TEXT CHECK(description IS NULL OR length(description) <= 500),
    interactive INTEGER NOT NULL CHECK(interactive IN (0, 1)),
    language TEXT NOT NULL DEFAULT 'shell' CHECK(language = 'shell'),
    content TEXT NOT NULL CHECK(length(CAST(content AS BLOB)) BETWEEN 1 AND 262144),
    content_size_bytes INTEGER NOT NULL CHECK(content_size_bytes BETWEEN 1 AND 262144),
    source_sha256 TEXT NOT NULL CHECK(length(source_sha256) = 64),
    default_timeout_seconds INTEGER NOT NULL DEFAULT 300 CHECK(default_timeout_seconds BETWEEN 1 AND 86400),
    revision INTEGER NOT NULL DEFAULT 1 CHECK(revision > 0),
    ownership_kind TEXT NOT NULL DEFAULT 'custom' CHECK(ownership_kind IN ('custom', 'compose', 'suite', 'system')),
    owner_id TEXT,
    owner_name TEXT,
    manager_path TEXT,
    created_by_user_id INTEGER NOT NULL,
    created_by_name TEXT NOT NULL,
    updated_by_user_id INTEGER NOT NULL,
    updated_by_name TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE UNIQUE INDEX idx_scripts_name_key ON scripts(name_key);
CREATE INDEX idx_scripts_public_list
    ON scripts(ownership_kind, updated_at DESC, script_id);

-- 脚本运行：保存 Master 接受的幂等请求、确定脚本快照、节点和可信用户上下文。
CREATE TABLE script_runs (
    run_id TEXT PRIMARY KEY,
    idempotency_key TEXT NOT NULL UNIQUE,
    script_id TEXT NOT NULL,
    script_name TEXT NOT NULL,
    script_revision INTEGER NOT NULL CHECK(script_revision > 0),
    source_sha256 TEXT NOT NULL CHECK(length(source_sha256) = 64),
    source_content TEXT NOT NULL CHECK(length(CAST(source_content AS BLOB)) BETWEEN 1 AND 262144),
    timeout_seconds INTEGER NOT NULL CHECK(timeout_seconds BETWEEN 1 AND 86400),
    node_id TEXT NOT NULL,
    node_name TEXT NOT NULL,
    status TEXT NOT NULL CHECK(status IN ('queued', 'starting', 'running', 'cancelling', 'succeeded', 'failed', 'timed_out', 'cancelled')),
    phase TEXT,
    queued_at TEXT NOT NULL,
    started_at TEXT,
    finished_at TEXT,
    exit_code INTEGER,
    error_code TEXT,
    error_summary TEXT,
    overlap_guard TEXT,
    actor_user_id INTEGER NOT NULL,
    actor_name TEXT NOT NULL,
    client_ip TEXT NOT NULL,
    trace_id TEXT NOT NULL,
    terminal_logged_at TEXT,
    discard_requested INTEGER NOT NULL DEFAULT 0 CHECK(discard_requested IN (0, 1)),
    connection_deadline TEXT,
    attached_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    FOREIGN KEY(script_id) REFERENCES scripts(script_id) ON DELETE CASCADE
);

CREATE INDEX idx_script_runs_active
    ON script_runs(status, updated_at) WHERE status IN ('queued', 'starting', 'running', 'cancelling');
CREATE UNIQUE INDEX idx_script_runs_overlap_guard
    ON script_runs(overlap_guard)
    WHERE overlap_guard IS NOT NULL AND status IN ('queued', 'starting', 'running', 'cancelling');

-- 任务同步队列

-- 计划任务后台操作：保存部署、更新、启停、删除、迁移和批量操作的可恢复状态。
CREATE TABLE scheduled_task_operations (
    operation_id TEXT PRIMARY KEY,
    task_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('deploy', 'update', 'state_change', 'remove', 'migrate', 'batch')),
    status TEXT NOT NULL CHECK(status IN ('queued', 'running', 'cancelling', 'succeeded', 'partial', 'failed', 'cancelled')),
    phase TEXT,
    completed_steps INTEGER NOT NULL DEFAULT 0 CHECK(completed_steps >= 0),
    total_steps INTEGER NOT NULL CHECK(total_steps > 0),
    source_node_id TEXT,
    target_node_id TEXT,
    error_code TEXT,
    error_summary TEXT,
    warning_summary TEXT,
    cancel_requested INTEGER NOT NULL DEFAULT 0 CHECK(cancel_requested IN (0, 1)),
    attempts INTEGER NOT NULL DEFAULT 0 CHECK(attempts >= 0),
    last_attempt_at TEXT,
    actor_user_id INTEGER NOT NULL,
    actor_name TEXT NOT NULL,
    client_ip TEXT NOT NULL,
    trace_id TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    finished_at TEXT
);

CREATE UNIQUE INDEX idx_scheduled_task_operations_active
    ON scheduled_task_operations(task_id)
    WHERE status IN ('queued', 'running', 'cancelling');
CREATE INDEX idx_scheduled_task_operations_status
    ON scheduled_task_operations(status, updated_at, operation_id);

-- 计划任务批次：保存批量启停、运行或删除请求的总体状态和可信操作人上下文。
CREATE TABLE scheduled_task_batches (
    batch_id TEXT PRIMARY KEY,
    action TEXT NOT NULL CHECK(action IN ('enable', 'disable', 'run', 'remove')),
    status TEXT NOT NULL CHECK(status IN ('queued', 'running', 'cancelling', 'succeeded', 'partial', 'failed', 'cancelled')),
    actor_user_id INTEGER NOT NULL,
    actor_name TEXT NOT NULL,
    client_ip TEXT NOT NULL,
    trace_id TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

-- 计划任务批次明细：关联每个任务对应的运行、后台操作或安全错误摘要。
CREATE TABLE scheduled_task_batch_items (
    batch_id TEXT NOT NULL,
    task_id TEXT NOT NULL,
    run_id TEXT,
    operation_id TEXT,
    error_code TEXT,
    error_summary TEXT,
    PRIMARY KEY(batch_id, task_id),
    FOREIGN KEY(batch_id) REFERENCES scheduled_task_batches(batch_id) ON DELETE CASCADE
);

-- 操作日志

-- 操作审计事件与个人通知中心。
CREATE TABLE operation_logs (
    event_id TEXT PRIMARY KEY,
    occurred_at TEXT NOT NULL,
    module TEXT NOT NULL,
    event_code TEXT NOT NULL,
    event_label_zh TEXT,
    event_label_en TEXT,
    actor_kind TEXT NOT NULL,
    actor_user_id INTEGER NULL REFERENCES users(id) ON DELETE SET NULL,
    actor_display_name TEXT NOT NULL,
    origin_kind TEXT NOT NULL,
    origin_node_id TEXT,
    origin_node_name TEXT,
    target_kind TEXT,
    target_id TEXT,
    target_display_name TEXT,
    target_ownership TEXT,
    outcome TEXT NOT NULL,
    impact TEXT NOT NULL,
    trace_id TEXT NOT NULL,
    task_id TEXT,
    client_ip TEXT NOT NULL,
    request_method TEXT,
    route_template TEXT,
    parameters_json TEXT NOT NULL DEFAULT '{}',
    error_code TEXT,
    error_summary TEXT
);

CREATE INDEX idx_operation_logs_occurred_event
    ON operation_logs (occurred_at DESC, event_id DESC);
CREATE INDEX idx_operation_logs_module_occurred
    ON operation_logs (module, occurred_at DESC, event_id DESC);
CREATE INDEX idx_operation_logs_actor_occurred
    ON operation_logs (actor_user_id, occurred_at DESC, event_id DESC)
    WHERE actor_user_id IS NOT NULL;
CREATE INDEX idx_operation_logs_origin_occurred
    ON operation_logs (origin_node_id, occurred_at DESC, event_id DESC)
    WHERE origin_node_id IS NOT NULL;

-- Master 操作审计持久化发件箱，避免进程内队列丢失事件。
CREATE TABLE operation_event_outbox (
    event_id TEXT PRIMARY KEY,
    event_json TEXT NOT NULL,
    created_at TEXT NOT NULL,
    next_attempt_at TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    last_error TEXT,
    delivered_at TEXT
);

CREATE INDEX idx_operation_event_outbox_pending
    ON operation_event_outbox (next_attempt_at, created_at, event_id)
    WHERE delivered_at IS NULL;

CREATE INDEX idx_operation_event_outbox_delivered
    ON operation_event_outbox (delivered_at)
    WHERE delivered_at IS NOT NULL;

CREATE TABLE operation_log_items (
    event_id TEXT NOT NULL REFERENCES operation_logs(event_id) ON DELETE CASCADE,
    sequence INTEGER NOT NULL CHECK (sequence >= 1 AND sequence <= 500),
    source_kind TEXT NOT NULL,
    source_id TEXT NOT NULL,
    source_display_name TEXT,
    destination_kind TEXT,
    destination_id TEXT,
    destination_display_name TEXT,
    status TEXT NOT NULL CHECK (status IN ('pending', 'running', 'succeeded', 'failed', 'canceled')),
    error_code TEXT,
    error_summary TEXT,
    PRIMARY KEY (event_id, sequence)
);

CREATE TABLE user_notifications (
    notification_id TEXT PRIMARY KEY,
    recipient_user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    operation_event_id TEXT NOT NULL REFERENCES operation_logs(event_id) ON DELETE CASCADE,
    created_at TEXT NOT NULL,
    code TEXT NOT NULL,
    category TEXT NOT NULL CHECK (category IN ('task', 'security', 'system')),
    attention_level TEXT NOT NULL CHECK (attention_level IN ('info', 'warning', 'critical')),
    outcome TEXT CHECK (outcome IS NULL OR outcome IN ('success', 'failure', 'partial', 'canceled', 'timedOut')),
    source_module TEXT NOT NULL,
    source_node_id TEXT,
    source_node_name TEXT,
    subject_kind TEXT,
    subject_id TEXT,
    subject_display_name TEXT,
    task_id TEXT,
    parameters_json TEXT NOT NULL DEFAULT '{}',
    error_code TEXT,
    error_summary TEXT,
    trace_id TEXT NOT NULL,
    read_at TEXT,
    archived_at TEXT,
    state_changed_at TEXT NOT NULL,
    UNIQUE (recipient_user_id, operation_event_id)
);

CREATE INDEX idx_user_notifications_recipient_archive_created
    ON user_notifications (recipient_user_id, archived_at, created_at DESC, notification_id DESC);
CREATE INDEX idx_user_notifications_recipient_unread
    ON user_notifications (recipient_user_id, created_at DESC, notification_id DESC)
    WHERE read_at IS NULL AND archived_at IS NULL;

-- 文件任务审计

-- Master 只保存文件任务审计协调上下文，执行进度事实仍由目标 Agent 持有。

CREATE TABLE file_task_audits (
    task_id TEXT NOT NULL,
    node_id TEXT NOT NULL,
    user_id INTEGER NOT NULL,
    actor_name TEXT NOT NULL,
    client_ip TEXT NOT NULL,
    trace_id TEXT NOT NULL,
    operation TEXT NOT NULL CHECK (operation IN ('copy', 'move', 'remove')),
    high_impact INTEGER NOT NULL CHECK (high_impact IN (0, 1)),
    last_status TEXT NOT NULL DEFAULT 'queued',
    terminal_logged INTEGER NOT NULL DEFAULT 0 CHECK (terminal_logged IN (0, 1)),
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    finished_at INTEGER,
    PRIMARY KEY (node_id, task_id)
);

CREATE INDEX idx_file_task_audits_pending
    ON file_task_audits (terminal_logged, created_at);

CREATE TABLE file_transfer_audits (
    transfer_id TEXT NOT NULL,
    node_id TEXT NOT NULL,
    user_id INTEGER NOT NULL,
    actor_name TEXT NOT NULL,
    client_ip TEXT NOT NULL,
    trace_id TEXT NOT NULL,
    direction TEXT NOT NULL CHECK (direction IN ('upload', 'download')),
    target_path TEXT NOT NULL,
    last_status TEXT NOT NULL DEFAULT 'created',
    terminal_logged INTEGER NOT NULL DEFAULT 0 CHECK (terminal_logged IN (0, 1)),
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    finished_at INTEGER,
    PRIMARY KEY (node_id, transfer_id)
);

CREATE INDEX idx_file_transfer_audits_pending
    ON file_transfer_audits (terminal_logged, created_at);

-- 主控只保存待协调的流量导入任务身份，断线后仍可补记执行结果。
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

-- 进程操作

-- Master 持久化进程信号幂等事实；进程与投递事实仍由目标 Agent 校验。

CREATE TABLE process_action_requests (
    idempotency_key TEXT PRIMARY KEY,
    user_id INTEGER NOT NULL,
    actor_name TEXT NOT NULL,
    session_id TEXT NOT NULL,
    node_id TEXT NOT NULL,
    process_id TEXT NOT NULL,
    signal TEXT NOT NULL CHECK (signal IN ('term', 'kill')),
    status TEXT NOT NULL CHECK (
        status IN ('submitting', 'delivered', 'failed', 'outcome_unknown')
    ),
    pid INTEGER,
    process_name TEXT,
    delivered_at TEXT,
    error_code TEXT,
    error_summary TEXT,
    client_ip TEXT NOT NULL,
    trace_id TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX idx_process_action_requests_target
    ON process_action_requests (node_id, process_id, created_at DESC);

-- 磁盘操作

-- 磁盘后台操作读模型：保存用户提交、可信身份上下文和最终结果，供页面恢复与平台日志使用。
CREATE TABLE disk_operations (
    operation_id TEXT PRIMARY KEY, -- UUIDv7 操作标识。
    node_id TEXT NOT NULL, -- 操作绑定的节点标识。
    idempotency_key TEXT NOT NULL, -- 客户端幂等键。
    kind TEXT NOT NULL CHECK (kind IN ('createPartition', 'eraseAndCreatePartition', 'formatPartition', 'adoptFilesystem', 'adoptMounted', 'mountVolume', 'unmountVolume', 'changeMountLocation', 'removeManagedVolume')), -- 操作类型。
    request_json TEXT NOT NULL, -- 已校验的领域请求；不得包含完整 fstab 或命令输出。
    status TEXT NOT NULL CHECK (status IN ('queued', 'validating', 'preparing', 'applying', 'verifying', 'canceling', 'succeeded', 'partial', 'failed', 'canceled')), -- 当前状态。
    phase TEXT, -- 非终态阶段；终态必须为空。
    target_json TEXT NOT NULL DEFAULT '{}', -- 安全的目标摘要。
    completed_steps INTEGER NOT NULL DEFAULT 0 CHECK (completed_steps >= 0), -- 已完成步骤数。
    total_steps INTEGER NOT NULL DEFAULT 0 CHECK (total_steps >= 0), -- 总步骤数。
    error_code TEXT, -- 稳定领域错误码。
    error_summary TEXT, -- 不含敏感信息的错误摘要。
    warning_summary TEXT, -- partial 或非阻塞问题摘要。
    actor_user_id INTEGER NOT NULL, -- 提交用户 ID。
    actor_name TEXT NOT NULL, -- 提交时可信用户名快照。
    client_ip TEXT NOT NULL, -- 认证会话中的可信客户端 IP。
    trace_id TEXT NOT NULL, -- 提交请求 trace ID。
    terminal_logged INTEGER NOT NULL DEFAULT 0 CHECK (terminal_logged IN (0, 1)), -- 是否已写入终态平台日志。
    created_at TEXT NOT NULL, -- RFC 3339 UTC 创建时间。
    updated_at TEXT NOT NULL, -- RFC 3339 UTC 更新时间。
    finished_at TEXT -- RFC 3339 UTC 终态时间。
);

-- 同一用户在同一节点重复提交相同幂等键时返回原操作。
CREATE UNIQUE INDEX idx_disk_operations_idempotency
    ON disk_operations(actor_user_id, node_id, idempotency_key);

-- 后台协调器按状态和更新时间恢复活动操作。
CREATE INDEX idx_disk_operations_active
    ON disk_operations(status, updated_at, operation_id);

-- 页面按节点查询最近操作。
CREATE INDEX idx_disk_operations_node_created
    ON disk_operations(node_id, created_at DESC, operation_id DESC);

-- 套件安装任务

-- 持久化套件安装任务，支持窗口关闭和 Master 重启后的进度恢复。
-- 升级意图与旧实例同时保留，允许主控重启后重新确认节点结果。
-- 历史仅保留版本与结果，不占用可删除的旧包。
CREATE TABLE IF NOT EXISTS suite_upgrade_tasks (
    task_id TEXT PRIMARY KEY,
    instance_id TEXT NOT NULL REFERENCES suite_instances(instance_id) ON DELETE CASCADE,
    from_version TEXT NOT NULL,
    to_version TEXT NOT NULL,
    started_at INTEGER NOT NULL DEFAULT (unixepoch()),
    finished_at INTEGER,
    error TEXT
);
CREATE UNIQUE INDEX idx_active_suite_upgrade ON suite_upgrade_tasks(instance_id) WHERE finished_at IS NULL;

CREATE TABLE IF NOT EXISTS suite_upgrades (
    instance_id TEXT PRIMARY KEY REFERENCES suite_instances(instance_id) ON DELETE CASCADE,
    target_id TEXT NOT NULL REFERENCES suite_packages(package_id) ON DELETE RESTRICT,
    prior_status TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS suite_install_tasks (
    auto_enable INTEGER NOT NULL DEFAULT 0 CHECK (auto_enable IN (0,1)),
    task_id TEXT PRIMARY KEY,
    instance_id TEXT NOT NULL,
    suite_id TEXT NOT NULL,
    package_id TEXT NOT NULL,
    version TEXT NOT NULL,
    checksum TEXT NOT NULL,
    node_id TEXT NOT NULL,
    progress_percent INTEGER NOT NULL DEFAULT 0,
    status TEXT NOT NULL,
    current_step TEXT NOT NULL,
    current_image TEXT,
    is_finished INTEGER NOT NULL DEFAULT 0,
    error TEXT,
    cancel_requested INTEGER NOT NULL DEFAULT 0,
    recovery_started_at TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    finished_at TEXT,
    error_code TEXT
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_suite_install_tasks_active_suite_node
    ON suite_install_tasks (suite_id, node_id)
    WHERE is_finished = 0;

CREATE INDEX IF NOT EXISTS idx_suite_install_tasks_node_status
    ON suite_install_tasks (node_id, is_finished, updated_at DESC);

-- 历史任务保留包身份供审计；只有未结束任务阻止删除包。
CREATE TRIGGER IF NOT EXISTS suite_package_active_task_guard
BEFORE DELETE ON suite_packages
WHEN EXISTS (SELECT 1 FROM suite_install_tasks WHERE package_id = OLD.package_id AND is_finished = 0)
BEGIN
    SELECT RAISE(ABORT, 'suite package has active tasks');
END;

-- 任务中心

-- 任务中心使用标准桌面应用窗口，展示元数据由应用目录统一提供。
INSERT OR IGNORE INTO apps (
    app_id, i18n_title_key, icon, default_width, default_height,
    min_width, min_height, hidden, sort_order
)
VALUES (
    'task-center', 'taskCenter.title', '/images/apps/task-center.png',
    1024, 640, 640, 360, 0, 151
);
