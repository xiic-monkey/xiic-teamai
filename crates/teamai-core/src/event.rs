//! 领域事件。
//!
//! 一个事件带「作用域」（工作区 + 可选任务 / 运行）和「内容」。UI 只订阅这条流，
//! 不轮询数据库；store 同时把它当审计日志落盘。
//!
//! 为什么把 Agent 输出也做成事件：输出的黏合、权限卡片的出现与消失、
//! 运行收尾，都是同一类「状态变了」的事情，统一走一条管道才不会漏。

use crate::agent::{AgentStatus, RuntimeStatus};
use crate::collab::InboxKind;
use crate::exec::{ReviewVerdict, RunStatus, RunLogKind, ToolCallStatus};
use crate::ids::{
    AgentId, AutopilotId, ChatMessageId, ChatThreadId, CommentId, InboxItemId, IssueId, MemberId,
    ReviewId, RunId, RuntimeId,
    StateId, WorkspaceId,
};
use crate::time::{now_ms, format_datetime};
use crate::usage::Usage;
use serde::{Deserialize, Serialize};

/// 权限选项。ACP 的 `PermissionOptionKind` 只保留这四类语义，
/// 具体文案由 Agent 给，客户端只按语义决定按钮位置。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionChoiceKind {
    AllowOnce,
    AllowAlways,
    RejectOnce,
    RejectAlways,
}

impl PermissionChoiceKind {
    pub fn is_allow(&self) -> bool {
        matches!(self, Self::AllowOnce | Self::AllowAlways)
    }

