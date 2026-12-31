//! 命令层与数据来源之间的那一层。
//!
//! [`Ctx`] 只有两种形态：本机直连 SQLite（[`Ctx::Local`]）或走 HTTP（[`Ctx::Remote`]）。
//! 命令实现只认 `Ctx`，所以同一段代码在两种后端下跑出来的是同一套结果——
//! 这也是 `--server` 能与本地模式「行为一致」的实现基础。
//!
//! 渲染需要的那几张查找表（状态名、成员名、项目短码）单独抽成 [`Lookup`]：
//! 一次取齐，避免每条任务都查一遍库。

use std::collections::HashMap;
use std::sync::Arc;

use teamai_core::agent::Agent;
use teamai_core::agent::AgentStatus;
use teamai_core::attachment::{Attachment, Deliverable};
use teamai_core::automation::{ChatMessage, ChatThread};
use teamai_core::collab::InboxItem;
use teamai_core::doc::{DocComment, DocRevision};
use teamai_core::event::DomainEvent;
use teamai_core::exec::{Review, ReviewVerdict, Run, RunLogEntry};
use teamai_core::ids::{
    AgentId, AttachmentId, BatchId, ChannelId, ChatThreadId, CommentId, DocCommentId,
    InboxItemId, IntegrationId, IssueId, MemberId, ProjectId, PullRequestId, RunId, RuntimeId,
    SquadId, StateId,
};
use teamai_core::integration::{
    Channel, ChannelKind, Integration, IntegrationKind, PullRequest, PullRequestStatus,
};
use teamai_core::issue::{Activity, Comment, Issue, IssuePriority, IssueRelation, RelationKind};
use teamai_core::issue_batch::IssueBatch;
use teamai_core::issue_view::{
    IssueView, IssueViewScopeType, builtin_issue_view,
};
use teamai_core::org::{AgentAccess, Invitation, Member, MemberToken, Role, Squad};
use teamai_core::project::{AccessLevel, Project, ProjectAccess, ProjectDoc, ProjectWorkflow};
use teamai_core::property::IssueProperty;
use teamai_core::usage::{AgentUsage, IssueUsage, Usage};
use teamai_core::workflow::{StateCategory, WorkflowState};
use teamai_service::{BatchIssuePatch, NewAttachment, NewIssue, Team, ViewPatch};
use teamai_store::IssueFilter;

use crate::CliResult;
use crate::remote::Remote;

#[derive(Debug, Clone)]
pub struct WorkspaceInfo {
    pub workspace: teamai_core::org::Workspace,
    pub me_name: String,
    pub repo: String,
    pub issue_count: usize,
    pub open_issues: usize,
    pub agent_count: usize,
    pub total_tokens: i64,
    pub cost_usd: f64,
    pub states: Vec<String>,
}

pub enum Ctx {
    Local(Arc<Team>),
    Remote(Remote),
}

impl Ctx {
    pub fn local(team: Arc<Team>) -> Self {
        Self::Local(team)
    }

    pub fn remote(server: &str, token: &str) -> CliResult<Self> {
        Ok(Self::Remote(Remote::new(server, token)?))
    }

    /// 只有本机命令（serve / run / mcp / agent …）才需要拿到 `Team`。
    ///
    /// 远端模式下直接说清楚是哪个命令不可用，比笼统报「命令只在本机模式可用」好定位。
    pub fn team(&self, cmd: &str) -> CliResult<&Arc<Team>> {
        match self {
            Self::Local(team) => Ok(team),
            Self::Remote(_) => {
                Err(format!("命令 `{cmd}` 只在本机模式下可用，去掉 --server 再试").into())
            }
        }
    }

    // ------------------------------------------------------------ 元数据

    pub fn states(&self) -> CliResult<Vec<WorkflowState>> {
        match self {
            Self::Local(t) => Ok(t.states()?),
            Self::Remote(r) => r.states(),
        }
    }

    pub fn create_workflow_state(
        &self,
        name: &str,
        category: StateCategory,
        color: Option<&str>,
    ) -> CliResult<WorkflowState> {
        match self {
            Self::Local(t) => Ok(t.create_workflow_state(name, category, color)?),
            Self::Remote(r) => r.create_workflow_state(name, category, color),
        }
    }

    pub fn delete_workflow_state(&self, id: teamai_core::ids::StateId) -> CliResult<()> {
        match self {
            Self::Local(t) => {
                let _ = t.delete_workflow_state(id)?;
                Ok(())
            }
            Self::Remote(r) => r.delete_workflow_state(id),
        }
    }

    pub fn update_workflow_state(
        &self,
        id: teamai_core::ids::StateId,
        name: Option<&str>,
        color: Option<&str>,
    ) -> CliResult<WorkflowState> {
        match self {
            Self::Local(t) => Ok(t.update_workflow_state(id, name, color)?),
            Self::Remote(r) => r.update_workflow_state(id, name, color),
        }
    }

    pub fn move_workflow_state(
        &self,
        id: teamai_core::ids::StateId,
        direction: &str,
    ) -> CliResult<Vec<WorkflowState>> {
        match self {
            Self::Local(t) => Ok(t.move_workflow_state(id, direction)?),
            Self::Remote(r) => r.move_workflow_state(id, direction),
        }
    }

    pub fn project_workflow(&self, project_id: ProjectId) -> CliResult<ProjectWorkflow> {
        match self {
            Self::Local(t) => Ok(t.project_workflow_info(project_id)?),
            Self::Remote(r) => r.project_workflow(project_id),
        }
    }

    pub fn set_project_workflow(
        &self,
        project_id: ProjectId,
        state_ids: &[teamai_core::ids::StateId],
    ) -> CliResult<ProjectWorkflow> {
        match self {
            Self::Local(t) => Ok(t.set_project_workflow(project_id, state_ids)?),
            Self::Remote(r) => r.set_project_workflow(project_id, state_ids),
        }
    }

    pub fn reset_project_workflow(&self, project_id: ProjectId) -> CliResult<ProjectWorkflow> {
        match self {
            Self::Local(t) => Ok(t.reset_project_workflow(project_id)?),
            Self::Remote(r) => r.reset_project_workflow(project_id),
        }
    }

    pub fn members(&self) -> CliResult<Vec<Member>> {
        self.members_filtered(None, None)
    }

    pub fn members_filtered(
        &self,
        role: Option<&str>,
        kind: Option<&str>,
    ) -> CliResult<Vec<Member>> {
        match self {
            Self::Local(t) => Ok(t.members_filtered(role, kind)?),
            Self::Remote(r) => r.members_filtered(role, kind),
        }
    }

    pub fn create_member(
        &self,
        name: &str,
        email: Option<String>,
        role: Role,
    ) -> CliResult<Member> {
        match self {
            Self::Local(t) => Ok(t.create_member(name, email, role)?),
            Self::Remote(r) => r.create_member(name, email, role),
        }
    }

    pub fn update_member(&self, member: Member) -> CliResult<Member> {
        match self {
            Self::Local(t) => Ok(t.update_member(member)?),
            Self::Remote(r) => r.update_member(member),
        }
    }

    pub fn delete_member(&self, id: MemberId) -> CliResult<()> {
        match self {
            Self::Local(t) => Ok(t.delete_member(id)?),
            Self::Remote(r) => r.delete_member(id),
        }
    }

    pub fn invitations(&self) -> CliResult<Vec<Invitation>> {
        match self {
            Self::Local(t) => Ok(t.invitations()?),
            Self::Remote(r) => r.invitations(),
        }
    }

    pub fn invite(&self, email: &str, role: Role) -> CliResult<Invitation> {
        match self {
            Self::Local(t) => Ok(t.invite(email, role)?),
            Self::Remote(r) => r.invite(email, role),
        }
    }

    pub fn accept_invitation(
        &self,
        id: teamai_core::ids::InvitationId,
        name: &str,
    ) -> CliResult<Member> {
        match self {
            Self::Local(t) => Ok(t.accept_invitation(id, name)?),
            Self::Remote(r) => r.accept_invitation(id, name),
        }
    }

    pub fn revoke_invitation(
        &self,
        id: teamai_core::ids::InvitationId,
    ) -> CliResult<Invitation> {
        match self {
            Self::Local(t) => Ok(t.revoke_invitation(id)?),
            Self::Remote(r) => r.revoke_invitation(id),
        }
    }

    pub fn member_tokens(&self) -> CliResult<Vec<MemberToken>> {
        match self {
            Self::Local(t) => Ok(t.member_tokens()?),
            Self::Remote(r) => r.member_tokens(),
        }
    }

    pub fn create_member_token(
        &self,
        member_id: MemberId,
        name: &str,
    ) -> CliResult<(MemberToken, String)> {
        match self {
            Self::Local(t) => Ok(t.create_member_token(member_id, name)?),
            Self::Remote(r) => r.create_member_token(member_id, name),
        }
    }

