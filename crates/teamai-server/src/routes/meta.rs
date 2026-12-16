//! 只读的基础资料：工作区、状态列、成员、智能体、项目、标签、小队、技能。

use axum::Json;
use axum::Extension;
use axum::extract::State;
use serde_json::{Value, json};
use teamai_core::agent::Agent;
use teamai_core::issue::Label;
use teamai_core::org::{Member, Skill};
use teamai_core::project::Project;
use teamai_core::workflow::WorkflowState;

use crate::error::ApiError;
use crate::auth::CurrentMember;
use crate::state::AppState;

/// 免鉴权的健康检查：给探活用，不暴露任何业务数据。
pub async fn health() -> Json<Value> {
    Json(json!({ "status": "ok" }))
}

/// 客户端握手用：一次拿齐工作区、我是谁、状态列、成员。
pub async fn workspace(State(st): State<AppState>) -> Result<Json<Value>, ApiError> {
    let team = &st.team;
    Ok(Json(json!({
        "workspace": team.workspace(),
        "me": team.me(),
        "states": team.states()?,
        "members": team.members()?,
    })))
}

pub async fn states(State(st): State<AppState>) -> Result<Json<Vec<WorkflowState>>, ApiError> {
    Ok(Json(st.team.states()?))
}

pub async fn members(State(st): State<AppState>) -> Result<Json<Vec<Member>>, ApiError> {
    Ok(Json(st.team.members()?))
}

pub async fn agents(
    State(st): State<AppState>,
    Extension(actor): Extension<CurrentMember>,
) -> Result<Json<Vec<Agent>>, ApiError> {
    let agents = st
        .team
        .agents()?
        .into_iter()
        .filter(|a| st.team.member_can_run_agent(&actor.0, a.id).unwrap_or(false))
        .collect();
    Ok(Json(agents))
}

pub async fn projects(
    State(st): State<AppState>,
    Extension(actor): Extension<CurrentMember>,
) -> Result<Json<Vec<Project>>, ApiError> {
    let projects = st
        .team
        .projects()?
        .into_iter()
        .filter(|p| {
            st.team
                .member_can_access_project(&actor.0, p.id, false)
                .unwrap_or(false)
        })
        .collect();
    Ok(Json(projects))
}

pub async fn labels(State(st): State<AppState>) -> Result<Json<Vec<Label>>, ApiError> {
    Ok(Json(st.team.labels()?))
}

pub async fn skills(State(st): State<AppState>) -> Result<Json<Vec<Skill>>, ApiError> {
    Ok(Json(st.team.skills()?))
}

/// 运行时列表：既包括本机，也包括连上来的远程 daemon，
/// `connected` 直接告诉界面「这台现在能不能派活」。
pub async fn runtimes(State(st): State<AppState>) -> Result<Json<Vec<Value>>, ApiError> {
    Ok(Json(crate::runtime::describe(
        st.team.runtimes()?,
        &st.hub,
    )))
}

pub async fn detect_runtimes(
    State(st): State<AppState>,
) -> Result<Json<Vec<teamai_core::agent::RuntimeApp>>, ApiError> {
    Ok(Json(st.team.detect_local_runtime_apps()?))
}
