//! 工作流状态列。
//!
//! Multica 的状态列可在工作区里自定义。直接把自定义列当状态机节点会让
//! 迁移规则无法表达，所以这里把「列」和「语义」拆开：
//! 每条列有一个固定的 [`StateCategory`]，状态机只认 category，
//! 列名与颜色随便改。

use crate::error::{CoreError, CoreResult};
use crate::ids::{StateId, WorkspaceId};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StateCategory {
    /// 还没想清楚要不要做
    Backlog,
    /// 准备做，等待接活
    Todo,
    /// 正在做
    InProgress,
    /// 做完了等人看（评审关卡在这里）
    InReview,
    /// 验收通过
    Done,
    /// 明确不做了
    Cancelled,
}

impl StateCategory {
    pub const ALL: [StateCategory; 6] = [
        Self::Backlog,
        Self::Todo,
        Self::InProgress,
        Self::InReview,
        Self::Done,
        Self::Cancelled,
    ];

    pub fn is_closed(&self) -> bool {
        matches!(self, Self::Done | Self::Cancelled)
    }

    /// 把配置/命令行里的类别写法归一成枚举：英文蛇形、短横线与中文都接受。
    pub fn parse(raw: &str) -> Option<Self> {
        Some(match raw.trim().to_ascii_lowercase().as_str() {
            "backlog" | "待办" => Self::Backlog,
            "todo" | "queue" | "queued" | "排队" | "待做" => Self::Todo,
            "in_progress" | "in-progress" | "inprogress" | "doing" | "执行中" | "进行中" => {
                Self::InProgress
            }
            "in_review" | "in-review" | "inreview" | "review" | "待评审" | "审核中" => {
                Self::InReview
            }
            "done" | "已完成" | "完成" => Self::Done,
            "cancelled" | "canceled" | "已取消" => Self::Cancelled,
            _ => return None,
        })
    }

    /// 允许的迁移。所有改状态的地方都必须过这一关。
    pub fn can_transition_to(&self, next: StateCategory) -> bool {
        use StateCategory::*;
        match (*self, next) {
            // 同态迁移无意义，一律拒绝（避免误报「已更新」）
            (a, b) if a == b => false,
            (Backlog, Todo | Cancelled) => true,
            // 排队中的任务可以直接手动关掉，不必先进入执行中
            (Todo, Backlog | InProgress | Done | Cancelled) => true,
            (InProgress, Todo | InReview | Done | Cancelled) => true,
            (InReview, InProgress | Done | Cancelled) => true,
            // 已完成可重开，取消也可重开
            (Done, InProgress) => true,
            (Cancelled, Backlog | Todo) => true,
            _ => false,
        }
    }

    pub fn check_transition(&self, next: StateCategory) -> CoreResult<()> {
        if self.can_transition_to(next) {
            Ok(())
        } else {
            Err(CoreError::IllegalTransition {
                from: self.label().into(),
                to: next.label().into(),
            })
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Backlog => "待办",
            Self::Todo => "排队",
            Self::InProgress => "执行中",
            Self::InReview => "待评审",
            Self::Done => "已完成",
            Self::Cancelled => "已取消",
        }
    }

    /// 英文键，用于 HTTP/CLI/MCP 配置输出，不随界面语言变化。
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Backlog => "backlog",
            Self::Todo => "todo",
            Self::InProgress => "in_progress",
            Self::InReview => "in_review",
            Self::Done => "done",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn color(&self) -> &'static str {
        match self {
            Self::Backlog => "#8b8f96",
            Self::Todo => "#5b8def",
            Self::InProgress => "#e0a33a",
            Self::InReview => "#a06be0",
            Self::Done => "#4caf7d",
            Self::Cancelled => "#6b6f76",
        }
    }

    /// 建工作区时写入的默认列，顺序即看板顺序。
    pub fn default_name(&self) -> &'static str {
        self.label()
    }
}

impl std::fmt::Display for StateCategory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowState {
    pub id: StateId,
    pub workspace_id: WorkspaceId,
    pub name: String,
    pub category: StateCategory,
    /// 看板列顺序，小的在前。
    pub position: i32,
    pub color: String,
}

impl WorkflowState {
    pub fn new(
        workspace_id: WorkspaceId,
        name: impl Into<String>,
        category: StateCategory,
        position: i32,
    ) -> Self {
        Self {
            id: StateId::new(),
            workspace_id,
            name: name.into(),
            category,
            position,
            color: category.color().into(),
        }
    }

    pub fn is_closed(&self) -> bool {
        self.category.is_closed()
    }
}

/// 建工作区时用：6 个默认列，顺序固定。
pub fn default_states(workspace_id: WorkspaceId) -> Vec<WorkflowState> {
    StateCategory::ALL
        .iter()
        .enumerate()
        .map(|(i, c)| WorkflowState::new(workspace_id, c.default_name(), *c, i as i32))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use StateCategory::*;

    #[test]
    fn terminal_categories_are_closed() {
        assert!(Done.is_closed());
        assert!(Cancelled.is_closed());
        assert!(!InProgress.is_closed());
    }

    #[test]
    fn cannot_transition_to_self() {
        for c in StateCategory::ALL {
            assert!(!c.can_transition_to(c), "{c:?} 不应允许自迁移");
        }
    }

    #[test]
    fn done_can_reopen_but_not_jump_to_backlog() {
        assert!(Done.can_transition_to(InProgress));
        assert!(!Done.can_transition_to(Backlog));
        assert!(!Done.can_transition_to(Todo));
    }

    #[test]
    fn in_progress_can_skip_review() {
        assert!(InProgress.can_transition_to(Done));
    }

    #[test]
    fn illegal_transition_reports_labels() {
        let err = Backlog.check_transition(Done).unwrap_err();
        assert_eq!(err.to_string(), "非法状态迁移: 待办 → 已完成");
    }

    #[test]
    fn default_states_are_ordered() {
        let ws = WorkspaceId::new();
        let states = default_states(ws);
        assert_eq!(states.len(), 6);
        assert_eq!(states[0].category, Backlog);
        assert!((0..6).contains(&states[5].position));
    }
}
