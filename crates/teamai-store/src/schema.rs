//! 建库脚本。版本号写在 `PRAGMA user_version`，`migrate` 只跑缺失的那几段。
//!
//! 约定：
//! - 枚举、`Vec<Id>`、`serde_json::Value` 一律存 JSON 文本列，读时反序列化；
//!   这样加字段不用改 schema。
//! - 时间一律 Unix 毫秒 INTEGER。
//! - 外键开着（`PRAGMA foreign_keys = ON`），删工作区会级联清掉子表。

/// v1：Multica 全功能面的第一版 schema。
pub const V1: &str = r#"
-- ============================================================ 组织
CREATE TABLE workspaces (
    id          TEXT PRIMARY KEY,
    name        TEXT NOT NULL,
    slug        TEXT NOT NULL UNIQUE,
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL
);

CREATE TABLE members (
    id           TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    name         TEXT NOT NULL,
    email        TEXT,
    role         TEXT NOT NULL,
    kind         TEXT NOT NULL,
    agent_id     TEXT,
    avatar       TEXT,
    created_at   INTEGER NOT NULL
);
CREATE INDEX idx_members_ws ON members(workspace_id);
CREATE UNIQUE INDEX idx_members_agent ON members(agent_id) WHERE agent_id IS NOT NULL;

CREATE TABLE invitations (
    id           TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    email        TEXT NOT NULL,
    role         TEXT NOT NULL,
    status       TEXT NOT NULL,
    created_at   INTEGER NOT NULL
);
CREATE INDEX idx_invitations_ws ON invitations(workspace_id);

-- ============================================================ 智能体 / 运行时
CREATE TABLE agents (
    id              TEXT PRIMARY KEY,
    workspace_id    TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    name            TEXT NOT NULL,
    provider        TEXT NOT NULL,
    model           TEXT,
    system_prompt   TEXT NOT NULL DEFAULT '',
    avatar          TEXT,
    status          TEXT NOT NULL,
    max_concurrency INTEGER NOT NULL DEFAULT 1,
    created_at      INTEGER NOT NULL,
    updated_at      INTEGER NOT NULL
);
CREATE INDEX idx_agents_ws ON agents(workspace_id);

CREATE TABLE runtimes (
    id           TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    name         TEXT NOT NULL,
    kind         TEXT NOT NULL,
    host         TEXT NOT NULL,
    status       TEXT NOT NULL,
    last_seen_at INTEGER NOT NULL,
    created_at   INTEGER NOT NULL
);
CREATE INDEX idx_runtimes_ws ON runtimes(workspace_id);

CREATE TABLE runtime_apps (
    runtime_id  TEXT NOT NULL REFERENCES runtimes(id) ON DELETE CASCADE,
    provider    TEXT NOT NULL,
    version     TEXT NOT NULL,
    path        TEXT,
    detected_at INTEGER NOT NULL,
    PRIMARY KEY (runtime_id, provider)
);

-- ============================================================ 项目
CREATE TABLE projects (
    id             TEXT PRIMARY KEY,
    workspace_id   TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    name           TEXT NOT NULL,
    key            TEXT NOT NULL,
    description    TEXT NOT NULL DEFAULT '',
    repo_url       TEXT,
    vcs            TEXT NOT NULL,
    default_branch TEXT NOT NULL DEFAULT 'main',
    created_at     INTEGER NOT NULL,
    updated_at     INTEGER NOT NULL
);
CREATE UNIQUE INDEX idx_projects_key ON projects(workspace_id, key);

