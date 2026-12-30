//! 审计事件查询：工作区最近事件与单任务事件流。

use crate::{ServiceError, ServiceResult, Team};
use teamai_core::event::DomainEvent;
use teamai_core::ids::IssueId;

impl Team {
    pub fn recent_events(&self, limit: usize) -> ServiceResult<Vec<DomainEvent>> {
        let events = self
            .store()
            .recent_events(self.workspace().id, limit.clamp(1, 500))?;
        // 1:1 私聊的运行事件不进入工作区审计流。
        Ok(events
            .into_iter()
            .filter(|e| e.private_to.is_none())
            .collect())
    }

    pub fn issue_events(&self, issue_id: IssueId, limit: usize) -> ServiceResult<Vec<DomainEvent>> {
        let issue = self.issue(issue_id)?;
        if issue.workspace_id != self.workspace().id {
            return Err(ServiceError::not_found("任务", issue_id));
        }
        let events = self
            .store()
            .events_for_issue(issue_id, limit.clamp(1, 1000))?;
        Ok(events
            .into_iter()
            .filter(|e| e.private_to.is_none())
            .collect())
    }

    /// 工作区最近事件，可按事件类型名过滤（如 `issue_created`，可逗号分隔多个）。
    pub fn recent_events_kind(
        &self,
        limit: usize,
        kind: Option<&str>,
    ) -> ServiceResult<Vec<DomainEvent>> {
        let limit = limit.clamp(1, 500);
        let Some(kind) = kind.map(str::trim).filter(|s| !s.is_empty()) else {
            return self.recent_events(limit);
        };
        let events = self.recent_events(limit.max(500))?;
        Ok(filter_events(events, Some(kind), limit))
    }

    /// 单任务事件流，可按事件类型名过滤（可逗号分隔多个）。
    pub fn issue_events_kind(
        &self,
        issue_id: IssueId,
        limit: usize,
        kind: Option<&str>,
    ) -> ServiceResult<Vec<DomainEvent>> {
        let limit = limit.clamp(1, 1000);
        let Some(kind) = kind.map(str::trim).filter(|s| !s.is_empty()) else {
            return self.issue_events(issue_id, limit);
        };
        let issue = self.issue(issue_id)?;
        if issue.workspace_id != self.workspace().id {
            return Err(ServiceError::not_found("任务", issue_id));
        }
        let events = self.issue_events(issue_id, 1000)?;
        Ok(filter_events(events, Some(kind), limit))
    }
}

fn filter_events(
    events: Vec<DomainEvent>,
    kind: Option<&str>,
    limit: usize,
) -> Vec<DomainEvent> {
    let mut out = events;
    if let Some(kind) = kind {
        let wants: Vec<&str> = kind
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if !wants.is_empty() {
            out.retain(|e| {
                wants
                    .iter()
                    .any(|w| e.kind.type_name().eq_ignore_ascii_case(w))
            });
        }
    }
    out.truncate(limit);
    out
}
