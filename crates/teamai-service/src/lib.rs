//! teamai-service：业务编排层。
//!
//! 对应 Multica 的 `server/internal/service` + `dispatch` + `scheduler`：
//! UI 与 CLI 都只调这一层，不直接写库、不直接起进程。
//!
//! 一条任务的生命周期在这里闭环：
//! 建任务 → 派给智能体 → runner 执行 → 事件流 → 评审 → 完成。
//! 所有状态迁移都过 [`teamai_core`] 的校验，所有变更都落事件与活动流。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;
use teamai_core::agent::Agent;
use teamai_core::automation::Autopilot;
use teamai_core::collab::InboxItem;
use teamai_core::error::CoreError;
use teamai_core::event::DomainEvent;
use teamai_core::exec::{Review, Run};
use teamai_core::ids::*;
use teamai_core::integration::{Channel, Integration};
use teamai_core::issue::{Comment, Issue, Label};
use teamai_core::org::{Member, Role, Skill, Squad, Workspace};
use teamai_core::project::{Project, ProjectWorkflow};
use teamai_core::usage::Usage;
use teamai_core::workflow::{StateCategory, WorkflowState, default_states};
use teamai_core::wire::RunRequest;
use teamai_store::{IssueFilter, SharedStore, Store, StoreError};
use thiserror::Error;
use tokio::sync::broadcast;

mod admin;
mod agent_access;
mod attachment;
mod audit;
mod autopilot;
mod batch;
mod chat;
mod detect;
mod dingtalk;
mod dispatch;
mod doc_collab;
mod doc_sync;
mod feishu;
mod integration;
mod issue;
mod inbound;
mod lease;
mod member;
mod notify;
mod permission;
mod property;
mod project_access;
mod pr_webhook;
mod relation;
mod remote;
mod reminder;
mod search;
mod slack;
mod skill_sync;
mod telegram;
mod wecom;
mod token;
mod usage;
mod view;
mod subscription;
mod workspace;
pub use doc_sync::ProjectDocSyncReport;
pub use dingtalk::dingtalk_signature;
pub use pr_webhook::github_signature;
pub use feishu::{feishu_encrypt_payload, feishu_event_signature};
pub use search::{SearchChatHit, SearchCommentHit, SearchDocHit, SearchIssueHit, SearchResults};
pub use wecom::{wecom_encrypt_payload, wecom_signature};
pub use slack::slack_signature;
pub use skill_sync::SkillSyncReport;

pub use issue::NewIssue;
pub use attachment::NewAttachment;
pub use batch::BatchIssuePatch;
pub use teamai_core::issue_batch::MAX_BATCH_ISSUES;
pub use view::{ViewHandle, ViewPatch};
pub use permission::{PermissionBroker, PendingPermission};
pub use property::{
    merge_property_cli_filters, parse_property_cli_filter, resolve_property_filters,
};