    pub fn remembers(&self) -> bool {
        matches!(self, Self::AllowAlways | Self::RejectAlways)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PermissionChoice {
    /// Agent 给的 optionId，原样回传。
    pub id: String,
    pub label: String,
    pub kind: PermissionChoiceKind,
}

/// 一条权限请求的完整快照，随事件下发，UI 不需要再查别的表。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PermissionPrompt {
    /// 本进程内全局递增编号，不是 ACP 的 per-session request_id。
    pub entry_id: i64,
    pub request_id: String,
    pub run_id: RunId,
    pub issue_id: IssueId,
    pub title: String,
    pub detail: Option<String>,
    pub options: Vec<PermissionChoice>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EventKind {
    // ---------------- 工作区 ----------------
    WorkspaceCreated {
        name: String,
    },
    MemberJoined {
        member: MemberId,
        name: String,
    },
    AgentStatusChanged {
        agent: AgentId,
        status: AgentStatus,
    },
    RuntimeStatusChanged {
        runtime: RuntimeId,
        status: RuntimeStatus,
    },

    // ---------------- 任务 ----------------
    IssueCreated {
        issue: IssueId,
        title: String,
    },
    IssueStateChanged {
        issue: IssueId,
        from: StateId,
        to: StateId,
    },
    IssueAssigned {
        issue: IssueId,
        to: Option<MemberId>,
    },
    IssueUpdated {
        issue: IssueId,
    },
    CommentAdded {
        issue: IssueId,
        comment: CommentId,
        author: Option<MemberId>,
        body: String,
    },

    // ---------------- 运行 ----------------
    RunQueued {
        run: RunId,
    },
    RunStatusChanged {
        run: RunId,
        from: RunStatus,
        to: RunStatus,
    },
    /// Agent 可见文本片段
    Output {
        text: String,
    },
    /// Agent 思考过程
    Thought {
        text: String,
    },
    ToolCall {
        call_id: String,
        title: String,
        tool_kind: String,
        status: ToolCallStatus,
    },
    PermissionRequested {
        prompt: PermissionPrompt,
    },
    PermissionResolved {
        entry_id: i64,
        approved: bool,
        remember: bool,
    },
    UsageUpdated {
        usage: Usage,
    },
    RunFinished {
        ok: bool,
        usage: Usage,
        error: Option<String>,
    },

    // ---------------- 评审 ----------------
    ReviewSubmitted {
        review: ReviewId,
        verdict: ReviewVerdict,
        issue: IssueId,
    },

    // ---------------- 收件箱 / 自动化 ----------------
    InboxReceived {
        item: InboxItemId,
        kind: InboxKind,
    },
    OverdueReminder {
        issue: IssueId,
        title: String,
        due_at: i64,
    },
    AutopilotFired {
        autopilot: AutopilotId,
        issue: Option<IssueId>,
    },

    // ---------------- 聊天 ----------------
    ChatThreadCreated {
        thread: ChatThreadId,
    },
    ChatMessageAdded {
        thread: ChatThreadId,
        message: ChatMessageId,
        author: Option<MemberId>,
    },

    // ---------------- 杂项 ----------------
    /// 系统提示（非 Agent 输出），例如「权限超时，已取消」
    System {
        message: String,
    },
    Error {
        message: String,
    },
}

impl EventKind {
    /// 事件类型名（序列化后的 snake_case 名称，用于过滤/展示）。
    pub fn type_name(&self) -> &'static str {
        match self {
            Self::WorkspaceCreated { .. } => "workspace_created",
            Self::MemberJoined { .. } => "member_joined",
            Self::AgentStatusChanged { .. } => "agent_status_changed",
            Self::RuntimeStatusChanged { .. } => "runtime_status_changed",
            Self::IssueCreated { .. } => "issue_created",
            Self::IssueStateChanged { .. } => "issue_state_changed",
            Self::IssueAssigned { .. } => "issue_assigned",
            Self::IssueUpdated { .. } => "issue_updated",
            Self::CommentAdded { .. } => "comment_added",
            Self::RunQueued { .. } => "run_queued",
            Self::RunStatusChanged { .. } => "run_status_changed",
            Self::Output { .. } => "output",
            Self::Thought { .. } => "thought",
            Self::ToolCall { .. } => "tool_call",
            Self::PermissionRequested { .. } => "permission_requested",
            Self::PermissionResolved { .. } => "permission_resolved",
            Self::UsageUpdated { .. } => "usage_updated",
            Self::RunFinished { .. } => "run_finished",
            Self::ReviewSubmitted { .. } => "review_submitted",
            Self::InboxReceived { .. } => "inbox_received",
            Self::OverdueReminder { .. } => "overdue_reminder",
            Self::AutopilotFired { .. } => "autopilot_fired",
            Self::ChatThreadCreated { .. } => "chat_thread_created",
            Self::ChatMessageAdded { .. } => "chat_message_added",
            Self::System { .. } => "system",
            Self::Error { .. } => "error",
        }
    }

    /// 落到运行日志时用哪种日志类型；不进日志的返回 None。
    pub fn as_log_kind(&self) -> Option<RunLogKind> {
        match self {
            Self::Output { .. } => Some(RunLogKind::Text),
            Self::Thought { .. } => Some(RunLogKind::Thought),
            Self::ToolCall { .. } => Some(RunLogKind::ToolCall),
            Self::PermissionRequested { .. } | Self::PermissionResolved { .. } => {
                Some(RunLogKind::Permission)
            }
            Self::UsageUpdated { .. } => Some(RunLogKind::Usage),
            Self::System { .. } => Some(RunLogKind::System),
            Self::Error { .. } => Some(RunLogKind::Error),
            _ => None,
        }
    }

    /// 一行摘要，CLI 与活动流复用。
    pub fn summary(&self) -> String {
        match self {
            Self::WorkspaceCreated { name } => format!("工作区已创建：{name}"),
            Self::MemberJoined { name, .. } => format!("{name} 加入了工作区"),
            Self::AgentStatusChanged { status, .. } => format!("智能体状态：{}", status.label()),
            Self::RuntimeStatusChanged { status, .. } => format!("运行时状态：{}", status.label()),
            Self::IssueCreated { title, .. } => format!("任务已创建：{title}"),
            Self::IssueStateChanged { .. } => "任务状态已变更".into(),
            Self::IssueAssigned { to, .. } => match to {
                Some(_) => "任务负责人已变更".into(),
                None => "任务已取消负责人".into(),
            },
            Self::IssueUpdated { .. } => "任务已更新".into(),
            Self::CommentAdded { body, .. } => format!("评论：{}", first_line(body)),
            Self::RunQueued { .. } => "运行已排队".into(),
            Self::RunStatusChanged { to, .. } => format!("运行状态：{}", to.label()),
            Self::Output { text } => first_line(text),
            Self::Thought { text } => format!("（思考）{}", first_line(text)),
            Self::ToolCall { title, status, .. } => {
                format!("工具 {title} · {:?}", status)
            }
            Self::PermissionRequested { prompt } => format!("⚠ 需要确认：{}", prompt.title),
            Self::PermissionResolved { approved, .. } => {
                if *approved {
                    "权限已允许".into()
                } else {
                    "🔒 权限已拒绝".into()
                }
            }
            Self::UsageUpdated { usage } => {
                format!("上下文 {}", usage.context_label())
            }
            Self::RunFinished { ok, usage, .. } => {
                let head = if *ok { "执行完成" } else { "执行失败" };
                format!("{head} · {} tokens", usage.total_tokens())
            }
            Self::ReviewSubmitted { verdict, .. } => format!("评审：{}", verdict.label()),
            Self::InboxReceived { kind, .. } => kind.label().into(),
            Self::OverdueReminder { title, .. } => format!("⏰ 任务逾期：{title}"),
            Self::AutopilotFired { .. } => "自动驾驶触发".into(),
            Self::ChatThreadCreated { .. } => "会话已创建".into(),
            Self::ChatMessageAdded { .. } => "新消息".into(),
            Self::System { message } => message.clone(),
            Self::Error { message } => format!("错误：{message}"),
        }
    }
}

fn first_line(s: &str) -> String {
    let line = s.lines().next().unwrap_or("").trim();
    if line.chars().count() > 60 {
        format!("{}…", line.chars().take(60).collect::<String>())
    } else {
        line.to_string()
    }
}

/// 事件信封。`seq` 由 store 落库时分配，内存里构造时为 0。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DomainEvent {
    pub seq: i64,
    pub workspace_id: WorkspaceId,
    pub issue_id: Option<IssueId>,
    pub run_id: Option<RunId>,
    /// 只允许某个成员看到的事件（例如 1:1 私聊的运行输出）。
    /// 为 `None` 时是整个工作区可见的公共事件。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private_to: Option<MemberId>,
    pub at: i64,
    pub kind: EventKind,
}