    pub fn revoke_member_token(&self, id: teamai_core::ids::TokenId) -> CliResult<()> {
        match self {
            Self::Local(t) => Ok(t.revoke_member_token(id)?),
            Self::Remote(r) => r.revoke_member_token(id),
        }
    }

    pub fn member_agent_access(&self, member_id: MemberId) -> CliResult<Vec<AgentAccess>> {
        match self {
            Self::Local(t) => Ok(t.member_agent_access(member_id)?),
            Self::Remote(r) => r.member_agent_access(member_id),
        }
    }

    pub fn set_agent_access(
        &self,
        member_id: MemberId,
        agent_id: AgentId,
    ) -> CliResult<AgentAccess> {
        match self {
            Self::Local(t) => Ok(t.set_agent_access(member_id, agent_id)?),
            Self::Remote(r) => r.set_agent_access(member_id, agent_id),
        }
    }

    pub fn remove_agent_access(
        &self,
        member_id: MemberId,
        agent_id: AgentId,
    ) -> CliResult<()> {
        match self {
            Self::Local(t) => Ok(t.remove_agent_access(member_id, agent_id)?),
            Self::Remote(r) => r.remove_agent_access(member_id, agent_id),
        }
    }

    pub fn projects(&self) -> CliResult<Vec<Project>> {
        match self {
            Self::Local(t) => Ok(t.projects()?),
            Self::Remote(r) => r.projects(),
        }
    }

    pub fn agents(&self) -> CliResult<Vec<Agent>> {
        self.agents_filtered(None)
    }

    pub fn agents_filtered(&self, enabled: Option<bool>) -> CliResult<Vec<Agent>> {
        match self {
            Self::Local(t) => Ok(t.agents_filtered(enabled)?),
            Self::Remote(r) => r.agents_filtered(enabled),
        }
    }

    pub fn runtimes(&self) -> CliResult<Vec<teamai_core::agent::Runtime>> {
        match self {
            Self::Local(t) => Ok(t.runtimes()?),
            Self::Remote(r) => r.runtimes(),
        }
    }

    pub fn detect_runtimes(&self) -> CliResult<Vec<teamai_core::agent::RuntimeApp>> {
        match self {
            Self::Local(t) => Ok(t.detect_local_runtime_apps()?),
            Self::Remote(r) => r.detect_runtimes(),
        }
    }

    pub fn providers(&self) -> CliResult<Vec<teamai_core::provider::ProviderInfo>> {
        match self {
            Self::Local(t) => Ok(t.providers()),
            Self::Remote(r) => r.providers(),
        }
    }

    pub fn labels(&self) -> CliResult<Vec<teamai_core::issue::Label>> {
        match self {
            Self::Local(t) => Ok(t.labels()?),
            Self::Remote(r) => r.labels(),
        }
    }

    pub fn properties(&self, include_archived: bool) -> CliResult<Vec<IssueProperty>> {
        match self {
            Self::Local(t) => Ok(t.properties(include_archived)?),
            Self::Remote(r) => r.properties(include_archived),
        }
    }

    pub fn create_property(&self, prop: IssueProperty) -> CliResult<IssueProperty> {
        match self {
            Self::Local(t) => Ok(t.create_property(prop)?),
            Self::Remote(r) => r.create_property(&prop),
        }
    }

    pub fn update_property(&self, prop: IssueProperty) -> CliResult<IssueProperty> {
        match self {
            Self::Local(t) => Ok(t.update_property(prop)?),
            Self::Remote(r) => r.update_property(&prop),
        }
    }

    pub fn set_property_archived(
        &self,
        id: teamai_core::ids::IssuePropertyId,
        archived: bool,
    ) -> CliResult<IssueProperty> {
        match self {
            Self::Local(t) => Ok(t.set_property_archived(id, archived)?),
            Self::Remote(r) => r.set_property_archived(id, archived),
        }
    }

    pub fn set_issue_property(
        &self,
        issue: IssueId,
        property: teamai_core::ids::IssuePropertyId,
        value: serde_json::Value,
    ) -> CliResult<Issue> {
        match self {
            Self::Local(t) => Ok(t.set_issue_property(issue, property, value)?),
            Self::Remote(r) => r.set_issue_property(issue, property, value),
        }
    }

    pub fn clear_issue_property(
        &self,
        issue: IssueId,
        property: teamai_core::ids::IssuePropertyId,
    ) -> CliResult<Issue> {
        match self {
            Self::Local(t) => Ok(t.clear_issue_property(issue, property)?),
            Self::Remote(r) => r.clear_issue_property(issue, property),
        }
    }

    pub fn saved_views(
        &self,
        scope_type: Option<&str>,
        project: Option<&str>,
    ) -> CliResult<Vec<IssueView>> {
        match self {
            Self::Local(t) => {
                let scope = match scope_type {
                    Some(raw) if raw != "all" => {
                        Some(raw.parse::<IssueViewScopeType>().map_err(|e| e.to_string())?)
                    }
                    _ => None,
                };
                let project_id = match project {
                    Some(raw) => {
                        let projects = t.projects()?;
                        Some(
                            projects
                                .into_iter()
                                .find(|p| {
                                    p.id.to_string() == raw
                                        || p.key.eq_ignore_ascii_case(raw)
                                        || p.name.eq_ignore_ascii_case(raw)
                                })
                                .ok_or_else(|| format!("找不到项目：{raw}"))?
                                .id,
                        )
                    }
                    None => None,
                };
                Ok(t.list_views(&t.me(), scope, project_id)?)
            }
            Self::Remote(r) => r.saved_views(scope_type, project),
        }
    }

    pub fn saved_view(&self, raw: &str) -> CliResult<Option<IssueView>> {
        match self {
            Self::Local(t) => {
                if let Ok(id) = raw.parse::<teamai_core::ids::IssueViewId>() {
                    match t.view(&t.me(), id) {
                        Ok(view) => return Ok(Some(view)),
                        Err(teamai_service::ServiceError::NotFound { .. }) => return Ok(None),
                        Err(e) => return Err(e.into()),
                    }
                }
                Ok(t.my_views()?
                    .into_iter()
                    .find(|view| view.name.eq_ignore_ascii_case(raw)))
            }
            Self::Remote(r) => r.saved_view(raw),
        }
    }

    pub fn create_view(&self, view: IssueView) -> CliResult<IssueView> {
        match self {
            Self::Local(t) => Ok(t.create_view(&t.me(), view)?),
            Self::Remote(r) => r.create_view(&view),
        }
    }

    pub fn update_view(
        &self,
        id: teamai_core::ids::IssueViewId,
        patch: ViewPatch,
    ) -> CliResult<IssueView> {
        match self {
            Self::Local(t) => Ok(t.update_view(&t.me(), id, patch)?),
            Self::Remote(r) => r.update_view(id, patch),
        }
    }

    pub fn delete_view(&self, id: teamai_core::ids::IssueViewId) -> CliResult<()> {
        match self {
            Self::Local(t) => Ok(t.delete_view(&t.me(), id)?),
            Self::Remote(r) => r.delete_view(id),
        }
    }

    pub fn view_issues(
        &self,
        view: &str,
        limit: Option<usize>,
        offset: usize,
    ) -> CliResult<(i64, Vec<Issue>)> {
        match self {
            Self::Local(t) => Ok(t.view_issues(&t.me(), view, limit, offset)?),
            Self::Remote(r) => r.view_issues(view, limit, offset),
        }
    }

    /// 视图是否内置（CLI 用来拒绝编辑/删除内置视图）。
    pub fn is_builtin_view(&self, raw: &str) -> bool {
        builtin_issue_view(raw).is_some()
            || teamai_core::issue_view::builtin_issue_views()
                .iter()
                .any(|view| view.name.eq_ignore_ascii_case(raw))
    }

    pub fn add_issue_label(
        &self,
        issue_id: IssueId,
        label_id: teamai_core::ids::LabelId,
    ) -> CliResult<Issue> {
        match self {
            Self::Local(t) => Ok(t.add_label(issue_id, label_id)?),
            Self::Remote(r) => r.add_issue_label(issue_id, label_id),
        }
    }

    pub fn remove_issue_label(
        &self,
        issue_id: IssueId,
        label_id: teamai_core::ids::LabelId,
    ) -> CliResult<Issue> {
        match self {
            Self::Local(t) => Ok(t.remove_label(issue_id, label_id)?),
            Self::Remote(r) => r.remove_issue_label(issue_id, label_id),
        }
    }

    pub fn skills(
        &self,
        source: Option<&str>,
        enabled: Option<bool>,
    ) -> CliResult<Vec<teamai_core::org::Skill>> {
        match self {
            Self::Local(t) => Ok(t.skills_filtered(source, enabled)?),
            Self::Remote(r) => r.skills(source, enabled),
        }
    }