#[derive(Debug, Error)]
pub enum ServiceError {
    #[error("存储错误: {0}")]
    Store(#[from] StoreError),
    #[error("领域错误: {0}")]
    Core(#[from] CoreError),
    #[error("{0}")]
    Invalid(String),
    #[error("找不到{kind}: {id}")]
    NotFound { kind: &'static str, id: String },
    #[error("{0}")]
    Forbidden(String),
    #[error("{0}")]
    Conflict(String),
    #[error("该智能体并发已满")]
    Busy,
}

impl ServiceError {
    pub fn invalid(msg: impl Into<String>) -> Self {
        Self::Invalid(msg.into())
    }

    pub fn not_found(kind: &'static str, id: impl std::fmt::Display) -> Self {
        Self::NotFound {
            kind,
            id: id.to_string(),
        }
    }
}

pub type ServiceResult<T> = Result<T, ServiceError>;

/// 启动参数。
#[derive(Debug, Clone)]
pub struct TeamConfig {
    /// 新建工作区时用的名字
    pub workspace_name: String,
    /// 选择已有工作区（slug 或 ID）；为空则用默认/新建。
    pub workspace_selector: Option<String>,
    /// 当前用户的显示名
    pub user_name: String,
    /// 代码仓库根目录（建 worktree 用）
    pub repo: PathBuf,
    /// worktree 存放目录
    pub worktree_root: PathBuf,
    /// 权限等待上限
    pub permission_timeout: Duration,
    /// 单次运行最长时长。默认 1 小时，可用 `TEAMAI_RUN_TIMEOUT_SECS` 覆盖。
    pub run_timeout: Duration,
    /// 失败重试的退避基数。第 n 次失败后等 `基数 × 4^(n-1)`（上限 8 倍）。
    /// 默认 2s，给出 2s / 8s / 16s 的节奏。
    pub retry_base_backoff: Duration,
    /// 运行中的 agent 多久续一次心跳。默认 10s。
    pub heartbeat_interval: Duration,
    /// 心跳超过这个时长没更新即判定 agent 失联，运行被回收、任务重新入队。默认 90s。
    pub lease_ttl: Duration,
}

impl Default for TeamConfig {
    fn default() -> Self {
        Self {
            workspace_name: "我的团队".into(),
            workspace_selector: None,
            user_name: "我".into(),
            repo: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
            worktree_root: std::env::temp_dir().join("teamai-worktrees"),
            permission_timeout: Duration::from_secs(600),
            run_timeout: std::env::var("TEAMAI_RUN_TIMEOUT_SECS")
                .ok()
                .and_then(|raw| raw.trim().parse::<u64>().ok())
                .filter(|secs| *secs > 0)
                .map(Duration::from_secs)
                .unwrap_or(Duration::from_secs(3600)),
            retry_base_backoff: Duration::from_secs(2),
            heartbeat_interval: Duration::from_secs(10),
            lease_ttl: Duration::from_secs(90),
        }
    }
}

/// 团队上下文。`Arc<Team>` 是全局单例，UI / CLI / 调度器共享。
pub struct Team {
    store: SharedStore,
    workspace: RwLock<Workspace>,
    me: RwLock<Member>,
    repo: PathBuf,
    worktree_root: PathBuf,
    permission_timeout: Duration,
    run_timeout: Duration,
    retry_base_backoff: Duration,
    heartbeat_interval: Duration,
    lease_ttl: Duration,
    perms: Arc<PermissionBroker>,
    running: Mutex<HashMap<RunId, tokio::sync::watch::Sender<bool>>>,
    /// 服务端注入的远程 runtime 派发器；没有连接远程能力的进程里为 None。
    remote_dispatch:
        std::sync::RwLock<Option<Arc<dyn Fn(RuntimeId, RunRequest) -> bool + Send + Sync>>>,
}

impl Team {
    /// 打开数据库并确保基础数据齐全：工作区、6 个状态列、owner 成员、本机运行时。
    ///
    /// 进程重启时把上次没跑完的运行标成失败——那些进程已经不可能还活着。
    pub fn bootstrap(db: impl AsRef<Path>, config: TeamConfig) -> ServiceResult<Arc<Self>> {
        let store: SharedStore = Arc::new(Store::open(db)?);
        store.fail_orphan_runs("进程重启，上一次运行已中断")?;

        let workspace = match &config.workspace_selector {
            Some(sel) => Self::select_workspace(&store, sel)?,
            None => match store.default_workspace()? {
                Some(w) => w,
                None => Self::create_workspace_record(
                    &store,
                    &config.workspace_name,
                    None,
                    &config.user_name,
                    None,
                )?,
            },
        };

        // 状态列缺失时补齐（老库升级或手工删库后恢复）
        let mut states = store.list_states(workspace.id)?;
        if states.is_empty() {
            for s in default_states(workspace.id) {
                store.insert_state(&s)?;
            }
            states = store.list_states(workspace.id)?;
        }
        let _ = states;

        store.ensure_local_runtime(workspace.id)?;

        let me = match store
            .list_members(workspace.id)?
            .into_iter()
            .find(|m| m.role == Role::Owner && !m.is_agent())
        {
            Some(m) => m,
            None => {
                let m = Member::human(workspace.id, config.user_name.clone(), None, Role::Owner);
                store.insert_member(&m)?;
                m
            }
        };

        let team = Arc::new(Self {
            store,
            workspace: RwLock::new(workspace),
            me: RwLock::new(me),
            repo: config.repo,
            worktree_root: config.worktree_root,
            permission_timeout: config.permission_timeout,
            run_timeout: config.run_timeout,
            retry_base_backoff: config.retry_base_backoff,
            heartbeat_interval: config.heartbeat_interval,
            lease_ttl: config.lease_ttl,
            perms: Arc::new(PermissionBroker::default()),
            running: Mutex::new(HashMap::new()),
            remote_dispatch: std::sync::RwLock::new(None),
        });
        // 启动时探测一次本机 provider CLI；探测失败不影响工作台启动。
        let _ = team.detect_local_runtime_apps();
        Ok(team)
    }

    // ------------------------------------------------------------ 基础访问

    pub fn store(&self) -> &SharedStore {
        &self.store
    }

    pub fn workspace(&self) -> Workspace {
        self.workspace
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn me(&self) -> Member {
        self.me.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn repo(&self) -> &Path {
        &self.repo
    }

    pub fn subscribe(&self) -> broadcast::Receiver<DomainEvent> {
        self.store.subscribe()
    }

    /// 活跃运行的取消通道表。
    pub(crate) fn running_lock(
        &self,
    ) -> std::sync::MutexGuard<'_, HashMap<RunId, tokio::sync::watch::Sender<bool>>> {
        self.running
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(crate) fn worktree_root(&self) -> &Path {
        &self.worktree_root
    }

    pub(crate) fn permission_timeout(&self) -> Duration {
        self.permission_timeout
    }

    /// 单次运行最长时长。
    pub fn run_timeout(&self) -> Duration {
        self.run_timeout
    }

    pub fn heartbeat_interval(&self) -> Duration {
        self.heartbeat_interval
    }

    /// 租约超时时长，界面/测试可读取。
    pub fn lease_ttl(&self) -> Duration {
        self.lease_ttl
    }

    /// 权限等待上限（分钟），界面上提示用。
    pub fn permission_minutes(&self) -> u64 {
        self.permission_timeout.as_secs() / 60
    }

    pub fn perms(&self) -> &Arc<PermissionBroker> {
        &self.perms
    }

    /// 注入远程派发器。服务端启动时把 runtime hub 接进来；
    /// 这样绑定了远程运行时的智能体在自动认领、Autopilot 等所有派发入口都能跑到那台机器。
    pub fn set_remote_dispatcher<F>(&self, dispatcher: F)
    where
        F: Fn(RuntimeId, RunRequest) -> bool + Send + Sync + 'static,
    {
        *self
            .remote_dispatch
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(dispatcher));
    }

    pub(crate) fn send_remote_run(&self, runtime_id: RuntimeId, request: RunRequest) -> bool {
        let dispatcher = self
            .remote_dispatch
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        match dispatcher {
            Some(send) => send(runtime_id, request),
            None => false,
        }
    }

    pub fn states(&self) -> ServiceResult<Vec<WorkflowState>> {
        Ok(self.store.list_states(self.workspace().id)?)
    }

    fn validate_state_color(color: &str) -> ServiceResult<String> {
        let color = color.trim();
        let hex = color.strip_prefix('#').unwrap_or("");
        if !(hex.len() == 3 || hex.len() == 6) || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(ServiceError::invalid("颜色格式应为 #RGB 或 #RRGGBB"));
        }
        Ok(color.to_string())
    }

    /// 新建状态列；类别决定状态机语义，名称在工作区内不区分大小写唯一。
    pub fn create_workflow_state(
        &self,
        name: &str,
        category: StateCategory,
        color: Option<&str>,
    ) -> ServiceResult<WorkflowState> {
        let name = name.trim();
        if name.is_empty() {
            return Err(ServiceError::invalid("状态列名称不能为空"));
        }
        let states = self.states()?;
        if states
            .iter()
            .any(|state| state.name.eq_ignore_ascii_case(name))
        {
            return Err(ServiceError::invalid(format!("状态列名称已存在：{name}")));
        }
        let color = match color.map(str::trim).filter(|value| !value.is_empty()) {
            Some(color) => Self::validate_state_color(color)?,
            None => category.color().to_string(),
        };
        let position = states
            .iter()
            .map(|state| state.position)
            .max()
            .unwrap_or(-1)
            + 1;
        let state = WorkflowState {
            id: StateId::new(),
            workspace_id: self.workspace().id,
            name: name.to_string(),
            category,
            position,
            color,
        };
        self.store().insert_state(&state)?;
        Ok(state)
    }

    /// 删除状态列；同类别至少保留一个，且不能仍被任务或项目工作流引用。
    pub fn delete_workflow_state(&self, id: StateId) -> ServiceResult<WorkflowState> {
        let states = self.states()?;
        let state = states
            .iter()
            .find(|state| state.id == id)
            .cloned()
            .ok_or_else(|| ServiceError::not_found("状态列", id))?;
        let same_category = states
            .iter()
            .filter(|item| item.category == state.category)
            .count();
        if same_category <= 1 {
            return Err(ServiceError::invalid(format!(
                "类别 {} 至少需要保留一个状态列",
                state.category
            )));
        }
        if !self.store().delete_state(id)? {
            return Err(ServiceError::Conflict(
                "状态列仍被任务或项目工作流使用，无法删除".into(),
            ));
        }
        Ok(state)
    }

    /// 项目工作流：未显式配置时返回工作区全部状态，custom=false。
    pub fn project_workflow_info(&self, project_id: ProjectId) -> ServiceResult<ProjectWorkflow> {
        let _ = self.project(project_id)?;
        let ids = self.store().list_project_workflow_ids(project_id)?;
        let states = self.states()?;
        if ids.is_empty() {
            return Ok(ProjectWorkflow {
                project_id,
                custom: false,
                states,
            });
        }
        let mut ordered = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(state) = states.iter().find(|state| state.id == id) {
                ordered.push(state.clone());
            }
        }
        Ok(ProjectWorkflow {
            project_id,
            custom: true,
            states: ordered,
        })
    }

    /// 设置项目工作流顺序；空列表等价于重置为工作区默认。
    pub fn set_project_workflow(
        &self,
        project_id: ProjectId,
        state_ids: &[StateId],
    ) -> ServiceResult<ProjectWorkflow> {
        let _ = self.project(project_id)?;
        if state_ids.is_empty() {
            self.store().set_project_workflow(project_id, &[])?;
            return self.project_workflow_info(project_id);
        }
        let states = self.states()?;
        let mut seen = std::collections::HashSet::new();
        for id in state_ids {
            if !seen.insert(*id) {
                return Err(ServiceError::invalid(format!("状态列重复：{id}")));
            }
            if !states.iter().any(|state| state.id == *id) {
                return Err(ServiceError::not_found("状态列", id));
            }
        }
        for category in StateCategory::ALL {
            let covered = state_ids.iter().any(|id| {
                states
                    .iter()
                    .any(|state| state.id == *id && state.category == category)
            });
            if !covered {
                return Err(ServiceError::invalid(format!(
                    "项目工作流缺少类别 {} 的状态列",
                    category
                )));
            }
        }
        self.store().set_project_workflow(project_id, state_ids)?;
        self.project_workflow_info(project_id)
    }

    pub fn reset_project_workflow(&self, project_id: ProjectId) -> ServiceResult<ProjectWorkflow> {
        self.set_project_workflow(project_id, &[])
    }

    /// 项目生效的状态列：自定义项目工作流优先，否则用工作区全部状态。
    pub(crate) fn project_states(
        &self,
        project_id: Option<ProjectId>,
    ) -> ServiceResult<Vec<WorkflowState>> {
        match project_id {
            Some(project_id) => {
                let workflow = self.project_workflow_info(project_id)?;
                if workflow.custom {
                    Ok(workflow.states)
                } else {
                    self.states()
                }
            }
            None => self.states(),
        }
    }

    pub fn state_of_category_for(
        &self,
        project_id: Option<ProjectId>,
        category: StateCategory,
    ) -> ServiceResult<StateId> {
        self.project_states(project_id)?
            .into_iter()
            .find(|state| state.category == category)
            .map(|state| state.id)
            .ok_or_else(|| {
                ServiceError::invalid(format!(
                    "项目或工作区缺少 {category} 状态列"
                ))
            })
    }

    /// 修改状态列的名称与颜色；类别与状态机语义不变。
    pub fn update_workflow_state(
        &self,
        id: teamai_core::ids::StateId,
        name: Option<&str>,
        color: Option<&str>,
    ) -> ServiceResult<WorkflowState> {
        if name.is_none() && color.is_none() {
            return Err(ServiceError::invalid("至少提供 name 或 color"));
        }
        let states = self.states()?;
        let mut state = states
            .iter()
            .find(|s| s.id == id)
            .cloned()
            .ok_or_else(|| ServiceError::not_found("状态列", id))?;
        if let Some(name) = name {
            let name = name.trim();
            if name.is_empty() {
                return Err(ServiceError::invalid("状态列名称不能为空"));
            }
            if states
                .iter()
                .any(|s| s.id != id && s.name.eq_ignore_ascii_case(name))
            {
                return Err(ServiceError::invalid(format!("状态列名称已存在：{name}")));
            }
            state.name = name.to_string();
        }
        if let Some(color) = color {
            state.color = Self::validate_state_color(color)?;
        }
        self.store().update_state(&state)?;
        Ok(state)
    }

    /// 上移或下移状态列，并归一化顺序；返回移动后的全部状态列。
    pub fn move_workflow_state(
        &self,
        id: teamai_core::ids::StateId,
        direction: &str,
    ) -> ServiceResult<Vec<WorkflowState>> {
        let up = match direction.trim().to_ascii_lowercase().as_str() {
            "up" | "上" | "上移" | "prev" | "left" => true,
            "down" | "下" | "下移" | "next" | "right" => false,
            other => {
                return Err(ServiceError::invalid(format!(
                    "未知移动方向：{other}（up/down）"
                )));
            }
        };
        let mut states = self.states()?;
        let idx = states
            .iter()
            .position(|s| s.id == id)
            .ok_or_else(|| ServiceError::not_found("状态列", id))?;
        let target = if up {
            idx.checked_sub(1)
                .ok_or_else(|| ServiceError::invalid("状态列已经在最前面"))?
        } else if idx + 1 < states.len() {
            idx + 1
        } else {
            return Err(ServiceError::invalid("状态列已经在最后面"));
        };
        states.swap(idx, target);
        for (pos, state) in states.iter_mut().enumerate() {
            let position = pos as i32;
            if state.position != position {
                state.position = position;
                self.store().update_state(state)?;
            }
        }
        Ok(states)
    }

    pub fn state(&self, id: StateId) -> ServiceResult<WorkflowState> {
        self.states()?
            .into_iter()
            .find(|s| s.id == id)
            .ok_or_else(|| ServiceError::not_found("状态列", id))
    }

    pub fn state_of_category(&self, category: StateCategory) -> ServiceResult<StateId> {
        self.states()?
            .into_iter()
            .find(|s| s.category == category)
            .map(|s| s.id)
            .ok_or_else(|| ServiceError::invalid(format!("工作区缺少 {category} 状态列")))
    }

    pub fn members(&self) -> ServiceResult<Vec<Member>> {
        self.members_filtered(None, None)
    }

    /// 成员列表，可按角色（owner/admin/member/viewer）与类型（human/agent）过滤。
    pub fn members_filtered(
        &self,
        role: Option<&str>,
        kind: Option<&str>,
    ) -> ServiceResult<Vec<Member>> {
        let mut list = self.store.list_members(self.workspace().id)?;
        if let Some(raw) = role.map(str::trim).filter(|s| !s.is_empty()) {
            let want = match raw.to_ascii_lowercase().as_str() {
                "all" | "*" | "全部" => None,
                "owner" | "所有者" => Some(teamai_core::org::Role::Owner),
                "admin" | "管理员" => Some(teamai_core::org::Role::Admin),
                "member" | "成员" => Some(teamai_core::org::Role::Member),
                "viewer" | "只读" | "访客" => Some(teamai_core::org::Role::Viewer),
                other => {
                    return Err(ServiceError::invalid(format!(
                        "未知成员角色：{other}（支持 owner/admin/member/viewer）"
                    )));
                }
            };
            if let Some(want) = want {
                list.retain(|m| m.role == want);
            }
        }
        if let Some(raw) = kind.map(str::trim).filter(|s| !s.is_empty()) {
            let want_agent = match raw.to_ascii_lowercase().as_str() {
                "all" | "*" | "全部" => None,
                "human" | "人类" | "人" => Some(false),
                "agent" | "智能体" => Some(true),
                other => {
                    return Err(ServiceError::invalid(format!(
                        "未知成员类型：{other}（支持 human/agent/all）"
                    )));
                }
            };
            if let Some(want_agent) = want_agent {
                list.retain(|m| m.is_agent() == want_agent);
            }
        }
        Ok(list)
    }

    pub fn humans(&self) -> ServiceResult<Vec<Member>> {
        Ok(self
            .members()?
            .into_iter()
            .filter(|m| !m.is_agent())
            .collect())
    }

    pub fn agents(&self) -> ServiceResult<Vec<Agent>> {
        self.agents_filtered(None)
    }

    /// 智能体列表，可按启用状态过滤（启用=未停用）。
    pub fn agents_filtered(&self, enabled: Option<bool>) -> ServiceResult<Vec<Agent>> {
        let agents = self.store.list_agents(self.workspace().id)?;
        Ok(match enabled {
            None => agents,
            Some(true) => agents
                .into_iter()
                .filter(|a| a.status != teamai_core::agent::AgentStatus::Disabled)
                .collect(),
            Some(false) => agents
                .into_iter()
                .filter(|a| a.status == teamai_core::agent::AgentStatus::Disabled)
                .collect(),
        })
    }

    pub fn projects(&self) -> ServiceResult<Vec<Project>> {
        Ok(self.store.list_projects(self.workspace().id)?)
    }

    pub fn project(&self, id: ProjectId) -> ServiceResult<Project> {
        self.store
            .get_project(id)?
            .ok_or_else(|| ServiceError::not_found("项目", id))
    }

    pub fn labels(&self) -> ServiceResult<Vec<Label>> {
        Ok(self.store.list_labels(self.workspace().id)?)
    }

    pub fn squads(&self) -> ServiceResult<Vec<Squad>> {
        Ok(self.store.list_squads(self.workspace().id)?)
    }

    pub fn skills(&self) -> ServiceResult<Vec<Skill>> {
        self.skills_filtered(None, None)
    }

    /// 技能列表，可按来源（local / repo / all）与启用状态过滤。
    pub fn skills_filtered(
        &self,
        source: Option<&str>,
        enabled: Option<bool>,
    ) -> ServiceResult<Vec<Skill>> {
        let skills = self.store.list_skills(self.workspace().id)?;
        let want = match source.map(str::trim).filter(|s| !s.is_empty()) {
            None => None,
            Some(raw) => match raw.to_ascii_lowercase().as_str() {
                "all" | "*" | "全部" => None,
                "local" | "本地" => Some(teamai_core::org::SkillSource::Local),
                "repo" | "仓库" | "仓库同步" => Some(teamai_core::org::SkillSource::Repo),
                other => {
                    return Err(ServiceError::invalid(format!(
                        "未知技能来源：{other}（支持 local/repo/all）"
                    )));
                }
            },
        };
        Ok(skills
            .into_iter()
            .filter(|s| want.is_none_or(|source| s.source == source))
            .filter(|s| enabled.is_none_or(|want| s.enabled == want))
            .collect())
    }

    pub fn autopilots(&self) -> ServiceResult<Vec<Autopilot>> {
        self.autopilots_filtered(None, None)
    }

    /// Autopilot 列表，可按启用状态与触发方式（manual / cron / webhook）过滤。
    pub fn autopilots_filtered(
        &self,
        enabled: Option<bool>,
        trigger: Option<&str>,
    ) -> ServiceResult<Vec<Autopilot>> {
        let mut autos = self.store.list_autopilots(self.workspace().id)?;
        if let Some(enabled) = enabled {
            autos.retain(|a| a.enabled == enabled);
        }
        if let Some(raw) = trigger.map(str::trim).filter(|s| !s.is_empty()) {
            let want = match raw.to_ascii_lowercase().as_str() {
                "all" | "*" | "全部" => None,
                "manual" | "手动" => Some(teamai_core::automation::TriggerKind::Manual),
                "cron" | "定时" => Some(teamai_core::automation::TriggerKind::Cron),
                "webhook" | "钩子" => Some(teamai_core::automation::TriggerKind::Webhook),
                other => {
                    return Err(ServiceError::invalid(format!(
                        "未知触发方式：{other}（支持 manual/cron/webhook）"
                    )));
                }
            };
            if let Some(want) = want {
                autos.retain(|a| a.trigger == want);
            }
        }
        Ok(autos)
    }

    pub fn integrations(&self) -> ServiceResult<Vec<Integration>> {
        self.integrations_filtered(None, None)
    }

    /// 集成列表，可按启用状态与类型（github/gitlab/gitea/forgejo）过滤。
    pub fn integrations_filtered(
        &self,
        enabled: Option<bool>,
        kind: Option<&str>,
    ) -> ServiceResult<Vec<Integration>> {
        let mut list = self.store.list_integrations(self.workspace().id)?;
        if let Some(enabled) = enabled {
            list.retain(|i| i.enabled == enabled);
        }
        if let Some(raw) = kind.map(str::trim).filter(|s| !s.is_empty()) {
            let want = match raw.to_ascii_lowercase().as_str() {
                "all" | "*" | "全部" => None,
                "github" => Some(teamai_core::integration::IntegrationKind::GitHub),
                "gitlab" => Some(teamai_core::integration::IntegrationKind::GitLab),
                "gitea" => Some(teamai_core::integration::IntegrationKind::Gitea),
                "forgejo" => Some(teamai_core::integration::IntegrationKind::Forgejo),
                other => {
                    return Err(ServiceError::invalid(format!(
                        "未知集成类型：{other}（支持 github/gitlab/gitea/forgejo）"
                    )));
                }
            };
            if let Some(want) = want {
                list.retain(|i| i.kind == want);
            }
        }
        Ok(list)
    }

    pub fn channels(&self) -> ServiceResult<Vec<Channel>> {
        self.channels_filtered(None, None)
    }

    /// 渠道列表，可按启用状态与类型（slack/feishu/dingtalk/wecom/telegram/wechat/webhook）过滤。
    pub fn channels_filtered(
        &self,
        enabled: Option<bool>,
        kind: Option<&str>,
    ) -> ServiceResult<Vec<Channel>> {
        let mut list = self.store.list_channels(self.workspace().id)?;
        if let Some(enabled) = enabled {
            list.retain(|c| c.enabled == enabled);
        }
        if let Some(raw) = kind.map(str::trim).filter(|s| !s.is_empty()) {
            let lower = raw.to_ascii_lowercase();
            let want = if lower == "all" || lower == "*" || lower == "全部" {
                None
            } else {
                let normalized = match lower.as_str() {
                    "lark" | "飞书" => "feishu",
                    "ding_talk" | "钉钉" => "dingtalk",
                    "wecom" | "wechatwork" | "企业微信" => "wecom",
                    "wechat" | "微信" => "wechat",
                    other => other,
                };
                let found = teamai_core::integration::ChannelKind::ALL
                    .iter()
                    .find(|k| k.as_str() == normalized)
                    .copied()
                    .ok_or_else(|| {
                        ServiceError::invalid(format!(
                            "未知渠道类型：{raw}（支持 slack/feishu/dingtalk/wecom/telegram/wechat/webhook）"
                        ))
                    })?;
                Some(found)
            };
            if let Some(want) = want {
                list.retain(|c| c.kind == want);
            }
        }
        Ok(list)
    }

    // ------------------------------------------------------------ 任务查询

    pub fn issues(&self, filter: &IssueFilter) -> ServiceResult<Vec<Issue>> {
        Ok(self.store.list_issues(self.workspace().id, filter)?)
    }

    /// 看板用：全部未关闭任务。
    pub fn open_issues(&self) -> ServiceResult<Vec<Issue>> {
        self.issues(&IssueFilter {
            open_only: true,
            ..Default::default()
        })
    }

    pub fn issue(&self, id: IssueId) -> ServiceResult<Issue> {
        self.store
            .get_issue(id)?
            .ok_or_else(|| ServiceError::not_found("任务", id))
    }

    /// 按 `TEAM-12` 或纯数字找任务。
    pub fn issue_by_key(&self, key: &str) -> ServiceResult<Option<Issue>> {
        let key = key.trim().trim_start_matches('#');
        let (prefix, number) = key.rsplit_once('-').unwrap_or(("", key));
        let number: i64 = number
            .parse()
            .map_err(|_| ServiceError::invalid(format!("无法解析的任务编号: {key}")))?;
        let project = if prefix.is_empty() {
            None
        } else {
            self.projects()?
                .into_iter()
                .find(|p| p.key.eq_ignore_ascii_case(prefix))
        };
        let candidates = self.issues(&IssueFilter {
            project_id: project.map(|p| p.id),
            ..Default::default()
        })?;
        Ok(candidates.into_iter().find(|i| i.number == number))
    }

    pub fn comments(&self, issue: IssueId, limit: usize) -> ServiceResult<Vec<Comment>> {
        Ok(self.store.list_comments(issue, limit)?)
    }

    pub fn runs(&self, issue: IssueId, limit: usize) -> ServiceResult<Vec<Run>> {
        Ok(self.store.list_runs(issue, limit)?)
    }

    pub fn active_runs(&self) -> ServiceResult<Vec<Run>> {
        Ok(self.store.list_active_runs(self.workspace().id)?)
    }

    pub fn reviews(&self, issue: IssueId) -> ServiceResult<Vec<Review>> {
        Ok(self.store.list_reviews(issue)?)
    }

    pub fn run_logs(
        &self,
        run: RunId,
        after_seq: i64,
        limit: usize,
    ) -> ServiceResult<Vec<teamai_core::exec::RunLogEntry>> {
        Ok(self.store.list_logs(run, after_seq, limit)?)
    }

    /// 运行日志，可按类型（逗号多选）过滤；过滤在分页截断前完成。
    pub fn run_logs_filtered(
        &self,
        run: RunId,
        after_seq: i64,
        limit: usize,
        kinds: Option<&str>,
    ) -> ServiceResult<Vec<teamai_core::exec::RunLogEntry>> {
        let Some(raw) = kinds.map(str::trim).filter(|s| !s.is_empty()) else {
            return self.run_logs(run, after_seq, limit);
        };
        let mut wanted: Vec<teamai_core::exec::RunLogKind> = Vec::new();
        for token in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            match token.to_ascii_lowercase().as_str() {
                "all" | "*" | "全部" => return self.run_logs(run, after_seq, limit),
                "text" | "文本" => wanted.push(teamai_core::exec::RunLogKind::Text),
                "thought" | "thinking" | "思考" => {
                    wanted.push(teamai_core::exec::RunLogKind::Thought)
                }
                "tool" | "工具" => {
                    wanted.push(teamai_core::exec::RunLogKind::ToolCall);
                    wanted.push(teamai_core::exec::RunLogKind::ToolResult);
                }
                "tool_call" | "toolcall" => {
                    wanted.push(teamai_core::exec::RunLogKind::ToolCall)
                }
                "tool_result" | "toolresult" => {
                    wanted.push(teamai_core::exec::RunLogKind::ToolResult)
                }
                "permission" | "权限" => {
                    wanted.push(teamai_core::exec::RunLogKind::Permission)
                }
                "usage" | "用量" => wanted.push(teamai_core::exec::RunLogKind::Usage),
                "system" | "系统" => wanted.push(teamai_core::exec::RunLogKind::System),
                "error" | "错误" => wanted.push(teamai_core::exec::RunLogKind::Error),
                other => {
                    return Err(ServiceError::invalid(format!(
                        "未知日志类型：{other}（支持 text/thought/tool/permission/usage/system/error）"
                    )));
                }
            }
        }
        wanted.sort_by_key(|k| *k as u8);
        wanted.dedup();
        if wanted.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        let mut cursor = after_seq;
        loop {
            let batch = self.store.list_logs(run, cursor, 500)?;
            if batch.is_empty() {
                break;
            }
            let last_seq = batch.last().map(|l| l.seq).unwrap_or(cursor);
            for entry in batch {
                if wanted.contains(&entry.kind) {
                    out.push(entry);
                    if out.len() >= limit {
                        return Ok(out);
                    }
                }
            }
            if last_seq <= cursor {
                break;
            }
            cursor = last_seq;
        }
        Ok(out)
    }

    pub fn usage_total(&self) -> ServiceResult<Usage> {
        Ok(self.store.workspace_usage(self.workspace().id)?)
    }

    // ------------------------------------------------------------ 收件箱

    pub fn inbox(&self, unread_only: bool, limit: usize) -> ServiceResult<Vec<InboxItem>> {
        self.inbox_for(&self.me(), unread_only, limit)
    }

    /// 指定成员的收件箱；HTTP 按当前令牌成员读取，桌面端/CLI 本地模式用 `inbox()`。
    pub fn inbox_for(
        &self,
        actor: &Member,
        unread_only: bool,
        limit: usize,
    ) -> ServiceResult<Vec<InboxItem>> {
        Ok(self.store.list_inbox(actor.id, unread_only, limit)?)
    }

    /// 收件箱列表，可按通知类型过滤（如 overdue / review_requested）。
    pub fn inbox_filtered(
        &self,
        unread_only: bool,
        kind: Option<teamai_core::collab::InboxKind>,
        limit: usize,
    ) -> ServiceResult<Vec<InboxItem>> {
        self.inbox_filtered_kinds(unread_only, kind.map(|k| k.as_str()), limit)
    }

    /// 收件箱列表，可按通知类型过滤；多个类型用逗号分隔。
    pub fn inbox_filtered_kinds(
        &self,
        unread_only: bool,
        kinds: Option<&str>,
        limit: usize,
    ) -> ServiceResult<Vec<InboxItem>> {
        self.inbox_filtered_kinds_for(&self.me(), unread_only, kinds, limit)
    }

    /// 指定成员的收件箱列表，可按通知类型过滤（逗号分隔多个）。
    pub fn inbox_filtered_kinds_for(
        &self,
        actor: &Member,
        unread_only: bool,
        kinds: Option<&str>,
        limit: usize,
    ) -> ServiceResult<Vec<InboxItem>> {
        let limit = limit.clamp(1, 500);
        let Some(raw) = kinds.map(str::trim).filter(|s| !s.is_empty()) else {
            return self.inbox_for(actor, unread_only, limit);
        };
        let mut wants = Vec::new();
        for part in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            let kind = teamai_core::collab::InboxKind::parse(part)
                .ok_or_else(|| ServiceError::invalid(format!("未知通知类型：{part}")))?;
            if !wants.contains(&kind) {
                wants.push(kind);
            }
        }
        let items = self.store().list_inbox(actor.id, unread_only, 500)?;
        Ok(items
            .into_iter()
            .filter(|i| wants.contains(&i.kind))
            .take(limit)
            .collect())
    }

