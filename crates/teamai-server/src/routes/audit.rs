//! 审计事件接口（仅 owner/admin）。

use axum::Json;
use axum::extract::{Query, State};
use serde::Deserialize;
use teamai_core::event::DomainEvent;
use teamai_core::ids::IssueId;

use crate::error::{ApiError, parse_id};
use crate::routes::non_empty;
use crate::state::AppState;

#[derive(Debug, Default, Deserialize)]
pub struct EventQuery {
    pub limit: Option<usize>,
    /// 传任务编号时只看该任务的事件流。
    pub issue: Option<String>,
}

pub async fn list(
    State(st): State<AppState>,
    Query(q): Query<EventQuery>,
) -> Result<Json<Vec<DomainEvent>>, ApiError> {
    let limit = q.limit.unwrap_or(50);
    if let Some(raw) = non_empty(&q.issue) {
        let id: IssueId = parse_id(raw, "任务")?;
        return Ok(Json(st.team.issue_events(id, limit)?));
    }
    Ok(Json(st.team.recent_events(limit)?))
}