    pub fn sync_repo_skills(&self) -> CliResult<teamai_service::SkillSyncReport> {
        match self {
            Self::Local(t) => Ok(t.sync_repo_skills()?),
            Self::Remote(r) => r.sync_repo_skills(),
        }
    }

    pub fn current_workspace(&self) -> CliResult<teamai_core::org::Workspace> {
        match self {
            Self::Local(t) => Ok(t.workspace().clone()),
            Self::Remote(r) => r.current_workspace(),
        }
    }

    pub fn workspaces(&self) -> CliResult<Vec<teamai_core::org::Workspace>> {
        match self {
            Self::Local(t) => Ok(t.workspaces()?),
            Self::Remote(r) => r.workspaces(),
        }
    }

    pub fn switch_workspace(&self, selector: &str) -> CliResult<teamai_core::org::Workspace> {
        match self {
            Self::Local(_) => Err(
                "本机模式每个命令是独立进程，请用 --workspace <slug|编号> 选择工作区；远程模式可在线切换"
                    .into(),
            ),
            Self::Remote(r) => r.switch_workspace(selector),
        }
    }

    pub fn workspace_info(&self) -> CliResult<WorkspaceInfo> {
        match self {
            Self::Local(t) => {
                let usage = t.usage_total()?;
                Ok(WorkspaceInfo {
                    workspace: t.workspace().clone(),
                    me_name: t.me().name.clone(),
                    repo: t.repo().display().to_string(),
                    issue_count: t.issues(&IssueFilter::default())?.len(),
                    open_issues: t.open_issues()?.len(),
                    agent_count: t.agents()?.len(),
                    total_tokens: usage.total_tokens(),
                    cost_usd: usage.cost_usd(),
                    states: t.states()?.into_iter().map(|s| s.name).collect(),
                })
            }
            Self::Remote(r) => r.workspace_info(),
        }
    }

    pub fn create_workspace(
        &self,
        name: &str,
        slug: Option<&str>,
    ) -> CliResult<teamai_core::org::Workspace> {
        match self {
            Self::Local(t) => Ok(t.create_workspace(name, slug)?),
            Self::Remote(r) => r.create_workspace(name, slug),
        }
    }

    pub fn update_workspace(
        &self,
        selector: &str,
        name: Option<&str>,
        slug: Option<&str>,
    ) -> CliResult<teamai_core::org::Workspace> {
        match self {
            Self::Local(t) => Ok(t.update_workspace(selector, name, slug)?),
            Self::Remote(r) => r.update_workspace(selector, name, slug),
        }
    }

    pub fn delete_workspace(&self, selector: &str) -> CliResult<teamai_core::org::Workspace> {
        match self {
            Self::Local(t) => Ok(t.delete_workspace(selector)?),
            Self::Remote(r) => r.delete_workspace(selector),
        }
    }

    pub fn squads(&self) -> CliResult<Vec<Squad>> {
        match self {
            Self::Local(t) => Ok(t.squads()?),
            Self::Remote(r) => r.squads(),
        }
    }

    pub fn create_squad(
        &self,
        name: &str,
        description: &str,
        leader_id: Option<MemberId>,
    ) -> CliResult<Squad> {
        match self {
            Self::Local(t) => {
                let mut squad = Squad::new(t.workspace().id, name);
                squad.description = description.to_string();
                squad.leader_id = leader_id;
                Ok(t.create_squad(squad)?)
            }
            Self::Remote(r) => r.create_squad(name, description, leader_id),
        }
    }

    pub fn update_squad(&self, squad: Squad) -> CliResult<Squad> {
        match self {
            Self::Local(t) => Ok(t.update_squad(squad)?),
            Self::Remote(r) => r.update_squad(&squad),
        }
    }

    pub fn delete_squad(&self, id: SquadId) -> CliResult<()> {
        match self {
            Self::Local(t) => Ok(t.delete_squad(id)?),
            Self::Remote(r) => r.delete_squad(id),
        }
    }

    pub fn squad_members(&self, id: SquadId) -> CliResult<Vec<MemberId>> {
        match self {
            Self::Local(t) => Ok(t.squad_members(id)?),
            Self::Remote(r) => r.squad_members(id),
        }
    }

    pub fn squads_of_member(&self, id: MemberId) -> CliResult<Vec<SquadId>> {
        match self {
            Self::Local(t) => Ok(t.squads_of_member(id)?),
            Self::Remote(r) => r.squads_of_member(id),
        }
    }

    // ------------------------------------------------------------ 管理对象

    pub fn create_agent(
        &self,
        name: &str,
        provider: &str,
        model: Option<String>,
        thinking_level: Option<String>,
        mcp_config: Option<serde_json::Value>,
        system_prompt: Option<String>,
        max_concurrency: Option<u32>,
        runtime_id: Option<RuntimeId>,
    ) -> CliResult<Agent> {
        match self {
            Self::Local(t) => {
                let mut agent = Agent::new(t.workspace().id, name, provider);
                agent.model = model;
                agent.thinking_level = thinking_level;
                agent.mcp_config = mcp_config;
                if let Some(prompt) = system_prompt {
                    agent.system_prompt = prompt;
                }
                if let Some(n) = max_concurrency {
                    agent.max_concurrency = n.max(1);
                }
                agent.runtime_id = runtime_id;
                Ok(t.create_agent(agent)?)
            }
            Self::Remote(r) => r.create_agent(
                name,
                provider,
                model,
                thinking_level,
                mcp_config,
                system_prompt,
                max_concurrency,
                runtime_id,
            ),
        }
    }

    pub fn delete_agent(&self, id: teamai_core::ids::AgentId) -> CliResult<()> {
        match self {
            Self::Local(t) => {
                t.delete_agent(id)?;
                Ok(())
            }
            Self::Remote(r) => r.delete_agent(id),
        }
    }

    pub fn update_agent(&self, agent: Agent) -> CliResult<Agent> {
        match self {
            Self::Local(t) => {
                let status = agent.status;
                let saved = t.update_agent(agent)?;
                if saved.status != status {
                    Ok(t.set_agent_status(saved.id, status)?)
                } else {
                    Ok(saved)
                }
            }
            Self::Remote(r) => r.update_agent(agent),
        }
    }

    pub fn delete_issue(&self, id: IssueId) -> CliResult<()> {
        match self {
            Self::Local(t) => {
                t.delete_issue(id)?;
                Ok(())
            }
            Self::Remote(r) => r.delete_issue(id),
        }
    }

    pub fn clone_issue(&self, id: IssueId, title: Option<&str>) -> CliResult<Issue> {
        match self {
            Self::Local(t) => Ok(t.clone_issue(id, title)?),
            Self::Remote(r) => r.clone_issue(id, title),
        }
    }

    pub fn delete_comment(&self, issue_id: IssueId, comment_id: CommentId) -> CliResult<()> {
        match self {
            Self::Local(t) => {
                t.delete_comment(issue_id, comment_id)?;
                Ok(())
            }
            Self::Remote(r) => r.delete_comment(issue_id, comment_id),
        }
    }

    pub fn update_comment(
        &self,
        issue_id: IssueId,
        comment_id: CommentId,
        body: &str,
    ) -> CliResult<Comment> {
        match self {
            Self::Local(t) => Ok(t.update_comment(issue_id, comment_id, body)?),
            Self::Remote(r) => r.update_comment(issue_id, comment_id, body),
        }
    }

    pub fn create_project(
        &self,
        name: &str,
        key: &str,
        repo_url: Option<String>,
        description: &str,
        default_branch: Option<String>,
    ) -> CliResult<Project> {
        match self {
            Self::Local(t) => {
                let mut project = Project::new(t.workspace().id, name, key);
                project.repo_url = repo_url;
                project.description = description.to_string();
                if let Some(branch) = default_branch {
                    project.default_branch = branch;
                }
                Ok(t.create_project(project)?)
            }
            Self::Remote(r) => r.create_project(name, key, repo_url, description, default_branch),
        }
    }

    pub fn update_project(&self, project: Project) -> CliResult<Project> {
        match self {
            Self::Local(t) => Ok(t.update_project(project)?),
            Self::Remote(r) => r.update_project(project),
        }
    }

    // ------------------------------------------------------------ 项目文档

    pub fn project_docs(
        &self,
        project_id: ProjectId,
        source: Option<&str>,
    ) -> CliResult<Vec<ProjectDoc>> {
        match self {
            Self::Local(t) => Ok(t.project_docs_filtered(project_id, source)?),
            Self::Remote(r) => r.project_docs(project_id, source),
        }
    }

