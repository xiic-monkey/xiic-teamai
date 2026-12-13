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
use teamai_core::automation::{ChatMessage, ChatThread};
use teamai_core::collab::InboxItem;
use teamai_core::exec::{ReviewVerdict, Run, RunLogEntry};
use teamai_core::ids::{ChatThreadId, IssueId, MemberId, ProjectId, RunId, StateId};
use teamai_core::issue::{Activity, Comment, Issue};
use teamai_core::org::Member;
use teamai_core::project::Project;
use teamai_core::usage::Usage;
use teamai_core::workflow::{StateCategory, WorkflowState};
use teamai_service::{NewIssue, Team};
use teamai_store::IssueFilter;

use crate::CliResult;
use crate::remote::Remote;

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

    pub fn members(&self) -> CliResult<Vec<Member>> {
        match self {
            Self::Local(t) => Ok(t.members()?),
            Self::Remote(r) => r.members(),
        }
    }

    pub fn projects(&self) -> CliResult<Vec<Project>> {
        match self {
            Self::Local(t) => Ok(t.projects()?),
            Self::Remote(r) => r.projects(),
        }
    }

    pub fn agents(&self) -> CliResult<Vec<Agent>> {
        match self {
            Self::Local(t) => Ok(t.agents()?),
            Self::Remote(r) => r.agents(),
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

    /// 评论：本机模式下 `@` 到智能体会立刻派活，
    /// 那条路要 runtime 上下文，所以这里显式收一个运行时进来。
    pub fn comment(
        &self,
        id: IssueId,
        body: &str,
        rt: &tokio::runtime::Runtime,
    ) -> CliResult<(Comment, Vec<String>)> {
        match self {
            Self::Local(t) => {
                let comment = t.comment(id, body)?;
                let relayed = rt.block_on(async { t.relay_mentions(id, &comment) })?;
                Ok((comment, relayed))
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

    pub fn runs(&self, id: IssueId, limit: usize) -> CliResult<Vec<Run>> {
        match self {
            Self::Local(t) => Ok(t.runs(id, limit)?),
            Self::Remote(r) => r.runs(id, limit),
        }
    }

    /// 运行日志：两种后端都是同一份数据，本机直接读库、远端走接口。
    pub fn run_logs(
        &self,
        run: RunId,
        after_seq: i64,
        limit: usize,
    ) -> CliResult<Vec<RunLogEntry>> {
        match self {
            Self::Local(t) => Ok(t.run_logs(run, after_seq, limit)?),
            Self::Remote(r) => r.run_logs(run, after_seq, limit),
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

    // ------------------------------------------------------------ 收件箱

    pub fn inbox(&self, unread_only: bool, limit: usize) -> CliResult<Vec<InboxItem>> {
        match self {
            Self::Local(t) => Ok(t.inbox(unread_only, limit)?),
            Self::Remote(r) => r.inbox(unread_only, limit),
        }
    }

    pub fn mark_all_inbox_read(&self) -> CliResult<usize> {
        match self {
            Self::Local(t) => Ok(t.mark_all_inbox_read()?),
            Self::Remote(r) => r.mark_all_inbox_read(),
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

    pub fn send_message(&self, thread: ChatThreadId, body: &str) -> CliResult<ChatMessage> {
        match self {
            Self::Local(t) => Ok(t.send_message(thread, body)?),
            Self::Remote(r) => r.send_message(thread, body),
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
    ctx.projects()?
        .into_iter()
        .find(|p| p.key.eq_ignore_ascii_case(key) || p.name == key)
        .ok_or_else(|| format!("找不到项目 {key}").into())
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
