//! 收件箱：所有「需要你处理」的东西都汇到这里，不分散在各页面。

use crate::ids::{InboxItemId, IssueId, MemberId, ReviewId, RunId, WorkspaceId};
use crate::time::now_ms;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InboxKind {
    /// 任务派给你了
    Assigned,
    /// 评论里 @ 了你
    Mentioned,
    /// 有交付物等你评审
    ReviewRequested,
    /// 你的任务跑完了
    RunFinished,
    /// Agent 挂在权限请求上等你点
    PermissionNeeded,
    /// Autopilot 新建了任务
    AutopilotFired,
    /// 任务已过截止日期
    Overdue,
    /// 子任务阶段完成或全部子任务完成
    ChildrenDone,
    /// 你订阅的任务有评论或字段变化
    Subscribed,
}

impl InboxKind {
    /// 全部通知类型，供界面筛选栏与测试遍历。
    pub fn all() -> [Self; 9] {
        [
            Self::Assigned,
            Self::Mentioned,
            Self::ReviewRequested,
            Self::RunFinished,
            Self::PermissionNeeded,
            Self::AutopilotFired,
            Self::Overdue,
            Self::ChildrenDone,
            Self::Subscribed,
        ]
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Assigned => "assigned",
            Self::Mentioned => "mentioned",
            Self::ReviewRequested => "review_requested",
            Self::RunFinished => "run_finished",
            Self::PermissionNeeded => "permission_needed",
            Self::AutopilotFired => "autopilot_fired",
            Self::Overdue => "overdue",
            Self::ChildrenDone => "children_done",
            Self::Subscribed => "subscribed",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "assigned" | "派给你的任务" => Some(Self::Assigned),
            "mentioned" | "mention" | "有人提到了你" => Some(Self::Mentioned),
            "review_requested" | "review" | "等你评审" => Some(Self::ReviewRequested),
            "run_finished" | "run" | "执行有结果了" => Some(Self::RunFinished),
            "permission_needed" | "permission" | "需要你确认权限" => {
                Some(Self::PermissionNeeded)
            }
            "autopilot_fired" | "autopilot" | "自动驾驶创建了任务" => {
                Some(Self::AutopilotFired)
            }
            "overdue" | "逾期" | "任务已逾期" => Some(Self::Overdue),
            "children_done" | "children" | "子任务已完成" | "子任务阶段完成" => {
                Some(Self::ChildrenDone)
            }
            "subscribed" | "subscription" | "订阅" | "订阅任务更新" => Some(Self::Subscribed),
            _ => None,
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Assigned => "派给你的任务",
            Self::Mentioned => "有人提到了你",
            Self::ReviewRequested => "等你评审",
            Self::RunFinished => "执行有结果了",
            Self::PermissionNeeded => "需要你确认权限",
            Self::AutopilotFired => "自动驾驶创建了任务",
            Self::Overdue => "任务已逾期",
            Self::ChildrenDone => "子任务已完成",
            Self::Subscribed => "订阅的任务有更新",
        }
    }

    pub fn icon(&self) -> &'static str {
        match self {
            Self::Assigned => "📋",
            Self::Mentioned => "💬",
            Self::ReviewRequested => "🔍",
            Self::RunFinished => "🏁",
            Self::PermissionNeeded => "⚠",
            Self::AutopilotFired => "🤖",
            Self::Overdue => "⏰",
            Self::ChildrenDone => "✅",
            Self::Subscribed => "🔔",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InboxItem {
    pub id: InboxItemId,
    pub workspace_id: WorkspaceId,
    pub recipient: MemberId,
    pub kind: InboxKind,
    pub issue_id: Option<IssueId>,
    pub run_id: Option<RunId>,
    pub review_id: Option<ReviewId>,
    pub title: String,
    pub read_at: Option<i64>,
    pub created_at: i64,
}

impl InboxItem {
    pub fn new(
        workspace_id: WorkspaceId,
        recipient: MemberId,
        kind: InboxKind,
        title: impl Into<String>,
    ) -> Self {
        Self {
            id: InboxItemId::new(),
            workspace_id,
            recipient,
            kind,
            issue_id: None,
            run_id: None,
            review_id: None,
            title: title.into(),
            read_at: None,
            created_at: now_ms(),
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

    pub fn is_unread(&self) -> bool {
        self.read_at.is_none()
    }
}