    pub fn sync_project_docs(
        &self,
        project_id: ProjectId,
    ) -> CliResult<teamai_service::ProjectDocSyncReport> {
        match self {
            Self::Local(t) => Ok(t.sync_repo_project_docs(project_id)?),
            Self::Remote(r) => r.sync_project_docs(project_id),
        }
    }

    pub fn search(
        &self,
        query: &str,
        limit: usize,
        kind: Option<&str>,
    ) -> CliResult<teamai_service::SearchResults> {
        match self {
            Self::Local(t) => Ok(t.search_filtered(query, limit, kind)?),
            Self::Remote(r) => r.search(query, limit, kind),
        }
    }

    /// 按文档编号在所有项目里找一个文档，方便 CLI 直接按 id 操作。
    pub fn find_project_doc(
        &self,
        doc_id: teamai_core::ids::DocId,
    ) -> CliResult<ProjectDoc> {
        for project in self.projects()? {
            if let Some(doc) = self
                .project_docs(project.id, None)?
                .into_iter()
                .find(|d| d.id == doc_id)
            {
                return Ok(doc);
            }
        }
        Err(format!("找不到文档 {doc_id}").into())
    }

    pub fn create_project_doc(
        &self,
        project_id: ProjectId,
        title: &str,
        body: &str,
    ) -> CliResult<ProjectDoc> {
        match self {
            Self::Local(t) => Ok(t.create_project_doc(ProjectDoc::new(
                project_id, title, body,
            ))?),
            Self::Remote(r) => r.create_project_doc(project_id, title, body),
        }
    }

    pub fn update_project_doc(
        &self,
        doc: ProjectDoc,
        base_revision: Option<i64>,
        message: Option<&str>,
    ) -> CliResult<ProjectDoc> {
        match self {
            Self::Local(t) => Ok(t.update_project_doc_checked(doc, base_revision, message)?),
            Self::Remote(r) => r.update_project_doc(doc, base_revision, message),
        }
    }

    pub fn project_doc_revisions(&self, doc: &ProjectDoc) -> CliResult<Vec<DocRevision>> {
        match self {
            Self::Local(t) => Ok(t.doc_revisions(doc.project_id, doc.id)?),
            Self::Remote(r) => r.project_doc_revisions(doc),
        }
    }

    pub fn restore_project_doc(
        &self,
        doc: &ProjectDoc,
        revision: i64,
    ) -> CliResult<ProjectDoc> {
        match self {
            Self::Local(t) => {
                Ok(t.restore_project_doc_revision(doc.project_id, doc.id, revision)?)
            }
            Self::Remote(r) => r.restore_project_doc(doc, revision),
        }
    }

    pub fn doc_comments(&self, doc: &ProjectDoc) -> CliResult<Vec<DocComment>> {
        match self {
            Self::Local(t) => Ok(t.doc_comments(doc.project_id, doc.id)?),
            Self::Remote(r) => r.doc_comments(doc),
        }
    }

    pub fn add_doc_comment(
        &self,
        doc: &ProjectDoc,
        body: &str,
        quote: Option<&str>,
        parent: Option<DocCommentId>,
    ) -> CliResult<DocComment> {
        match self {
            Self::Local(t) => {
                Ok(t.add_doc_comment(doc.project_id, doc.id, body, quote, parent)?)
            }
            Self::Remote(r) => r.add_doc_comment(doc, body, quote, parent),
        }
    }

    pub fn update_doc_comment(
        &self,
        doc: &ProjectDoc,
        id: DocCommentId,
        body: &str,
    ) -> CliResult<DocComment> {
        match self {
            Self::Local(t) => Ok(t.update_doc_comment(doc.project_id, doc.id, id, body)?),
            Self::Remote(r) => r.update_doc_comment(doc, id, body),
        }
    }

    pub fn delete_doc_comment(&self, doc: &ProjectDoc, id: DocCommentId) -> CliResult<()> {
        match self {
            Self::Local(t) => Ok(t.delete_doc_comment(doc.project_id, doc.id, id)?),
            Self::Remote(r) => r.delete_doc_comment(doc, id),
        }
    }

    pub fn set_doc_comment_resolved(
        &self,
        doc: &ProjectDoc,
        id: DocCommentId,
        resolved: bool,
    ) -> CliResult<DocComment> {
        match self {
            Self::Local(t) => {
                Ok(t.set_doc_comment_resolved(doc.project_id, doc.id, id, resolved)?)
            }
            Self::Remote(r) => r.set_doc_comment_resolved(doc, id, resolved),
        }
    }

    pub fn delete_project_doc(
        &self,
        project_id: ProjectId,
        doc_id: teamai_core::ids::DocId,
    ) -> CliResult<()> {
        match self {
            Self::Local(t) => Ok(t.delete_project_doc(project_id, doc_id)?),
            Self::Remote(r) => r.delete_project_doc(project_id, doc_id),
        }
    }

    pub fn delete_project(&self, id: ProjectId) -> CliResult<()> {
        match self {
            Self::Local(t) => {
                t.delete_project(id)?;
                Ok(())
            }
            Self::Remote(r) => r.delete_project(id),
        }
    }

    pub fn project_access(&self, project_id: ProjectId) -> CliResult<Vec<ProjectAccess>> {
        match self {
            Self::Local(t) => Ok(t.project_access(project_id)?),
            Self::Remote(r) => r.project_access(project_id),
        }
    }

    pub fn set_project_access(
        &self,
        project_id: ProjectId,
        member_id: MemberId,
        level: AccessLevel,
    ) -> CliResult<ProjectAccess> {
        match self {
            Self::Local(t) => Ok(t.set_project_access(project_id, member_id, level)?),
            Self::Remote(r) => r.set_project_access(project_id, member_id, level),
        }
    }

    pub fn remove_project_access(
        &self,
        project_id: ProjectId,
        member_id: MemberId,
    ) -> CliResult<()> {
        match self {
            Self::Local(t) => Ok(t.remove_project_access(project_id, member_id)?),
            Self::Remote(r) => r.remove_project_access(project_id, member_id),
        }
    }

    pub fn create_label(
        &self,
        name: &str,
        color: &str,
    ) -> CliResult<teamai_core::issue::Label> {
        match self {
            Self::Local(t) => Ok(t.create_label(name, color)?),
            Self::Remote(r) => r.create_label(name, color),
        }
    }

    pub fn delete_label(&self, id: teamai_core::ids::LabelId) -> CliResult<()> {
        match self {
            Self::Local(t) => {
                t.delete_label(id)?;
                Ok(())
            }
            Self::Remote(r) => r.delete_label(id),
        }
    }

    pub fn update_label(&self, label: teamai_core::issue::Label) -> CliResult<teamai_core::issue::Label> {
        match self {
            Self::Local(t) => Ok(t.update_label(label)?),
            Self::Remote(r) => r.update_label(label),
        }
    }

    pub fn create_skill(&self, name: &str, body: &str) -> CliResult<teamai_core::org::Skill> {
        match self {
            Self::Local(t) => {
                Ok(t.create_skill(teamai_core::org::Skill::new(
                    t.workspace().id,
                    name,
                    body,
                ))?)
            }
            Self::Remote(r) => r.create_skill(name, body),
        }
    }

    pub fn update_skill(&self, skill: teamai_core::org::Skill) -> CliResult<teamai_core::org::Skill> {
        match self {
            Self::Local(t) => Ok(t.update_skill(skill)?),
            Self::Remote(r) => r.update_skill(skill),
        }
    }

    pub fn delete_skill(&self, id: teamai_core::ids::SkillId) -> CliResult<()> {
        match self {
            Self::Local(t) => {
                t.delete_skill(id)?;
                Ok(())
            }
            Self::Remote(r) => r.delete_skill(id),
        }
    }

    pub fn set_skill_enabled(
        &self,
        id: teamai_core::ids::SkillId,
        enabled: bool,
    ) -> CliResult<teamai_core::org::Skill> {
        match self {
            Self::Local(t) => Ok(t.set_skill_enabled(id, enabled)?),
            Self::Remote(r) => r.set_skill_enabled(id, enabled),
        }
    }

    pub fn autopilots(&self) -> CliResult<Vec<teamai_core::automation::Autopilot>> {
        self.autopilots_filtered(None, None)
    }

    pub fn autopilots_filtered(
        &self,
        enabled: Option<bool>,
        trigger: Option<&str>,
    ) -> CliResult<Vec<teamai_core::automation::Autopilot>> {
        match self {
            Self::Local(t) => Ok(t.autopilots_filtered(enabled, trigger)?),
            Self::Remote(r) => r.autopilots_filtered(enabled, trigger),
        }
    }

