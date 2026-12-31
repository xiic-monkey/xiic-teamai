//! 项目级工作流状态配置。

use axum::Json;
use axum::extract::{Path, State};
use serde::Deserialize;
use teamai_core::ids::{ProjectId, StateId};
use teamai_core::project::ProjectWorkflow;

use crate::error::{ApiError, parse_id};
use crate::routes::issues::resolve_state;
use crate::state::AppState;

#[derive(Debug, Deserialize)]
pub struct SetWorkflow {
    #[serde(default)]
    pub state_ids: Vec<String>,
}

pub async fn get_project_workflow(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<ProjectWorkflow>, ApiError> {
    let id: ProjectId = parse_id(&id, "项目")?;
    Ok(Json(st.team.project_workflow_info(id)?))
}

pub async fn set_project_workflow(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<SetWorkflow>,
) -> Result<Json<ProjectWorkflow>, ApiError> {
    let id: ProjectId = parse_id(&id, "项目")?;
    let mut states: Vec<StateId> = Vec::with_capacity(req.state_ids.len());
    for raw in &req.state_ids {
        states.push(resolve_state(&st.team, raw)?);
    }
    Ok(Json(st.team.set_project_workflow(id, &states)?))
}

pub async fn reset_project_workflow(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<ProjectWorkflow>, ApiError> {
    let id: ProjectId = parse_id(&id, "项目")?;
    Ok(Json(st.team.reset_project_workflow(id)?))
}