    pub fn unread_count(&self) -> ServiceResult<i64> {
        self.unread_count_for(&self.me())
    }

    pub fn unread_count_for(&self, actor: &Member) -> ServiceResult<i64> {
        Ok(self.store.unread_count(actor.id)?)
    }

    /// 未读数，可按通知类型过滤（逗号分隔多个）。
    pub fn unread_count_filtered(&self, kinds: Option<&str>) -> ServiceResult<i64> {
        self.unread_count_filtered_for(&self.me(), kinds)
    }

    pub fn unread_count_filtered_for(
        &self,
        actor: &Member,
        kinds: Option<&str>,
    ) -> ServiceResult<i64> {
        let Some(raw) = kinds.map(str::trim).filter(|s| !s.is_empty()) else {
            return self.unread_count_for(actor);
        };
        Ok(self
            .inbox_filtered_kinds_for(actor, true, Some(raw), 500)?
            .len() as i64)
    }

    pub fn mark_inbox_read(&self, id: InboxItemId) -> ServiceResult<()> {
        self.mark_inbox_read_for(&self.me(), id)
    }

    pub fn mark_inbox_read_for(&self, actor: &Member, id: InboxItemId) -> ServiceResult<()> {
        self.owned_inbox(actor, id)?;
        self.store.mark_inbox_read_for(id, actor.id)?;
        Ok(())
    }