    pub fn create_autopilot(
        &self,
        name: &str,
        prompt: &str,
        cron_expr: Option<String>,
        webhook: bool,
        project_id: Option<ProjectId>,
        agent_id: Option<teamai_core::ids::AgentId>,
        squad_id: Option<SquadId>,
    ) -> CliResult<teamai_core::automation::Autopilot> {
        match self {
            Self::Local(t) => {
                let mut auto = teamai_core::automation::Autopilot::new(
                    t.workspace().id,
                    name,
                    prompt,
                );
                if let Some(expr) = cron_expr {
                    auto.trigger = teamai_core::automation::TriggerKind::Cron;
                    auto.cron_expr = Some(expr);
                } else if webhook {
                    auto.trigger = teamai_core::automation::TriggerKind::Webhook;
                }
                auto.project_id = project_id;
                auto.agent_id = agent_id;
                auto.squad_id = squad_id;
                Ok(t.create_autopilot(auto)?)
            }
            Self::Remote(r) => r.create_autopilot(
                name, prompt, cron_expr, webhook, project_id, agent_id, squad_id,
            ),
        }
    }

    pub fn update_autopilot(
        &self,
        auto: teamai_core::automation::Autopilot,
    ) -> CliResult<teamai_core::automation::Autopilot> {
        match self {
            Self::Local(t) => Ok(t.update_autopilot(auto)?),
            Self::Remote(r) => r.update_autopilot(auto),
        }
    }

    pub fn delete_autopilot(&self, id: teamai_core::ids::AutopilotId) -> CliResult<()> {
        match self {
            Self::Local(t) => {
                t.delete_autopilot(id)?;
                Ok(())
            }
            Self::Remote(r) => r.delete_autopilot(id),
        }
    }

    /// 立刻触发一次 Autopilot。返回新建的任务编号（没有就 `None`）。
    ///
    /// 触发可能派活，本机模式要 runtime 上下文；远程模式由服务端自己派。
    pub fn fire_autopilot(
        &self,
        id: teamai_core::ids::AutopilotId,
        rt: &tokio::runtime::Runtime,
    ) -> CliResult<Option<IssueId>> {
        match self {
            Self::Local(t) => {
                let team = Arc::clone(t);
                Ok(rt.block_on(async move { team.fire_autopilot(id) })?)
            }
            Self::Remote(r) => r.fire_autopilot(id),
        }
    }

    pub fn autopilot_fires(
        &self,
        id: teamai_core::ids::AutopilotId,
        limit: usize,
    ) -> CliResult<Vec<teamai_core::automation::AutopilotFire>> {
        match self {
            Self::Local(t) => Ok(t.autopilot_fires(id, limit)?),
            Self::Remote(r) => r.autopilot_fires(id, limit),
        }
    }

    pub fn rotate_autopilot_secret(
        &self,
        id: teamai_core::ids::AutopilotId,
    ) -> CliResult<teamai_core::automation::Autopilot> {
        match self {
            Self::Local(t) => Ok(t.rotate_autopilot_secret(id)?),
            Self::Remote(r) => r.rotate_autopilot_secret(id),
        }
    }

    pub fn add_squad_member(&self, id: SquadId, member: MemberId) -> CliResult<()> {
        match self {
            Self::Local(t) => Ok(t.add_squad_member(id, member)?),
            Self::Remote(r) => r.add_squad_member(id, member),
        }
    }

    pub fn remove_squad_member(&self, id: SquadId, member: MemberId) -> CliResult<()> {
        match self {
            Self::Local(t) => Ok(t.remove_squad_member(id, member)?),
            Self::Remote(r) => r.remove_squad_member(id, member),
        }
    }

    // ------------------------------------------------------------ 集成 / 渠道 / PR

    pub fn integrations(&self) -> CliResult<Vec<Integration>> {
        self.integrations_filtered(None, None)
    }

    pub fn integrations_filtered(
        &self,
        enabled: Option<bool>,
        kind: Option<&str>,
    ) -> CliResult<Vec<Integration>> {
        match self {
            Self::Local(t) => Ok(t.integrations_filtered(enabled, kind)?),
            Self::Remote(r) => r.integrations_filtered(enabled, kind),
        }
    }

    pub fn create_integration(
        &self,
        name: &str,
        kind: IntegrationKind,
        base_url: Option<String>,
    ) -> CliResult<Integration> {
        match self {
            Self::Local(t) => {
                let mut i = Integration::new(t.workspace().id, kind, name);
                i.base_url = base_url;
                Ok(t.create_integration(i)?)
            }
            Self::Remote(r) => r.create_integration(name, kind, base_url),
        }
    }

    pub fn update_integration(&self, integration: Integration) -> CliResult<Integration> {
        match self {
            Self::Local(t) => Ok(t.update_integration(integration)?),
            Self::Remote(r) => r.update_integration(integration),
        }
    }

    pub fn delete_integration(&self, id: IntegrationId) -> CliResult<()> {
        match self {
            Self::Local(t) => Ok(t.delete_integration(id)?),
            Self::Remote(r) => r.delete_integration(id),
        }
    }

    pub fn channels(&self) -> CliResult<Vec<Channel>> {
        self.channels_filtered(None, None)
    }

    pub fn channels_filtered(
        &self,
        enabled: Option<bool>,
        kind: Option<&str>,
    ) -> CliResult<Vec<Channel>> {
        match self {
            Self::Local(t) => Ok(t.channels_filtered(enabled, kind)?),
            Self::Remote(r) => r.channels_filtered(enabled, kind),
        }
    }

    pub fn create_channel(
        &self,
        name: &str,
        kind: ChannelKind,
        room: Option<String>,
        enabled: bool,
    ) -> CliResult<Channel> {
        match self {
            Self::Local(t) => {
                let mut c = Channel::new(t.workspace().id, kind, name);
                c.room = room;
                c.enabled = enabled;
                Ok(t.create_channel(c)?)
            }
            Self::Remote(r) => r.create_channel(name, kind, room, enabled),
        }
    }

    pub fn update_channel(&self, channel: Channel) -> CliResult<Channel> {
        match self {
            Self::Local(t) => Ok(t.update_channel(channel)?),
            Self::Remote(r) => r.update_channel(channel),
        }
    }

    pub fn delete_channel(&self, id: ChannelId) -> CliResult<()> {
        match self {
            Self::Local(t) => Ok(t.delete_channel(id)?),
            Self::Remote(r) => r.delete_channel(id),
        }
    }

    pub fn notify_channel(
        &self,
        id: ChannelId,
        text: &str,
        rt: &tokio::runtime::Runtime,
    ) -> CliResult<()> {
        match self {
            Self::Local(t) => {
                let team = Arc::clone(t);
                let text = text.to_string();
                rt.block_on(async move { team.notify_channel(id, text).await })?;
                Ok(())
            }
            Self::Remote(r) => r.notify_channel(id, text),
        }
    }

    pub fn pull_requests(&self, issue_id: IssueId) -> CliResult<Vec<PullRequest>> {
        match self {
            Self::Local(t) => Ok(t.pull_requests(issue_id)?),
            Self::Remote(r) => r.pull_requests(issue_id),
        }
    }

    pub fn link_pull_request(
        &self,
        issue_id: IssueId,
        provider: &str,
        number: i64,
        url: &str,
        integration_id: Option<IntegrationId>,
        head: Option<String>,
        base: Option<String>,
    ) -> CliResult<PullRequest> {
        match self {
            Self::Local(t) => {
                let mut pr = PullRequest::new(issue_id, provider, number, url);
                pr.integration_id = integration_id;
                pr.head = head;
                pr.base = base;
                Ok(t.link_pull_request(pr)?)
            }
            Self::Remote(r) => r.link_pull_request(
                issue_id,
                provider,
                number,
                url,
                integration_id,
                head,
                base,
            ),
        }
    }

    pub fn update_pull_request_status(
        &self,
        issue_id: IssueId,
        pr_id: PullRequestId,
        status: PullRequestStatus,
    ) -> CliResult<PullRequest> {
        match self {
            Self::Local(t) => Ok(t.update_pull_request_status(issue_id, pr_id, status)?),
            Self::Remote(r) => r.update_pull_request_status(issue_id, pr_id, status),
        }
    }

    pub fn unlink_pull_request(&self, issue_id: IssueId, pr_id: PullRequestId) -> CliResult<()> {
        match self {
            Self::Local(t) => Ok(t.unlink_pull_request(issue_id, pr_id)?),
            Self::Remote(r) => r.unlink_pull_request(issue_id, pr_id),
        }
    }

    pub fn issue_relations(&self, issue_id: IssueId) -> CliResult<Vec<IssueRelation>> {
        match self {
            Self::Local(t) => Ok(t.issue_relations(issue_id)?),
            Self::Remote(r) => r.issue_relations(issue_id),
        }
    }

    pub fn add_issue_relation(
        &self,
        from: IssueId,
        to: IssueId,
        kind: RelationKind,
    ) -> CliResult<IssueRelation> {
        match self {
            Self::Local(t) => Ok(t.add_issue_relation(from, to, kind)?),
            Self::Remote(r) => r.add_issue_relation(from, to, kind),
        }
    }

