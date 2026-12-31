//! 批量编辑任务的操作记录与撤销快照。
//!
//! 一次批量编辑只改任务的部分字段，但撤销时要把这些字段恢复到编辑前的值。
//! 快照保存修改前后的完整「可批量字段」，撤销时逐字段检查当前值是否仍是
//! 批量编辑后的值，避免覆盖之后又发生的修改。

use crate::ids::{BatchId, IssueId, LabelId, MemberId, ProjectId, SquadId, StateId, WorkspaceId};
use crate::issue::IssuePriority;
use crate::time::now_ms;
use serde::{Deserialize, Serialize};

/// 单次批量编辑最多选多少个任务。
pub const MAX_BATCH_ISSUES: usize = 100;

/// 批量编辑涉及的字段快照。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IssueBatchSnapshot {
    pub state_id: StateId,
    pub priority: IssuePriority,
    pub assignee: Option<MemberId>,
    pub project_id: Option<ProjectId>,
    pub number: i64,
    pub position: f64,
    pub squad_id: Option<SquadId>,
    pub stage: Option<i32>,
    pub labels: Vec<LabelId>,
    pub closed_at: Option<i64>,
}

/// 一个任务的前后快照。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IssueBatchItem {
    pub issue_id: IssueId,
    pub before: IssueBatchSnapshot,
    pub after: IssueBatchSnapshot,
}

/// 批量编辑记录。`items` 是撤销依据；`undone_at` 非空表示已经撤销。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IssueBatch {
    pub id: BatchId,
    pub workspace_id: WorkspaceId,
    pub actor_id: MemberId,
    pub summary: String,
    pub issue_count: usize,
    pub items: Vec<IssueBatchItem>,
    pub created_at: i64,
    pub undone_at: Option<i64>,
    pub undone_by: Option<MemberId>,
}

impl IssueBatch {
    pub fn new(
        workspace_id: WorkspaceId,
        actor_id: MemberId,
        summary: impl Into<String>,
        items: Vec<IssueBatchItem>,
    ) -> Self {
        Self {
            id: BatchId::new(),
            workspace_id,
            actor_id,
            summary: summary.into(),
            issue_count: items.len(),
            items,
            created_at: now_ms(),
            undone_at: None,
            undone_by: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn batch_round_trips_with_snapshots() {
        let workspace_id = WorkspaceId::new();
        let actor_id = MemberId::new();
        let issue_id = IssueId::new();
        let before = IssueBatchSnapshot {
            state_id: StateId::new(),
            priority: IssuePriority::Low,
            assignee: None,
            project_id: None,
            number: 1,
            position: 1.0,
            squad_id: None,
            stage: None,
            labels: Vec::new(),
            closed_at: None,
        };
        let after = IssueBatchSnapshot {
            priority: IssuePriority::High,
            stage: Some(2),
            ..before.clone()
        };
        let batch = IssueBatch::new(
            workspace_id,
            actor_id,
            "批量编辑：优先级、阶段",
            vec![IssueBatchItem {
                issue_id,
                before,
                after,
            }],
        );
        let value = serde_json::to_value(&batch).unwrap();
        assert_eq!(value["issue_count"], 1);
        assert_eq!(value["items"][0]["after"]["priority"], json!("high"));
        let back: IssueBatch = serde_json::from_value(value).unwrap();
        assert_eq!(back.summary, "批量编辑：优先级、阶段");
        assert_eq!(back.items.len(), 1);
    }
}
