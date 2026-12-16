//! 成员可运行智能体白名单接口（仅 owner/admin）。

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Deserialize;
use teamai_core::ids::{AgentId, MemberId};
use teamai_core::org::AgentAccess;

use crate::error::{ApiError, parse_id};
use crate::state::AppState;

pub async fn list(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Vec<AgentAccess>>, ApiError> {
    let member_id: MemberId = parse_id(&id, "成员")?;
    Ok(Json(st.team.member_agent_access(member_id)?))
}

#[derive(Debug, Deserialize)]
pub struct GrantAgent {
    pub agent_id: String,
}

pub async fn set(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<GrantAgent>,
) -> Result<(StatusCode, Json<AgentAccess>), ApiError> {
    let member_id: MemberId = parse_id(&id, "成员")?;
    let agent_id: AgentId = parse_id(&req.agent_id, "智能体")?;
    let access = st.team.set_agent_access(member_id, agent_id)?;
    Ok((StatusCode::CREATED, Json(access)))
}

pub async fn remove(
    State(st): State<AppState>,
    Path((id, agent)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    let member_id: MemberId = parse_id(&id, "成员")?;
    let agent_id: AgentId = parse_id(&agent, "智能体")?;
    st.team.remove_agent_access(member_id, agent_id)?;
    Ok(StatusCode::NO_CONTENT)
}