    pub fn remove_issue_relation(
        &self,
        from: IssueId,
        to: IssueId,
        kind: RelationKind,
    ) -> CliResult<()> {
        match self {
            Self::Local(t) => Ok(t.remove_issue_relation(from, to, kind)?),
            Self::Remote(r) => r.remove_issue_relation(from, to, kind),
        }
    }

    pub fn open_blockers(&self, issue_id: IssueId) -> CliResult<Vec<IssueId>> {
        match self {
            Self::Local(t) => Ok(t.open_blockers(issue_id)?),
            Self::Remote(r) => r.open_blockers(issue_id),
        }
    }

    /// 一次性取齐渲染要用的查找表。
    pub fn lookup(&self) -> CliResult<Lookup> {
        Ok(Lookup {
            states: self.states()?.into_iter().map(|s| (s.id, s.name)).collect(),
            members: self
                .members()?
                .into_iter()
                .map(|m| (m.id, m.name))
                .collect(),
            projects: self
                .projects()?
                .into_iter()
                .map(|p| (p.id, p.key))
                .collect(),
        })
    }

    // ------------------------------------------------------------ 任务

    pub fn issues(&self, filter: &IssueFilter) -> CliResult<Vec<Issue>> {
        match self {
            Self::Local(t) => Ok(t.issues(filter)?),
            Self::Remote(r) => r.issues(filter),
        }
    }

    pub fn issue(&self, id: IssueId) -> CliResult<Issue> {
        match self {
            Self::Local(t) => Ok(t.issue(id)?),
            Self::Remote(r) => r.issue(id),
        }
    }

    pub fn me_id(&self) -> CliResult<MemberId> {
        match self {
            Self::Local(t) => Ok(t.me().id),
            Self::Remote(r) => r.me_id(),
        }
    }

    pub fn batch_update_issues(
        &self,
        ids: &[IssueId],
        patch: &BatchIssuePatch,
    ) -> CliResult<IssueBatch> {
        match self {
            Self::Local(t) => Ok(t.batch_update_issues(&t.me(), ids, patch)?),
            Self::Remote(r) => r.batch_update_issues(ids, patch),
        }
    }

    pub fn undo_issue_batch(&self, id: BatchId) -> CliResult<IssueBatch> {
        match self {
            Self::Local(t) => Ok(t.undo_issue_batch(&t.me(), id)?),
            Self::Remote(r) => r.undo_issue_batch(id),
        }
    }

    pub fn latest_issue_batch(&self) -> CliResult<Option<IssueBatch>> {
        match self {
            Self::Local(t) => Ok(t.latest_issue_batch(&t.me())?),
            Self::Remote(r) => r.latest_issue_batch(),
        }
    }

    pub fn issue_batches(&self, limit: usize) -> CliResult<Vec<IssueBatch>> {
        match self {
            Self::Local(t) => Ok(t.issue_batches(&t.me(), limit)?),
            Self::Remote(r) => r.issue_batches(limit),
        }
    }

    pub fn subscribe_issue(&self, id: IssueId) -> CliResult<bool> {
        match self {
            Self::Local(t) => Ok(t.subscribe_issue(&t.me(), id)?),
            Self::Remote(r) => r.subscribe_issue(id),
        }
    }

    pub fn unsubscribe_issue(&self, id: IssueId) -> CliResult<bool> {
        match self {
            Self::Local(t) => Ok(t.unsubscribe_issue(&t.me(), id)?),
            Self::Remote(r) => r.unsubscribe_issue(id),
        }
    }

    pub fn issue_subscribers(&self, id: IssueId) -> CliResult<Vec<Member>> {
        match self {
            Self::Local(t) => Ok(t.issue_subscribers(id)?),
            Self::Remote(r) => r.issue_subscribers(id),
        }
    }

    pub fn issue_by_key(&self, key: &str) -> CliResult<Option<Issue>> {
        match self {
            Self::Local(t) => Ok(t.issue_by_key(key)?),
            Self::Remote(r) => r.issue_by_key(key),
        }
    }

    pub fn create_issue(&self, new: NewIssue) -> CliResult<Issue> {
        match self {
            Self::Local(t) => Ok(t.create_issue(new)?),
            Self::Remote(r) => r.create_issue(&new),
        }
    }

    pub fn move_issue_to(&self, id: IssueId, category: StateCategory) -> CliResult<Issue> {
        match self {
            Self::Local(t) => Ok(t.move_issue_to(id, category)?),
            Self::Remote(r) => r.move_issue_to(id, category),
        }
    }

    pub fn assign(&self, id: IssueId, assignee: Option<MemberId>) -> CliResult<()> {
        match self {
            Self::Local(t) => {
                t.assign(id, assignee)?;
                Ok(())
            }
            Self::Remote(r) => r.assign(id, assignee),
        }
    }

    pub fn set_issue_title(&self, id: IssueId, title: &str) -> CliResult<Issue> {
        match self {
            Self::Local(t) => Ok(t.set_title(id, title)?),
            Self::Remote(r) => r.set_issue_title(id, title),
        }
    }

    pub fn set_issue_body(&self, id: IssueId, body: &str) -> CliResult<Issue> {
        match self {
            Self::Local(t) => Ok(t.set_body(id, body)?),
            Self::Remote(r) => r.set_issue_body(id, body),
        }
    }

    pub fn set_issue_priority(&self, id: IssueId, priority: IssuePriority) -> CliResult<Issue> {
        match self {
            Self::Local(t) => Ok(t.set_priority(id, priority)?),
            Self::Remote(r) => r.set_issue_priority(id, priority),
        }
    }

    pub fn set_issue_due(&self, id: IssueId, due_at: Option<i64>) -> CliResult<Issue> {
        match self {
            Self::Local(t) => Ok(t.set_due(id, due_at)?),
            Self::Remote(r) => r.set_issue_due(id, due_at),
        }
    }

    pub fn set_issue_estimate(&self, id: IssueId, estimate: Option<i32>) -> CliResult<Issue> {
        match self {
            Self::Local(t) => Ok(t.set_estimate(id, estimate)?),
            Self::Remote(r) => r.set_issue_estimate(id, estimate),
        }
    }

    pub fn assign_squad(&self, id: IssueId, squad: Option<SquadId>) -> CliResult<Issue> {
        match self {
            Self::Local(t) => Ok(t.assign_squad(id, squad)?),
            Self::Remote(r) => r.assign_squad(id, squad),
        }
    }

    pub fn set_parent(&self, id: IssueId, parent: Option<IssueId>) -> CliResult<Issue> {
        match self {
            Self::Local(t) => Ok(t.set_parent(id, parent)?),
            Self::Remote(r) => r.set_parent(id, parent),
        }
    }

    pub fn set_stage(&self, id: IssueId, stage: Option<i32>) -> CliResult<Issue> {
        match self {
            Self::Local(t) => Ok(t.set_stage(id, stage)?),
            Self::Remote(r) => r.set_stage(id, stage),
        }
    }

    pub fn set_issue_project(
        &self,
        id: IssueId,
        project: Option<ProjectId>,
    ) -> CliResult<Issue> {
        match self {
            Self::Local(t) => Ok(t.set_project(id, project)?),
            Self::Remote(r) => r.set_issue_project(id, project),
        }
    }

    pub fn issue_children(&self, parent: IssueId) -> CliResult<Vec<Issue>> {
        match self {
            Self::Local(t) => Ok(t.issue_children(parent)?),
            Self::Remote(r) => r.issue_children(parent),
        }
    }

    /// 评论：本机模式下 `@` 到智能体会立刻派活，
    /// 那条路要 runtime 上下文，所以这里显式收一个运行时进来。
    pub fn comment(
        &self,
        id: IssueId,
        body: &str,
        rt: &tokio::runtime::Runtime,
    ) -> CliResult<(Comment, Vec<String>, Vec<String>)> {
        match self {
            Self::Local(t) => {
                let comment = t.comment(id, body)?;
                let report = rt.block_on(async { t.relay_mentions_report(id, &comment) })?;
                Ok((comment, report.dispatched, report.queued))
            }
            Self::Remote(r) => r.comment(id, body),
        }
    }

    pub fn comments(&self, id: IssueId, limit: usize) -> CliResult<Vec<Comment>> {
        match self {
            Self::Local(t) => Ok(t.comments(id, limit)?),
            Self::Remote(r) => r.comments(id, limit),
        }
    }

    pub fn attachments(&self, issue_id: IssueId) -> CliResult<Vec<Attachment>> {
        match self {
            Self::Local(t) => Ok(t.attachments(issue_id)?),
            Self::Remote(r) => r.attachments(issue_id),
        }
    }