impl DomainEvent {
    pub fn new(workspace_id: WorkspaceId, kind: EventKind) -> Self {
        Self {
            seq: 0,
            workspace_id,
            issue_id: None,
            run_id: None,
            private_to: None,
            at: now_ms(),
            kind,
        }
    }

    pub fn with_issue(mut self, issue: IssueId) -> Self {
        self.issue_id = Some(issue);
        self
    }

    pub fn with_run(mut self, run: RunId) -> Self {
        self.run_id = Some(run);
        self
    }

    pub fn with_private_to(mut self, member: MemberId) -> Self {
        self.private_to = Some(member);
        self
    }

    /// 「06:13:20」这类时间前缀，CLI 用。
    pub fn time_prefix(&self) -> String {
        format_datetime(self.at)[11..].to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permission_choice_semantics() {
        assert!(PermissionChoiceKind::AllowOnce.is_allow());
        assert!(!PermissionChoiceKind::RejectOnce.is_allow());
        assert!(PermissionChoiceKind::AllowAlways.remembers());
        assert!(!PermissionChoiceKind::AllowOnce.remembers());
    }

    #[test]
    fn output_maps_to_text_log() {
        let e = EventKind::Output { text: "hi".into() };
        assert_eq!(e.as_log_kind(), Some(RunLogKind::Text));
        assert!(!e.summary().is_empty());
    }

    #[test]
    fn long_output_is_truncated_in_summary() {
        let e = EventKind::Output {
            text: "x".repeat(200),
        };
        assert!(e.summary().chars().count() <= 61);
    }

    #[test]
    fn status_events_are_not_logged_as_text() {
        let e = EventKind::RunQueued { run: RunId::new() };
        assert_eq!(e.as_log_kind(), None);
    }
}