    pub fn mark_inbox_unread(&self, id: InboxItemId) -> ServiceResult<()> {
        self.mark_inbox_unread_for(&self.me(), id)
    }

    pub fn mark_inbox_unread_for(&self, actor: &Member, id: InboxItemId) -> ServiceResult<()> {
        self.owned_inbox(actor, id)?;
        self.store.mark_inbox_unread_for(id, actor.id)?;
        Ok(())
    }

    pub fn delete_inbox(&self, id: InboxItemId) -> ServiceResult<()> {
        self.delete_inbox_for(&self.me(), id)
    }

    pub fn delete_inbox_for(&self, actor: &Member, id: InboxItemId) -> ServiceResult<()> {
        self.owned_inbox(actor, id)?;
        self.store.delete_inbox_for(id, actor.id)?;
        Ok(())
    }

    pub fn clear_read_inbox(&self) -> ServiceResult<usize> {
        self.clear_read_inbox_for(&self.me())
    }

    pub fn clear_read_inbox_for(&self, actor: &Member) -> ServiceResult<usize> {
        Ok(self.store.clear_read_inbox(actor.id)?)
    }

    pub fn mark_all_inbox_read(&self) -> ServiceResult<usize> {
        self.mark_all_inbox_read_for(&self.me())
    }

    pub fn mark_all_inbox_read_for(&self, actor: &Member) -> ServiceResult<usize> {
        Ok(self.store.mark_all_inbox_read(actor.id)?)
    }