    pub fn deliverables(&self, issue_id: IssueId) -> CliResult<Vec<Deliverable>> {
        match self {
            Self::Local(t) => Ok(t.deliverables(issue_id)?),
            Self::Remote(r) => r.deliverables(issue_id),
        }
    }

    pub fn attachment(&self, id: AttachmentId) -> CliResult<Attachment> {
        match self {
            Self::Local(t) => Ok(t.attachment(id)?),
            Self::Remote(r) => r.attachment(id),
        }
    }

    pub fn attachment_data(&self, id: AttachmentId) -> CliResult<Vec<u8>> {
        match self {
            Self::Local(t) => Ok(t.attachment_data(id)?),
            Self::Remote(r) => r.attachment_data(id),
        }
    }

    pub fn upload_attachment(
        &self,
        issue_id: IssueId,
        comment_id: Option<CommentId>,
        file: NewAttachment,
    ) -> CliResult<Attachment> {
        match self {
            Self::Local(t) => Ok(t.upload_attachment(issue_id, comment_id, file)?),
            Self::Remote(r) => r.upload_attachment(issue_id, comment_id, file),
        }
    }

    pub fn delete_attachment(&self, id: AttachmentId) -> CliResult<Attachment> {
        match self {
            Self::Local(t) => Ok(t.delete_attachment(id)?),
            Self::Remote(r) => r.delete_attachment(id),
        }
    }

    pub fn runs(&self, id: IssueId, limit: usize) -> CliResult<Vec<Run>> {
        match self {
            Self::Local(t) => Ok(t.runs(id, limit)?),
            Self::Remote(r) => r.runs(id, limit),
        }
    }

    pub fn run_logs_filtered(
        &self,
        run: RunId,
        after_seq: i64,
        limit: usize,
        kind: Option<&str>,
    ) -> CliResult<Vec<RunLogEntry>> {
        match self {
            Self::Local(t) => Ok(t.run_logs_filtered(run, after_seq, limit, kind)?),
            Self::Remote(r) => r.run_logs_filtered(run, after_seq, limit, kind),
        }
    }

    /// 在跑（或没收尾）的运行：两种后端都拿得到。
    pub fn active_runs(&self) -> CliResult<Vec<Run>> {
        match self {
            Self::Local(t) => Ok(t.active_runs()?),
            Self::Remote(r) => r.active_runs(),
        }
    }

    /// 用量汇总：累计 token 与成本，两种后端都拿得到。
    pub fn usage(&self) -> CliResult<Usage> {
        match self {
            Self::Local(t) => Ok(t.usage_total()?),
            Self::Remote(r) => r.usage(),
        }
    }

    pub fn usage_by_agent(&self) -> CliResult<Vec<AgentUsage>> {
        match self {
            Self::Local(t) => Ok(t.usage_by_agent()?),
            Self::Remote(r) => r.usage_by_agent(),
        }
    }

    pub fn usage_by_issue(&self, limit: usize) -> CliResult<Vec<IssueUsage>> {
        match self {
            Self::Local(t) => Ok(t.usage_by_issue(limit)?),
            Self::Remote(r) => r.usage_by_issue(limit),
        }
    }

    pub fn recent_events_kind(
        &self,
        limit: usize,
        kind: Option<&str>,
    ) -> CliResult<Vec<DomainEvent>> {
        match self {
            Self::Local(t) => Ok(t.recent_events_kind(limit, kind)?),
            Self::Remote(r) => r.recent_events_kind(limit, kind),
        }
    }

    pub fn issue_events_kind(
        &self,
        issue_id: IssueId,
        limit: usize,
        kind: Option<&str>,
    ) -> CliResult<Vec<DomainEvent>> {
        match self {
            Self::Local(t) => Ok(t.issue_events_kind(issue_id, limit, kind)?),
            Self::Remote(r) => r.issue_events_kind(issue_id, limit, kind),
        }
    }

    pub fn activities(&self, id: IssueId, limit: usize) -> CliResult<Vec<Activity>> {
        match self {
            Self::Local(t) => Ok(t.store().list_activities(id, limit)?),
            Self::Remote(r) => r.activities(id, limit),
        }
    }

    pub fn submit_review(&self, id: IssueId, verdict: ReviewVerdict, body: &str) -> CliResult<()> {
        match self {
            Self::Local(t) => {
                t.submit_review(id, verdict, body)?;
                Ok(())
            }
            Self::Remote(r) => r.submit_review(id, verdict, body),
        }
    }

    pub fn reviews(&self, id: IssueId) -> CliResult<Vec<Review>> {
        match self {
            Self::Local(t) => Ok(t.reviews(id)?),
            Self::Remote(r) => r.reviews(id),
        }
    }

    /// 派活：本机模式要 runtime 上下文（执行体是 spawn 出去的），
    /// 远程模式由服务端自己派，这里只是发请求。
    pub fn dispatch(
        &self,
        id: IssueId,
        agent: teamai_core::ids::AgentId,
        rt: &tokio::runtime::Runtime,
    ) -> CliResult<RunId> {
        match self {
            Self::Local(t) => {
                let team = Arc::clone(t);
                Ok(rt.block_on(async move { team.dispatch(id, agent) })?)
            }
            Self::Remote(r) => r.dispatch(id, agent),
        }
    }

    pub fn cancel_run(&self, run: RunId) -> CliResult<bool> {
        match self {
            Self::Local(t) => Ok(t.cancel_run(run)),
            Self::Remote(r) => r.cancel_run(run),
        }
    }

    pub fn retry_run(&self, run: RunId, rt: &tokio::runtime::Runtime) -> CliResult<RunId> {
        match self {
            Self::Local(t) => {
                let team = Arc::clone(t);
                Ok(rt.block_on(async move { team.retry_run(run) })?)
            }
            Self::Remote(r) => r.retry_run(run),
        }
    }

    // ------------------------------------------------------------ 收件箱

    pub fn inbox_filtered(
        &self,
        unread_only: bool,
        kind: Option<&str>,
        limit: usize,
    ) -> CliResult<Vec<InboxItem>> {
        match self {
            Self::Local(t) => Ok(t.inbox_filtered_kinds(unread_only, kind, limit)?),
            Self::Remote(r) => r.inbox_filtered(unread_only, kind, limit),
        }
    }

    pub fn mark_all_inbox_read(&self) -> CliResult<usize> {
        match self {
            Self::Local(t) => Ok(t.mark_all_inbox_read()?),
            Self::Remote(r) => r.mark_all_inbox_read(),
        }
    }

    pub fn unread_count_filtered(&self, kind: Option<&str>) -> CliResult<i64> {
        match self {
            Self::Local(t) => Ok(t.unread_count_filtered(kind)?),
            Self::Remote(r) => r.unread_count_filtered(kind),
        }
    }

    pub fn mark_inbox_kinds_read(
        &self,
        kinds: &[teamai_core::collab::InboxKind],
    ) -> CliResult<usize> {
        match self {
            Self::Local(t) => Ok(t.mark_inbox_kinds_read(kinds)?),
            Self::Remote(r) => r.mark_inbox_kinds_read(kinds),
        }
    }

    pub fn mark_inbox_read(&self, id: InboxItemId) -> CliResult<()> {
        match self {
            Self::Local(t) => Ok(t.mark_inbox_read(id)?),
            Self::Remote(r) => r.mark_inbox_read(id),
        }
    }

    pub fn mark_inbox_unread(&self, id: InboxItemId) -> CliResult<()> {
        match self {
            Self::Local(t) => Ok(t.mark_inbox_unread(id)?),
            Self::Remote(r) => r.mark_inbox_unread(id),
        }
    }

    pub fn delete_inbox(&self, id: InboxItemId) -> CliResult<()> {
        match self {
            Self::Local(t) => Ok(t.delete_inbox(id)?),
            Self::Remote(r) => r.delete_inbox(id),
        }
    }

    pub fn clear_read_inbox(&self) -> CliResult<usize> {
        match self {
            Self::Local(t) => Ok(t.clear_read_inbox()?),
            Self::Remote(r) => r.clear_read_inbox(),
        }
    }

    // ------------------------------------------------------------ 聊天

    pub fn threads(&self) -> CliResult<Vec<ChatThread>> {
        match self {
            Self::Local(t) => Ok(t.threads()?),
            Self::Remote(r) => r.threads(),
        }
    }

    pub fn messages(&self, thread: ChatThreadId, limit: usize) -> CliResult<Vec<ChatMessage>> {
        match self {
            Self::Local(t) => Ok(t.messages(thread, limit)?),
            Self::Remote(r) => r.messages(thread, limit),
        }
    }

    pub fn create_thread(&self, title: &str) -> CliResult<ChatThread> {
        match self {
            Self::Local(t) => Ok(t.create_thread(title)?),
            Self::Remote(r) => r.create_thread(title),
        }
    }

