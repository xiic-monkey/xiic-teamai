//! 任务关系：阻塞、被阻塞、相关、重复。
//!
//! 关系是双向落库的（`add_relation` 写正向与反向镜像），所以这里只按
//! 调用方给的方向做校验与返回。被未完成的任务阻塞时，派发会直接拒绝。

use crate::{ServiceError, ServiceResult, Team};
use teamai_core::ids::IssueId;
use teamai_core::issue::{IssueRelation, RelationKind};
use teamai_core::workflow::StateCategory;

impl Team {
    pub fn issue_relations(&self, issue_id: IssueId) -> ServiceResult<Vec<IssueRelation>> {
        let _ = self.issue(issue_id)?;
        Ok(self.store().list_relations(issue_id)?)
    }

    pub fn add_issue_relation(
        &self,
        from: IssueId,
        to: IssueId,
        kind: RelationKind,
    ) -> ServiceResult<IssueRelation> {
        let a = self.issue(from)?;
        let b = self.issue(to)?;
        if a.id == b.id {
            return Err(ServiceError::invalid("任务不能和自己建立关系"));
        }
        if a.workspace_id != b.workspace_id || a.workspace_id != self.workspace().id {
            return Err(ServiceError::invalid("两个任务不在同一个工作区"));
        }
        self.store().add_relation(from, to, kind)?;
        Ok(IssueRelation { from, to, kind })
    }

    pub fn remove_issue_relation(
        &self,
        from: IssueId,
        to: IssueId,
        kind: RelationKind,
    ) -> ServiceResult<()> {
        let _ = self.issue(from)?;
        let _ = self.issue(to)?;
        let exists = self
            .store()
            .list_relations(from)?
            .iter()
            .any(|r| r.to == to && r.kind == kind);
        if !exists {
            return Err(ServiceError::not_found(
                "任务关系",
                format!("{from} -> {to} ({})", kind.label()),
            ));
        }
        self.store().remove_relation(from, to, kind)?;
        Ok(())
    }

    /// 当前阻塞这个任务的任务（只算还没完成/未取消的）。
    pub fn open_blockers(&self, issue_id: IssueId) -> ServiceResult<Vec<IssueId>> {
        let issue = self.issue(issue_id)?;
        let mut out = Vec::new();
        // 同一父任务下，低阶段子任务构成高阶段子任务的隐式前置阻塞。
        if let (Some(parent), Some(stage)) = (issue.parent, issue.stage) {
            for sibling in self.issue_children(parent)? {
                if sibling.id == issue_id {
                    continue;
                }
                let Some(sibling_stage) = sibling.stage else {
                    continue;
                };
                if sibling_stage >= stage {
                    continue;
                }
                let state = self.state(sibling.state_id)?;
                if !matches!(
                    state.category,
                    StateCategory::Done | StateCategory::Cancelled
                ) && !out.contains(&sibling.id)
                {
                    out.push(sibling.id);
                }
            }
        }
        for blocker in self.store().blockers_of(issue_id)? {
            if out.contains(&blocker) {
                continue;
            }
            let issue = self.issue(blocker)?;
            let state = self.state(issue.state_id)?;
            if !matches!(state.category, StateCategory::Done | StateCategory::Cancelled) {
                out.push(blocker);
            }
        }
        Ok(out)
    }

    /// 直接给出一组可读的阻塞任务编号，用于派发拒绝提示。
    pub(crate) fn open_blocker_keys(&self, issue_id: IssueId) -> ServiceResult<Vec<String>> {
        Ok(self
            .open_blockers(issue_id)?
            .into_iter()
            .map(|id| {
                self.issue(id)
                    .map(|i| self.branch_key(&i))
                    .unwrap_or_else(|_| id.to_string())
            })
            .collect())
    }
}
