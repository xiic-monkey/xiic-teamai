//! 执行层：一次运行（Run）、运行日志、工具调用、评审。

use crate::ids::{
    AgentId, CommentId, FollowUpId, IssueId, MemberId, ReviewId, RunId, RuntimeId, WorkspaceId,
};
use crate::time::now_ms;
use crate::usage::Usage;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Queued,
    /// 建 worktree、拉依赖
    Preparing,
    Running,
    /// 挂在 ACP 权限请求上等用户点
    WaitingPermission,
    Succeeded,
    Failed,
    Cancelled,
}

impl RunStatus {
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Succeeded | Self::Failed | Self::Cancelled)
    }

    pub fn is_active(&self) -> bool {
        !self.is_terminal()
    }

    /// 允许的迁移。终态不再变。
    pub fn can_transition_to(&self, next: RunStatus) -> bool {
        use RunStatus::*;
        if self.is_terminal() {
            return false;
        }
        match (*self, next) {
            (a, b) if a == b => false,
            (Queued, Preparing | Running | Failed | Cancelled) => true,
            (Preparing, Running | Failed | Cancelled) => true,
            (Running, WaitingPermission | Succeeded | Failed | Cancelled) => true,
            (WaitingPermission, Running | Succeeded | Failed | Cancelled) => true,
            _ => false,
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Queued => "排队中",
            Self::Preparing => "准备中",
            Self::Running => "执行中",
            Self::WaitingPermission => "待确认",
            Self::Succeeded => "成功",
            Self::Failed => "失败",
            Self::Cancelled => "已取消",
        }
    }

    pub fn dot(&self) -> &'static str {
        match self {
            Self::Queued => "⚪",
            Self::Preparing => "🟡",
            Self::Running => "🔵",
            Self::WaitingPermission => "⚠",
            Self::Succeeded => "🟢",
            Self::Failed => "🔴",
            Self::Cancelled => "⚫",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Run {
    pub id: RunId,
    pub workspace_id: WorkspaceId,
    pub issue_id: IssueId,
    pub agent_id: AgentId,
    pub runtime_id: Option<RuntimeId>,
    pub status: RunStatus,
    /// 第几次尝试，重试时 +1。
    pub attempt: u32,
    /// 隔离工作区路径（worktree），未创建时为空。
    pub workspace_path: Option<String>,
    /// 交付分支名。
    pub branch: Option<String>,
    pub started_at: i64,
    pub ended_at: Option<i64>,
    /// 最后一次心跳时间。执行中的 agent 定期续约；超时未续约即判定失联。
    pub heartbeat_at: Option<i64>,
    /// ACP 会话编号。后续同一任务、同一智能体的运行会尝试续接它。
    #[serde(default)]
    pub session_id: Option<String>,
    pub usage: Usage,
    pub error: Option<String>,
}

// ---------------------------------------------------------------- 运行中追加消息

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FollowUpStatus {
    /// 还在排队，等当前运行结束
    Queued,
    /// 已经塞进某一次运行的提示词，等它收尾
    Included,
    /// 已经被一次成功的运行兑现
    Consumed,
    /// 已取消
    Cancelled,
}

impl FollowUpStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Included => "included",
            Self::Consumed => "consumed",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "queued" => Some(Self::Queued),
            "included" => Some(Self::Included),
            "consumed" => Some(Self::Consumed),
            "cancelled" | "canceled" => Some(Self::Cancelled),
            _ => None,
        }
    }
}

/// 运行中追加给某个智能体的一条消息。
///
/// 人类在 Agent 干活时又 `@` 它：消息先落在这里，不打断当前运行；
/// 当前运行成功后自动排下一轮，把追加内容一起交给 Agent。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FollowUp {
    pub id: FollowUpId,
    pub workspace_id: WorkspaceId,
    pub issue_id: IssueId,
    pub agent_id: AgentId,
    /// 来源评论；排队消息来自评论时保留，便于去重与回看。
    pub comment_id: Option<CommentId>,
    pub body: String,
    pub status: FollowUpStatus,
    /// 当前包含这条追加消息的运行。
    pub run_id: Option<RunId>,
    pub created_at: i64,
    pub consumed_at: Option<i64>,
}

impl FollowUp {
    pub fn new(
        workspace_id: WorkspaceId,
        issue_id: IssueId,
        agent_id: AgentId,
        comment_id: Option<CommentId>,
        body: impl Into<String>,
    ) -> Self {
        Self {
            id: FollowUpId::new(),
            workspace_id,
            issue_id,
            agent_id,
            comment_id,
            body: body.into(),
            status: FollowUpStatus::Queued,
            run_id: None,
            created_at: now_ms(),
            consumed_at: None,
        }
    }
}

