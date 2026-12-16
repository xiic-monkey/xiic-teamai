//! 任务关系接口：阻塞 / 被阻塞 / 相关 / 重复。

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde::Deserialize;
use teamai_core::ids::IssueId;
use teamai_core::issue::{IssueRelation, RelationKind};

use crate::error::{ApiError, parse_id};
use crate::state::AppState;

pub async fn list(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Vec<IssueRelation>>, ApiError> {
    let id: IssueId = parse_id(&id, "任务")?;
    Ok(Json(st.team.issue_relations(id)?))
}

#[derive(Debug, Deserialize)]
pub struct NewRelation {
    pub to: String,
    pub kind: Option<RelationKind>,
}

pub async fn add(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<NewRelation>,
) -> Result<(StatusCode, Json<IssueRelation>), ApiError> {
    let from: IssueId = parse_id(&id, "任务")?;
    let to: IssueId = parse_id(&req.to, "目标任务")?;
    let kind = req.kind.unwrap_or(RelationKind::Relates);
    let relation = st.team.add_issue_relation(from, to, kind)?;
    Ok((StatusCode::CREATED, Json(relation)))
}

#[derive(Debug, Deserialize)]
pub struct RelationQuery {
    pub kind: Option<String>,
}

/// DELETE /api/issues/{id}/relations/{to}?kind=blocks
pub async fn remove(
    State(st): State<AppState>,
    Path((id, to)): Path<(String, String)>,
    Query(q): Query<RelationQuery>,
) -> Result<StatusCode, ApiError> {
    let from: IssueId = parse_id(&id, "任务")?;
    let to: IssueId = parse_id(&to, "目标任务")?;
    let raw = q.kind.as_deref().unwrap_or("relates");
    let kind = raw.parse::<RelationKind>().map_err(ApiError::bad_request)?;
    st.team.remove_issue_relation(from, to, kind)?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn blockers(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Vec<IssueId>>, ApiError> {
    let id: IssueId = parse_id(&id, "任务")?;
    Ok(Json(st.team.open_blockers(id)?))
}