CREATE TABLE project_docs (
    id         TEXT PRIMARY KEY,
    project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    title      TEXT NOT NULL,
    body       TEXT NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX idx_docs_project ON project_docs(project_id);

CREATE TABLE project_access (
    project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    member_id  TEXT NOT NULL REFERENCES members(id) ON DELETE CASCADE,
    level      TEXT NOT NULL,
    PRIMARY KEY (project_id, member_id)
);

-- ============================================================ 工作流
CREATE TABLE workflow_states (
    id           TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    name         TEXT NOT NULL,
    category     TEXT NOT NULL,
    position     INTEGER NOT NULL,
    color        TEXT NOT NULL
);
CREATE INDEX idx_states_ws ON workflow_states(workspace_id, position);

-- ============================================================ 小队 / 技能
CREATE TABLE squads (
    id           TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    name         TEXT NOT NULL,
    description  TEXT NOT NULL DEFAULT '',
    leader_id    TEXT REFERENCES members(id) ON DELETE SET NULL,
    created_at   INTEGER NOT NULL,
    updated_at   INTEGER NOT NULL
);
CREATE INDEX idx_squads_ws ON squads(workspace_id);

CREATE TABLE squad_members (
    squad_id  TEXT NOT NULL REFERENCES squads(id) ON DELETE CASCADE,
    member_id TEXT NOT NULL REFERENCES members(id) ON DELETE CASCADE,
    PRIMARY KEY (squad_id, member_id)
);

CREATE TABLE skills (
    id           TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    name         TEXT NOT NULL,
    description  TEXT NOT NULL DEFAULT '',
    body         TEXT NOT NULL,
    tags         TEXT NOT NULL DEFAULT '[]',
    source       TEXT NOT NULL,
    version      INTEGER NOT NULL DEFAULT 1,
    enabled      INTEGER NOT NULL DEFAULT 1,
    created_at   INTEGER NOT NULL,
    updated_at   INTEGER NOT NULL
);
CREATE INDEX idx_skills_ws ON skills(workspace_id);

-- ============================================================ 任务
CREATE TABLE issues (
    id           TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    project_id   TEXT REFERENCES projects(id) ON DELETE SET NULL,
    number       INTEGER NOT NULL,
    title        TEXT NOT NULL,
    body         TEXT NOT NULL DEFAULT '',
    state_id     TEXT NOT NULL REFERENCES workflow_states(id),
    priority     TEXT NOT NULL,
    assignee     TEXT REFERENCES members(id) ON DELETE SET NULL,
    creator      TEXT REFERENCES members(id) ON DELETE SET NULL,
    parent       TEXT REFERENCES issues(id) ON DELETE SET NULL,
    squad_id     TEXT REFERENCES squads(id) ON DELETE SET NULL,
    position     REAL NOT NULL,
    due_at       INTEGER,
    estimate     INTEGER,
    created_at   INTEGER NOT NULL,
    updated_at   INTEGER NOT NULL,
    closed_at    INTEGER
);
CREATE INDEX idx_issues_ws    ON issues(workspace_id, updated_at DESC);
CREATE INDEX idx_issues_state ON issues(state_id, position);
CREATE INDEX idx_issues_project ON issues(project_id, number);
CREATE INDEX idx_issues_assignee ON issues(assignee);

CREATE TABLE labels (
    id           TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    name         TEXT NOT NULL,
    color        TEXT NOT NULL
);
CREATE INDEX idx_labels_ws ON labels(workspace_id);

CREATE TABLE issue_labels (
    issue_id TEXT NOT NULL REFERENCES issues(id) ON DELETE CASCADE,
    label_id TEXT NOT NULL REFERENCES labels(id) ON DELETE CASCADE,
    PRIMARY KEY (issue_id, label_id)
);

CREATE TABLE issue_relations (
    from_id TEXT NOT NULL REFERENCES issues(id) ON DELETE CASCADE,
    to_id   TEXT NOT NULL REFERENCES issues(id) ON DELETE CASCADE,
    kind    TEXT NOT NULL,
    PRIMARY KEY (from_id, to_id, kind)
);
CREATE INDEX idx_relations_to ON issue_relations(to_id);

CREATE TABLE comments (
    id         TEXT PRIMARY KEY,
    issue_id   TEXT NOT NULL REFERENCES issues(id) ON DELETE CASCADE,
    author     TEXT REFERENCES members(id) ON DELETE SET NULL,
    body       TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX idx_comments_issue ON comments(issue_id, created_at);

CREATE TABLE activities (
    id       TEXT PRIMARY KEY,
    issue_id TEXT NOT NULL REFERENCES issues(id) ON DELETE CASCADE,
    actor    TEXT REFERENCES members(id) ON DELETE SET NULL,
    at       INTEGER NOT NULL,
    kind     TEXT NOT NULL
);
CREATE INDEX idx_activities_issue ON activities(issue_id, at);

-- ============================================================ 执行
CREATE TABLE runs (
    id             TEXT PRIMARY KEY,
    workspace_id   TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    issue_id       TEXT NOT NULL REFERENCES issues(id) ON DELETE CASCADE,
    agent_id       TEXT NOT NULL REFERENCES agents(id),
    runtime_id     TEXT REFERENCES runtimes(id) ON DELETE SET NULL,
    status         TEXT NOT NULL,
    attempt        INTEGER NOT NULL DEFAULT 1,
    workspace_path TEXT,
    branch         TEXT,
    started_at     INTEGER NOT NULL,
    ended_at       INTEGER,
    usage          TEXT NOT NULL DEFAULT '{}',
    error          TEXT
);
CREATE INDEX idx_runs_issue ON runs(issue_id, started_at DESC);
CREATE INDEX idx_runs_ws    ON runs(workspace_id, started_at DESC);
CREATE INDEX idx_runs_status ON runs(status);

CREATE TABLE run_logs (
    run_id  TEXT NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
    seq     INTEGER NOT NULL,
    at      INTEGER NOT NULL,
    kind    TEXT NOT NULL,
    payload TEXT NOT NULL,
    PRIMARY KEY (run_id, seq)
);

CREATE TABLE tool_calls (
    run_id    TEXT NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
    call_id   TEXT NOT NULL,
    title     TEXT NOT NULL,
    tool_kind TEXT NOT NULL,
    status    TEXT NOT NULL,
    input     TEXT,
    output    TEXT,
    PRIMARY KEY (run_id, call_id)
);

CREATE TABLE reviews (
    id         TEXT PRIMARY KEY,
    issue_id   TEXT NOT NULL REFERENCES issues(id) ON DELETE CASCADE,
    run_id     TEXT REFERENCES runs(id) ON DELETE SET NULL,
    reviewer   TEXT REFERENCES members(id) ON DELETE SET NULL,
    verdict    TEXT NOT NULL,
    body       TEXT NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL
);
CREATE INDEX idx_reviews_issue ON reviews(issue_id, created_at DESC);

-- ============================================================ 自动化 / 会话
CREATE TABLE autopilots (
    id             TEXT PRIMARY KEY,
    workspace_id   TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    project_id     TEXT REFERENCES projects(id) ON DELETE SET NULL,
    name           TEXT NOT NULL,
    prompt         TEXT NOT NULL,
    trigger        TEXT NOT NULL,
    cron_expr      TEXT,
    webhook_secret TEXT,
    agent_id       TEXT REFERENCES agents(id) ON DELETE SET NULL,
    assignee       TEXT REFERENCES members(id) ON DELETE SET NULL,
    enabled        INTEGER NOT NULL DEFAULT 1,
    last_run_at    INTEGER,
    next_run_at    INTEGER,
    created_at     INTEGER NOT NULL,
    updated_at     INTEGER NOT NULL
);
CREATE INDEX idx_autopilots_ws ON autopilots(workspace_id, enabled);

CREATE TABLE autopilot_fires (
    autopilot_id TEXT NOT NULL REFERENCES autopilots(id) ON DELETE CASCADE,
    at           INTEGER NOT NULL,
    issue_id     TEXT REFERENCES issues(id) ON DELETE SET NULL,
    ok           INTEGER NOT NULL,
    detail       TEXT,
    PRIMARY KEY (autopilot_id, at)
);

CREATE TABLE chat_threads (
    id           TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    title        TEXT NOT NULL,
    participants TEXT NOT NULL DEFAULT '[]',
    created_at   INTEGER NOT NULL,
    updated_at   INTEGER NOT NULL
);

CREATE TABLE chat_messages (
    id         TEXT PRIMARY KEY,
    thread_id  TEXT NOT NULL REFERENCES chat_threads(id) ON DELETE CASCADE,
    author     TEXT REFERENCES members(id) ON DELETE SET NULL,
    body       TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE INDEX idx_chat_messages ON chat_messages(thread_id, created_at);

-- ============================================================ 收件箱
CREATE TABLE inbox (
    id           TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    recipient    TEXT NOT NULL REFERENCES members(id) ON DELETE CASCADE,
    kind         TEXT NOT NULL,
    issue_id     TEXT REFERENCES issues(id) ON DELETE CASCADE,
    run_id       TEXT REFERENCES runs(id) ON DELETE CASCADE,
    review_id    TEXT REFERENCES reviews(id) ON DELETE CASCADE,
    title        TEXT NOT NULL,
    read_at      INTEGER,
    created_at   INTEGER NOT NULL
);
CREATE INDEX idx_inbox_recipient ON inbox(recipient, created_at DESC);

-- ============================================================ 集成
CREATE TABLE integrations (
    id           TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    kind         TEXT NOT NULL,
    name         TEXT NOT NULL,
    base_url     TEXT,
    config       TEXT NOT NULL DEFAULT '{}',
    enabled      INTEGER NOT NULL DEFAULT 1,
    created_at   INTEGER NOT NULL
);

CREATE TABLE pull_requests (
    id             TEXT PRIMARY KEY,
    issue_id       TEXT NOT NULL REFERENCES issues(id) ON DELETE CASCADE,
    integration_id TEXT REFERENCES integrations(id) ON DELETE SET NULL,
    provider       TEXT NOT NULL,
    number         INTEGER NOT NULL,
    url            TEXT NOT NULL,
    head           TEXT,
    base           TEXT,
    status         TEXT NOT NULL,
    created_at     INTEGER NOT NULL
);
CREATE INDEX idx_prs_issue ON pull_requests(issue_id);

CREATE TABLE channels (
    id           TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    kind         TEXT NOT NULL,
    name         TEXT NOT NULL,
    room         TEXT,
    config       TEXT NOT NULL DEFAULT '{}',
    enabled      INTEGER NOT NULL DEFAULT 0,
    created_at   INTEGER NOT NULL
);

-- ============================================================ 事件流
CREATE TABLE events (
    seq          INTEGER PRIMARY KEY AUTOINCREMENT,
    workspace_id TEXT NOT NULL,
    issue_id     TEXT,
    run_id       TEXT,
    at           INTEGER NOT NULL,
    kind         TEXT NOT NULL
);
CREATE INDEX idx_events_ws  ON events(workspace_id, seq);
CREATE INDEX idx_events_issue ON events(issue_id, seq);
CREATE INDEX idx_events_run ON events(run_id, seq);
"#;

/// v2：claim + heartbeat。给运行加最后心跳时间，用于判定 agent 是否还活着。
///
/// 用单独的 `ALTER TABLE` 而不是改 V1：老库的 `user_version=1` 已经跑过 V1，
/// 改 V1 对它们无效。新列允许 NULL，历史运行读到 None 即视为「没有心跳」，
/// 由上层按 started_at 兜底判定，不会误伤。
pub const V2: &str = r#"
ALTER TABLE runs ADD COLUMN heartbeat_at INTEGER;
CREATE INDEX idx_runs_heartbeat ON runs(status, heartbeat_at);
"#;

/// v3：Autopilot 可以挂小队，触发出来的任务默认交给队长。
pub const V3: &str = r#"
ALTER TABLE autopilots ADD COLUMN squad_id TEXT REFERENCES squads(id) ON DELETE SET NULL;
"#;

/// v4：智能体可以绑定到某个运行时；为空表示本机。
pub const V4: &str = r#"
ALTER TABLE agents ADD COLUMN runtime_id TEXT REFERENCES runtimes(id) ON DELETE SET NULL;
CREATE INDEX idx_agents_runtime ON agents(runtime_id);
"#;

/// v5：人类成员的个人访问令牌（只存哈希）。
pub const V5: &str = r#"
CREATE TABLE member_tokens (
    id           TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    member_id    TEXT NOT NULL REFERENCES members(id) ON DELETE CASCADE,
    name         TEXT NOT NULL,
    token_hash   TEXT NOT NULL UNIQUE,
    created_at   INTEGER NOT NULL,
    last_used_at INTEGER
);
CREATE INDEX idx_member_tokens_member ON member_tokens(member_id);
"#;

/// v6：成员可运行智能体的访问范围白名单。
pub const V6: &str = r#"
CREATE TABLE agent_access (
    member_id  TEXT NOT NULL REFERENCES members(id) ON DELETE CASCADE,
    agent_id   TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (member_id, agent_id)
);
CREATE INDEX idx_agent_access_agent ON agent_access(agent_id);
"#;

/// v7：项目文档区分手写（local）与仓库同步（repo），同步时只更新/清理 repo 来源。
pub const V7: &str = r#"
ALTER TABLE project_docs ADD COLUMN source TEXT NOT NULL DEFAULT 'local';
"#;

/// v8：已发送的逾期提醒（每任务一条，截止日期变化后可再次提醒）。
pub const V8: &str = r#"
CREATE TABLE issue_due_reminders (
    issue_id    TEXT PRIMARY KEY REFERENCES issues(id) ON DELETE CASCADE,
    due_at      INTEGER NOT NULL,
    reminded_at INTEGER NOT NULL
);
"#;

/// v9：入站 Webhook 事件去重（同一渠道同一事件只处理一次）。
pub const V9: &str = r#"
CREATE TABLE inbound_events (
    channel_id TEXT NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
    event_key  TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (channel_id, event_key)
);
"#;

/// v10：运行记录保存 ACP 会话编号，供后续运行续接同一会话。
pub const V10: &str = r#"
ALTER TABLE runs ADD COLUMN session_id TEXT;
"#;

/// v11：运行中追加消息队列。当前运行还没结束时来的 `@` 先排队，
/// 成功收尾后再自动排下一轮，避免消息被静默丢掉或直接打断执行。
pub const V11: &str = r#"
CREATE TABLE run_followups (
    id           TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    issue_id     TEXT NOT NULL REFERENCES issues(id) ON DELETE CASCADE,
    agent_id     TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
    comment_id   TEXT REFERENCES comments(id) ON DELETE SET NULL,
    body         TEXT NOT NULL,
    status       TEXT NOT NULL,
    run_id       TEXT REFERENCES runs(id) ON DELETE SET NULL,
    created_at   INTEGER NOT NULL,
    consumed_at  INTEGER
);
CREATE INDEX idx_run_followups ON run_followups(issue_id, agent_id, status, created_at);
CREATE INDEX idx_run_followups_agent ON run_followups(agent_id, status);
"#;

/// v12：1:1 私聊。
///
/// - `issues.hidden` 标记内部任务：直聊的运行复用它，但任务列表/搜索/看板一律看不到。
/// - `chat_threads` 增加拥有者、对端智能体、内部任务与项目上下文。
/// - `events.private_to` 让私聊运行产生的事件只推给拥有者，不进入审计和外部渠道。
pub const V12: &str = r#"
ALTER TABLE issues ADD COLUMN hidden INTEGER NOT NULL DEFAULT 0;

ALTER TABLE chat_threads ADD COLUMN owner TEXT REFERENCES members(id) ON DELETE SET NULL;
ALTER TABLE chat_threads ADD COLUMN agent_id TEXT REFERENCES agents(id) ON DELETE SET NULL;
ALTER TABLE chat_threads ADD COLUMN issue_id TEXT REFERENCES issues(id) ON DELETE SET NULL;
ALTER TABLE chat_threads ADD COLUMN project_id TEXT REFERENCES projects(id) ON DELETE SET NULL;
CREATE INDEX idx_chat_threads_owner ON chat_threads(workspace_id, owner, updated_at DESC);
CREATE INDEX idx_chat_threads_issue ON chat_threads(issue_id);

ALTER TABLE events ADD COLUMN private_to TEXT REFERENCES members(id) ON DELETE SET NULL;
"#;

/// v13：智能体思考/推理级别。为空时用 provider 默认值。
pub const V13: &str = r#"
ALTER TABLE agents ADD COLUMN thinking_level TEXT;
"#;

/// v14：Agent 级 MCP 配置（JSON 文本，可空）。
pub const V14: &str = r#"
ALTER TABLE agents ADD COLUMN mcp_config TEXT;
"#;

/// v15：工作区自定义属性定义 + 任务上的属性值袋。
pub const V15: &str = r#"
CREATE TABLE issue_properties (
    id           TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    name         TEXT NOT NULL,
    property_type TEXT NOT NULL,
    description  TEXT NOT NULL DEFAULT '',
    icon         TEXT NOT NULL DEFAULT '',
    config       TEXT NOT NULL DEFAULT '{}',
    position     REAL NOT NULL DEFAULT 0,
    archived     INTEGER NOT NULL DEFAULT 0,
    archived_at  INTEGER,
    created_at   INTEGER NOT NULL,
    updated_at   INTEGER NOT NULL
);
CREATE UNIQUE INDEX idx_issue_properties_ws_name
    ON issue_properties(workspace_id, name COLLATE NOCASE);
CREATE INDEX idx_issue_properties_ws_pos
    ON issue_properties(workspace_id, position, created_at);

ALTER TABLE issues ADD COLUMN properties TEXT NOT NULL DEFAULT '{}';
"#;

/// v16：子任务阶段 stage（1 起；NULL 表示未分组）。
pub const V16: &str = r#"
ALTER TABLE issues ADD COLUMN stage INTEGER CHECK (stage IS NULL OR stage >= 1);
CREATE INDEX idx_issues_parent_stage ON issues(parent, stage);
"#;

/// v17：保存的任务视图（私有/共享、工作区/我的/项目范围、query/display JSON）。
pub const V17: &str = r#"
CREATE TABLE issue_views (
    id                 TEXT PRIMARY KEY,
    workspace_id       TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    owner_id           TEXT NOT NULL REFERENCES members(id) ON DELETE CASCADE,
    name               TEXT NOT NULL CHECK (length(trim(name)) BETWEEN 1 AND 80),
    scope_type         TEXT NOT NULL CHECK (scope_type IN ('workspace', 'my', 'project')),
    scope_id           TEXT REFERENCES projects(id) ON DELETE CASCADE,
    scope_variant      TEXT CHECK (scope_variant IS NULL OR scope_variant IN
                        ('assigned', 'created', 'involved', 'any', 'members', 'agents')),
    visibility         TEXT NOT NULL DEFAULT 'private' CHECK (visibility IN ('private', 'workspace')),
    definition_version INTEGER NOT NULL DEFAULT 1 CHECK (definition_version >= 1),
    query              TEXT NOT NULL DEFAULT '{}',
    display            TEXT NOT NULL DEFAULT '{}',
    revision           INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
    created_at         INTEGER NOT NULL,
    updated_at         INTEGER NOT NULL,
    CHECK (
        (scope_type = 'project' AND scope_id IS NOT NULL)
        OR (scope_type IN ('workspace', 'my') AND scope_id IS NULL)
    ),
    CHECK (
        (scope_type = 'my' AND scope_variant IN ('assigned', 'created', 'involved', 'any'))
        OR (scope_type = 'workspace' AND (scope_variant IS NULL OR scope_variant IN ('members', 'agents')))
        OR (scope_type = 'project' AND (scope_variant IS NULL OR scope_variant IN ('members', 'agents')))
    ),
    CHECK (scope_type <> 'my' OR visibility = 'private')
);
CREATE INDEX idx_issue_views_workspace_owner ON issue_views(workspace_id, owner_id);
CREATE INDEX idx_issue_views_workspace_visibility ON issue_views(workspace_id, visibility);
CREATE INDEX idx_issue_views_scope ON issue_views(workspace_id, scope_type, scope_id);
"#;

/// v18：批量编辑记录与撤销快照。
pub const V18: &str = r#"
CREATE TABLE issue_batches (
    id          TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    actor_id    TEXT NOT NULL REFERENCES members(id) ON DELETE CASCADE,
    summary     TEXT NOT NULL,
    issue_count INTEGER NOT NULL CHECK (issue_count >= 0),
    items       TEXT NOT NULL DEFAULT '[]',
    created_at  INTEGER NOT NULL,
    undone_at   INTEGER,
    undone_by   TEXT REFERENCES members(id) ON DELETE SET NULL
);
CREATE INDEX idx_issue_batches_ws_actor ON issue_batches(workspace_id, actor_id, created_at DESC);
CREATE INDEX idx_issue_batches_ws_created ON issue_batches(workspace_id, created_at DESC);
"#;

/// v19：任务订阅（评论/更新通知）与收件箱增强。
pub const V19: &str = r#"
CREATE TABLE issue_subscriptions (
    issue_id   TEXT NOT NULL REFERENCES issues(id) ON DELETE CASCADE,
    member_id  TEXT NOT NULL REFERENCES members(id) ON DELETE CASCADE,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (issue_id, member_id)
);
CREATE INDEX idx_issue_subscriptions_member ON issue_subscriptions(member_id, created_at DESC);
"#;

/// v20：项目级工作流状态顺序（未配置时沿用工作区全部状态）。
pub const V20: &str = r#"
CREATE TABLE project_workflow_states (
    project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    state_id   TEXT NOT NULL REFERENCES workflow_states(id) ON DELETE CASCADE,
    position   INTEGER NOT NULL,
    PRIMARY KEY (project_id, state_id)
);
CREATE INDEX idx_project_workflow_project_pos
    ON project_workflow_states(project_id, position);
"#;

/// v21：任务与评论附件（文件内容存 SQLite BLOB；评论附件是交付物版本的来源）。
pub const V21: &str = r#"
CREATE TABLE attachments (
    id           TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    issue_id     TEXT NOT NULL REFERENCES issues(id) ON DELETE CASCADE,
    comment_id   TEXT REFERENCES comments(id) ON DELETE CASCADE,
    uploader_id  TEXT REFERENCES members(id) ON DELETE SET NULL,
    filename     TEXT NOT NULL,
    content_type TEXT NOT NULL,
    size_bytes   INTEGER NOT NULL CHECK (size_bytes >= 0),
    data         BLOB NOT NULL,
    created_at   INTEGER NOT NULL
);
CREATE INDEX idx_attachments_issue ON attachments(issue_id, created_at);
CREATE INDEX idx_attachments_comment ON attachments(comment_id, created_at);
CREATE INDEX idx_attachments_workspace ON attachments(workspace_id);
"#;

/// v22：文档协同（版本历史快照 + 文档讨论/回复）。
pub const V22: &str = r#"
ALTER TABLE project_docs ADD COLUMN revision INTEGER NOT NULL DEFAULT 1;

CREATE TABLE doc_revisions (
    doc_id    TEXT NOT NULL REFERENCES project_docs(id) ON DELETE CASCADE,
    revision  INTEGER NOT NULL CHECK (revision >= 1),
    title     TEXT NOT NULL,
    body      TEXT NOT NULL,
    author_id TEXT REFERENCES members(id) ON DELETE SET NULL,
    note      TEXT NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL,
    PRIMARY KEY (doc_id, revision)
);
CREATE INDEX idx_doc_revisions_doc ON doc_revisions(doc_id, revision DESC);

CREATE TABLE doc_comments (
    id           TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    project_id   TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    doc_id       TEXT NOT NULL REFERENCES project_docs(id) ON DELETE CASCADE,
    parent_id    TEXT REFERENCES doc_comments(id) ON DELETE CASCADE,
    author_id    TEXT REFERENCES members(id) ON DELETE SET NULL,
    body         TEXT NOT NULL,
    quote        TEXT,
    resolved     INTEGER NOT NULL DEFAULT 0,
    created_at   INTEGER NOT NULL,
    updated_at   INTEGER NOT NULL
);
CREATE INDEX idx_doc_comments_doc ON doc_comments(doc_id, created_at);
CREATE INDEX idx_doc_comments_parent ON doc_comments(parent_id);

INSERT INTO doc_revisions (doc_id, revision, title, body, author_id, note, created_at)
SELECT id, revision, title, body, NULL, '', created_at FROM project_docs;
"#;