impl Run {
    pub fn new(workspace_id: WorkspaceId, issue_id: IssueId, agent_id: AgentId) -> Self {
        Self {
            id: RunId::new(),
            workspace_id,
            issue_id,
            agent_id,
            runtime_id: None,
            status: RunStatus::Queued,
            attempt: 1,
            workspace_path: None,
            branch: None,
            started_at: now_ms(),
            ended_at: None,
            heartbeat_at: None,
            session_id: None,
            usage: Usage::default(),
            error: None,
        }
    }

    /// 状态推进；终态会补 `ended_at`。
    pub fn transition(&mut self, next: RunStatus) -> bool {
        if !self.status.can_transition_to(next) {
            return false;
        }
        self.status = next;
        if next.is_terminal() {
            self.ended_at = Some(now_ms());
        }
        true
    }

    pub fn elapsed_ms(&self) -> i64 {
        self.ended_at.unwrap_or_else(now_ms) - self.started_at
    }
}

// ---------------------------------------------------------------- 日志

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunLogKind {
    /// Agent 的可见文本
    Text,
    /// Agent 的思考过程
    Thought,
    ToolCall,
    ToolResult,
    Permission,
    Usage,
    /// 本系统产生的说明（错误、取消原因）
    System,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunLogEntry {
    /// 运行内单调递增，UI 用它拼流式文本。
    pub seq: i64,
    pub run_id: RunId,
    pub at: i64,
    pub kind: RunLogKind,
    pub payload: Value,
}

impl RunLogEntry {
    pub fn new(run_id: RunId, seq: i64, kind: RunLogKind, payload: Value) -> Self {
        Self {
            seq,
            run_id,
            at: now_ms(),
            kind,
            payload,
        }
    }

    pub fn text(&self) -> Option<&str> {
        self.payload.get("text").and_then(|v| v.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCallStatus {
    Pending,
    InProgress,
    Completed,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCallRecord {
    pub run_id: RunId,
    /// ACP 侧的 toolCallId，用于把 update 合并到同一条记录。
    pub call_id: String,
    pub title: String,
    pub tool_kind: String,
    pub status: ToolCallStatus,
    pub input: Option<Value>,
    pub output: Option<Value>,
}

// ---------------------------------------------------------------- 评审

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewVerdict {
    Approved,
    ChangesRequested,
    Commented,
}

impl ReviewVerdict {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Approved => "通过",
            Self::ChangesRequested => "要求修改",
            Self::Commented => "仅意见",
        }
    }
}

/// 评审关卡：不通过就不会进 main（Multica 的核心约束）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Review {
    pub id: ReviewId,
    pub issue_id: IssueId,
    pub run_id: Option<RunId>,
    pub reviewer: Option<MemberId>,
    pub verdict: ReviewVerdict,
    pub body: String,
    pub created_at: i64,
}

impl Review {
    pub fn new(
        issue_id: IssueId,
        run_id: Option<RunId>,
        reviewer: Option<MemberId>,
        verdict: ReviewVerdict,
        body: impl Into<String>,
    ) -> Self {
        Self {
            id: ReviewId::new(),
            issue_id,
            run_id,
            reviewer,
            verdict,
            body: body.into(),
            created_at: now_ms(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_runs_do_not_move() {
        for s in [
            RunStatus::Succeeded,
            RunStatus::Failed,
            RunStatus::Cancelled,
        ] {
            assert!(!s.can_transition_to(RunStatus::Running));
            assert!(s.is_terminal());
        }
    }

    #[test]
    fn waiting_permission_returns_to_running() {
        assert!(RunStatus::WaitingPermission.can_transition_to(RunStatus::Running));
        assert!(RunStatus::Running.can_transition_to(RunStatus::WaitingPermission));
    }

    #[test]
    fn terminal_transition_stamps_ended_at() {
        let mut r = Run::new(WorkspaceId::new(), IssueId::new(), AgentId::new());
        assert!(r.transition(RunStatus::Running));
        assert!(r.transition(RunStatus::Succeeded));
        assert!(r.ended_at.is_some());
        assert!(!r.transition(RunStatus::Running));
    }

    #[test]
    fn no_self_transition() {
        for s in [
            RunStatus::Queued,
            RunStatus::Preparing,
            RunStatus::Running,
            RunStatus::WaitingPermission,
        ] {
            assert!(!s.can_transition_to(s));
        }
    }
}