    pub fn create_direct_thread(
        &self,
        agent_id: AgentId,
        title: Option<&str>,
    ) -> CliResult<ChatThread> {
        match self {
            Self::Local(t) => Ok(t.create_direct_thread(agent_id, title, None)?),
            Self::Remote(r) => r.create_direct_thread(agent_id, title),
        }
    }

    pub fn rename_thread(&self, id: ChatThreadId, title: &str) -> CliResult<ChatThread> {
        match self {
            Self::Local(t) => Ok(t.rename_thread(id, title)?),
            Self::Remote(r) => r.rename_thread(id, title),
        }
    }

    pub fn delete_thread(&self, id: ChatThreadId) -> CliResult<()> {
        match self {
            Self::Local(t) => Ok(t.delete_thread(id)?),
            Self::Remote(r) => r.delete_thread(id),
        }
    }

    pub fn send_message(
        &self,
        thread: ChatThreadId,
        body: &str,
        rt: &tokio::runtime::Runtime,
    ) -> CliResult<ChatMessage> {
        match self {
            Self::Local(t) => {
                let team = Arc::clone(t);
                let body = body.to_string();
                rt.block_on(async move { Ok(team.send_message(thread, body)?) })
            }
            Self::Remote(r) => r.send_message(thread, body),
        }
    }

    pub fn stop_thread(&self, thread: ChatThreadId) -> CliResult<bool> {
        match self {
            Self::Local(t) => Ok(t.stop_thread(thread)?),
            Self::Remote(r) => r.stop_thread(thread),
        }
    }

    pub fn dispatch_from_chat(
        &self,
        thread: ChatThreadId,
        message: ChatMessage,
        agent: teamai_core::ids::AgentId,
        rt: &tokio::runtime::Runtime,
    ) -> CliResult<(Issue, RunId)> {
        match self {
            Self::Local(t) => {
                let team = Arc::clone(t);
                let (issue_id, run) =
                    rt.block_on(async move { team.dispatch_from_chat(thread, message.id, agent) })?;
                Ok((t.issue(issue_id)?, run))
            }
            Self::Remote(r) => r.dispatch_from_chat(thread, message, agent),
        }
    }
}

/// 渲染用的几张表：状态名、成员名、项目短码。
#[derive(Default)]
pub struct Lookup {
    pub states: HashMap<StateId, String>,
    pub members: HashMap<MemberId, String>,
    pub projects: HashMap<ProjectId, String>,
}

impl Lookup {
    pub fn state(&self, id: StateId) -> String {
        self.states.get(&id).cloned().unwrap_or_else(|| "?".into())
    }

    pub fn member(&self, id: Option<MemberId>) -> String {
        match id {
            None => "未指派".into(),
            Some(id) => self.members.get(&id).cloned().unwrap_or_else(|| "?".into()),
        }
    }

    /// `PROJ-12`；没挂项目就是 `#12`，与本地模式的 `issue_key` 完全一致。
    pub fn issue_key(&self, issue: &Issue) -> String {
        match issue.project_id.and_then(|p| self.projects.get(&p)) {
            Some(key) => format!("{key}-{}", issue.number),
            None => format!("#{}", issue.number),
        }
    }
}

// ---------------------------------------------------------------- 查找

pub fn find_issue(ctx: &Ctx, key: &str) -> CliResult<Issue> {
    if let Ok(id) = key.parse::<IssueId>()
        && let Ok(issue) = ctx.issue(id)
    {
        return Ok(issue);
    }
    ctx.issue_by_key(key)?
        .ok_or_else(|| format!("找不到任务 {key}").into())
}

pub fn find_project(ctx: &Ctx, key: &str) -> CliResult<Project> {
    let projects = ctx.projects()?;
    if let Ok(id) = key.parse::<ProjectId>()
        && let Some(project) = projects.iter().find(|p| p.id == id)
    {
        return Ok(project.clone());
    }
    projects
        .into_iter()
        .find(|p| p.key.eq_ignore_ascii_case(key) || p.name == key)
        .ok_or_else(|| format!("找不到项目 {key}").into())
}

pub fn find_squad(ctx: &Ctx, key: &str) -> CliResult<Squad> {
    let squads = ctx.squads()?;
    if let Ok(id) = key.parse::<teamai_core::ids::SquadId>()
        && let Some(s) = squads.iter().find(|s| s.id == id)
    {
        return Ok(s.clone());
    }
    squads
        .into_iter()
        .find(|s| s.name == key)
        .ok_or_else(|| format!("找不到小队 {key}").into())
}

pub fn find_member(ctx: &Ctx, name: &str) -> CliResult<Member> {
    ctx.members()?
        .into_iter()
        .find(|m| m.name == name)
        .ok_or_else(|| format!("找不到成员 {name}").into())
}

pub fn find_agent(ctx: &Ctx, key: &str) -> CliResult<Agent> {
    let agents = ctx.agents()?;
    if let Ok(id) = key.parse::<teamai_core::ids::AgentId>()
        && let Some(agent) = agents.iter().find(|a| a.id == id)
    {
        return Ok(agent.clone());
    }
    agents
        .into_iter()
        .find(|a| a.name == key)
        .ok_or_else(|| format!("找不到智能体 {key}").into())
}

pub fn find_label(ctx: &Ctx, key: &str) -> CliResult<teamai_core::issue::Label> {
    let labels = ctx.labels()?;
    if let Ok(id) = key.parse::<teamai_core::ids::LabelId>()
        && let Some(label) = labels.iter().find(|l| l.id == id)
    {
        return Ok(label.clone());
    }
    labels
        .into_iter()
        .find(|l| l.name == key)
        .ok_or_else(|| format!("找不到标签 {key}").into())
}

pub fn find_property(ctx: &Ctx, key: &str) -> CliResult<IssueProperty> {
    let props = ctx.properties(true)?;
    if let Ok(id) = key.parse::<teamai_core::ids::IssuePropertyId>()
        && let Some(prop) = props.iter().find(|p| p.id == id)
    {
        return Ok(prop.clone());
    }
    props
        .into_iter()
        .find(|p| p.name.eq_ignore_ascii_case(key))
        .ok_or_else(|| format!("找不到自定义属性 {key}").into())
}

pub fn find_skill(ctx: &Ctx, key: &str) -> CliResult<teamai_core::org::Skill> {
    let skills = ctx.skills(None, None)?;
    if let Ok(id) = key.parse::<teamai_core::ids::SkillId>()
        && let Some(skill) = skills.iter().find(|s| s.id == id)
    {
        return Ok(skill.clone());
    }
    skills
        .into_iter()
        .find(|s| s.name == key)
        .ok_or_else(|| format!("找不到技能 {key}").into())
}

pub fn find_channel(ctx: &Ctx, key: &str) -> CliResult<Channel> {
    let channels = ctx.channels()?;
    if let Ok(id) = key.parse::<ChannelId>()
        && let Some(channel) = channels.iter().find(|c| c.id == id)
    {
        return Ok(channel.clone());
    }
    channels
        .into_iter()
        .find(|c| c.name == key || c.name.eq_ignore_ascii_case(key))
        .ok_or_else(|| format!("找不到渠道 {key}").into())
}

pub fn find_autopilot(
    ctx: &Ctx,
    key: &str,
) -> CliResult<teamai_core::automation::Autopilot> {
    let autos = ctx.autopilots()?;
    if let Ok(id) = key.parse::<teamai_core::ids::AutopilotId>()
        && let Some(auto) = autos.iter().find(|a| a.id == id)
    {
        return Ok(auto.clone());
    }
    autos
        .into_iter()
        .find(|a| a.name == key)
        .ok_or_else(|| format!("找不到 Autopilot {key}").into())
}

/// 指定了名字就用它，否则挑第一个空闲的。
pub fn pick_agent(ctx: &Ctx, name: Option<String>) -> CliResult<Agent> {
    match name {
        Some(n) => find_agent(ctx, &n),
        None => ctx
            .agents()?
            .into_iter()
            .find(|a| a.status == AgentStatus::Idle)
            .ok_or_else(|| "没有空闲的智能体（用 `teamai agent new` 添加）".into()),
    }
}

pub fn find_thread(ctx: &Ctx, key: &str) -> CliResult<ChatThread> {
    ctx.threads()?
        .into_iter()
        .find(|t| t.id.to_string() == key || t.id.to_string().starts_with(key))
        .ok_or_else(|| format!("找不到会话 {key}").into())
}

pub fn find_message(ctx: &Ctx, thread: ChatThreadId, key: &str) -> CliResult<ChatMessage> {
    ctx.messages(thread, 500)?
        .into_iter()
        .find(|m| m.id.to_string() == key || m.id.to_string().starts_with(key))
        .ok_or_else(|| format!("找不到消息 {key}").into())
}