    pub fn mark_inbox_kind_read(
        &self,
        kind: teamai_core::collab::InboxKind,
    ) -> ServiceResult<usize> {
        self.mark_inbox_kinds_read(&[kind])
    }

    pub fn mark_inbox_kinds_read(
        &self,
        kinds: &[teamai_core::collab::InboxKind],
    ) -> ServiceResult<usize> {
        self.mark_inbox_kinds_read_for(&self.me(), kinds)
    }

    pub fn mark_inbox_kinds_read_for(
        &self,
        actor: &Member,
        kinds: &[teamai_core::collab::InboxKind],
    ) -> ServiceResult<usize> {
        let now = teamai_core::time::now_ms();
        let mut marked = 0usize;
        for kind in kinds {
            marked += self
                .store
                .mark_inbox_kind_read(actor.id, kind.as_str(), now)?;
        }
        Ok(marked)
    }

    fn owned_inbox(
        &self,
        actor: &Member,
        id: InboxItemId,
    ) -> ServiceResult<InboxItem> {
        let item = self
            .store
            .get_inbox(id)?
            .ok_or_else(|| ServiceError::not_found("收件箱条目", id))?;
        if item.recipient != actor.id {
            return Err(ServiceError::Forbidden(
                "不能操作他人的收件箱通知".into(),
            ));
        }
        Ok(item)
    }

    /// 投递一条收件箱，同时广播。
    pub(crate) fn deliver_inbox(&self, item: InboxItem) -> ServiceResult<()> {
        self.store.insert_inbox(&item)?;
        self.store.publish(DomainEvent::new(
            self.workspace().id,
            teamai_core::event::EventKind::InboxReceived {
                item: item.id,
                kind: item.kind,
            },
        ))?;
        Ok(())
    }
}
