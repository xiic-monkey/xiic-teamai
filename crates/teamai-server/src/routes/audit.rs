//! 审计事件接口（仅 owner/admin）。

use axum::Json;
use axum::extract::{Query, State};
use serde::Deserialize;
use teamai_core::event::DomainEvent;
use teamai_core::ids::IssueId;

use crate::error::ApiError;
use crate::routes::non_empty;
use crate::state::AppState;

#[derive(Debug, Default, Deserialize)]
pub struct EventQuery {
    pub limit: Option<usize>,
    /// 传任务编号时只看该任务的事件流。
    pub issue: Option<String>,
    /// 只看指定事件类型（如 issue_created / run_finished；可逗号分隔多个）
    pub kind: Option<String>,
}

pub async fn list(
    State(st): State<AppState>,
    Query(q): Query<EventQuery>,
) -> Result<Json<Vec<DomainEvent>>, ApiError> {
    let limit = q.limit.unwrap_or(50);
    let kind = non_empty(&q.kind);
    if let Some(raw) = non_empty(&q.issue) {
        let id: IssueId = if let Ok(id) = raw.parse::<IssueId>() {
            if st.team.issue(id).is_ok() {
                id
            } else {
                st.team
                    .issue_by_key(raw)?
                    .map(|i| i.id)
                    .ok_or_else(|| ApiError::bad_request(format!("找不到任务：{raw}")))?
            }
        } else {
            st.team
                .issue_by_key(raw)?
                .map(|i| i.id)
                .ok_or_else(|| ApiError::bad_request(format!("找不到任务：{raw}")))?
        };
        return Ok(Json(st.team.issue_events_kind(id, limit, kind)?));
    }
    Ok(Json(st.team.recent_events_kind(limit, kind)?))
}
