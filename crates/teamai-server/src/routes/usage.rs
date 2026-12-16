//! 用量分析接口：按智能体 / 按任务聚合。

use axum::Json;
use axum::extract::{Path, Query, State};
use serde::Deserialize;
use teamai_core::ids::IssueId;
use teamai_core::usage::{AgentUsage, IssueUsage, Usage};

use crate::error::{ApiError, parse_id};
use crate::routes::clamp_limit;
use crate::state::AppState;

pub async fn agents(
    State(st): State<AppState>,
) -> Result<Json<Vec<AgentUsage>>, ApiError> {
    Ok(Json(st.team.usage_by_agent()?))
}

#[derive(Debug, Default, Deserialize)]
pub struct IssueUsageQuery {
    pub limit: Option<usize>,
}

pub async fn issues(
    State(st): State<AppState>,
    Query(q): Query<IssueUsageQuery>,
) -> Result<Json<Vec<IssueUsage>>, ApiError> {
    let limit = clamp_limit(q.limit, 20, 200);
    Ok(Json(st.team.usage_by_issue(limit)?))
}

pub async fn issue(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Usage>, ApiError> {
    let id: IssueId = parse_id(&id, "任务")?;
    Ok(Json(st.team.issue_usage(id)?))
}
