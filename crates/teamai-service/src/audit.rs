//! 审计事件查询：工作区最近事件与单任务事件流。

use crate::{ServiceError, ServiceResult, Team};
use teamai_core::event::DomainEvent;
use teamai_core::ids::IssueId;

impl Team {
    pub fn recent_events(&self, limit: usize) -> ServiceResult<Vec<DomainEvent>> {
        Ok(self
            .store()
            .recent_events(self.workspace().id, limit.clamp(1, 500))?)
    }

    pub fn issue_events(&self, issue_id: IssueId, limit: usize) -> ServiceResult<Vec<DomainEvent>> {
        let issue = self.issue(issue_id)?;
        if issue.workspace_id != self.workspace().id {
            return Err(ServiceError::not_found("任务", issue_id));
        }
        Ok(self
            .store()
            .events_for_issue(issue_id, limit.clamp(1, 1000))?)
    }
}
