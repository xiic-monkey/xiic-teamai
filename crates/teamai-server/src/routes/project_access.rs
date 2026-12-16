//! 项目访问白名单接口（仅 owner/admin）。

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Deserialize;
use teamai_core::ids::{MemberId, ProjectId};
use teamai_core::project::{AccessLevel, ProjectAccess};

use crate::error::{ApiError, parse_id};
use crate::state::AppState;

pub async fn list(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Vec<ProjectAccess>>, ApiError> {
    let project_id: ProjectId = parse_id(&id, "项目")?;
    Ok(Json(st.team.project_access(project_id)?))
}

#[derive(Debug, Deserialize)]
pub struct SetAccess {
    pub member_id: String,
    pub level: AccessLevel,
}

pub async fn set(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<SetAccess>,
) -> Result<(StatusCode, Json<ProjectAccess>), ApiError> {
    let project_id: ProjectId = parse_id(&id, "项目")?;
    let member_id: MemberId = parse_id(&req.member_id, "成员")?;
    let access = st.team.set_project_access(project_id, member_id, req.level)?;
    Ok((StatusCode::CREATED, Json(access)))
}

pub async fn remove(
    State(st): State<AppState>,
    Path((id, member)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    let project_id: ProjectId = parse_id(&id, "项目")?;
    let member_id: MemberId = parse_id(&member, "成员")?;
    st.team.remove_project_access(project_id, member_id)?;
    Ok(StatusCode::NO_CONTENT)
}
