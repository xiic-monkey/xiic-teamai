//! 只读的基础资料：工作区、状态列、成员、智能体、项目、标签、小队、技能。

use axum::Json;
use axum::Extension;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};
use teamai_core::agent::Agent;
use teamai_core::issue::Label;
use teamai_core::org::{Member, Skill, Workspace};
use teamai_core::project::Project;
use teamai_core::provider::ProviderInfo;
use teamai_core::workflow::{StateCategory, WorkflowState};

use crate::error::{ApiError, parse_id};
use crate::auth::CurrentMember;
use crate::routes::non_empty_str;
use crate::state::AppState;

/// 免鉴权的健康检查：给探活用，不暴露任何业务数据。
pub async fn health() -> Json<Value> {
    Json(json!({ "status": "ok" }))
}

/// 客户端握手用：一次拿齐工作区、我是谁、状态列、成员。
pub async fn workspace(State(st): State<AppState>) -> Result<Json<Value>, ApiError> {
    let team = &st.team;
    let usage = team.usage_total()?;
    Ok(Json(json!({
        "workspace": team.workspace(),
        "me": team.me(),
        "states": team.states()?,
        "members": team.members()?,
        "repo": team.repo().display().to_string(),
        "issue_count": team.issues(&teamai_store::IssueFilter::default())?.len(),
        "open_issues": team.open_issues()?.len(),
        "agent_count": team.agents()?.len(),
        "usage": {
            "total_tokens": usage.total_tokens(),
            "cost_usd": usage.cost_usd(),
        },
    })))
}

#[derive(Debug, Default, Deserialize)]
pub struct UpdateWorkspace {
    pub name: Option<String>,
    pub slug: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct NewWorkspace {
    pub name: String,
    pub slug: Option<String>,
}

pub async fn workspaces(
    State(st): State<AppState>,
) -> Result<Json<Vec<Workspace>>, ApiError> {
    Ok(Json(st.team.workspaces()?))
}

pub async fn create_workspace(
    State(st): State<AppState>,
    Json(req): Json<NewWorkspace>,
) -> Result<(StatusCode, Json<Workspace>), ApiError> {
    let name = non_empty_str(&req.name).ok_or_else(|| ApiError::bad_request("工作区名字不能为空"))?;
    let slug = req.slug.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let workspace = st.team.create_workspace(name, slug)?;
    Ok((StatusCode::CREATED, Json(workspace)))
}

#[derive(Debug, Deserialize)]
pub struct SwitchWorkspace {
    pub workspace: String,
}

/// 切换当前进程内的工作区；后续所有 HTTP 请求都会作用在新工作区。
pub async fn switch_workspace(
    State(st): State<AppState>,
    Json(req): Json<SwitchWorkspace>,
) -> Result<Json<Workspace>, ApiError> {
    let selector = req.workspace.trim();
    if selector.is_empty() {
        return Err(ApiError::bad_request("workspace 不能为空"));
    }
    Ok(Json(st.team.switch_workspace(selector)?))
}

pub async fn delete_workspace(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    st.team.delete_workspace(&id)?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn update_workspace_by_id(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<UpdateWorkspace>,
) -> Result<Json<Workspace>, ApiError> {
    if req.name.is_none() && req.slug.is_none() {
        return Err(ApiError::bad_request("需要 name 或 slug 之一"));
    }
    let ws = st
        .team
        .update_workspace(&id, req.name.as_deref(), req.slug.as_deref())?;
    Ok(Json(ws))
}

/// 修改当前工作区的名字或短名；同步更新进程内缓存。
pub async fn update_workspace(
    State(st): State<AppState>,
    Json(req): Json<UpdateWorkspace>,
) -> Result<Json<Workspace>, ApiError> {
    if req.name.is_none() && req.slug.is_none() {
        return Err(ApiError::bad_request("需要 name 或 slug 之一"));
    }
    let current = st.team.workspace().id.to_string();
    let ws = st
        .team
        .update_workspace(&current, req.name.as_deref(), req.slug.as_deref())?;
    Ok(Json(ws))
}

pub async fn states(State(st): State<AppState>) -> Result<Json<Vec<WorkflowState>>, ApiError> {
    Ok(Json(st.team.states()?))
}

#[derive(Debug, Deserialize)]
pub struct NewState {
    pub name: String,
    pub category: String,
    pub color: Option<String>,
}

pub async fn create_state(
    State(st): State<AppState>,
    Json(req): Json<NewState>,
) -> Result<(StatusCode, Json<WorkflowState>), ApiError> {
    let category = StateCategory::parse(&req.category)
        .ok_or_else(|| ApiError::bad_request(format!("未知状态类别：{}", req.category)))?;
    let state = st
        .team
        .create_workflow_state(&req.name, category, req.color.as_deref())?;
    Ok((StatusCode::CREATED, Json(state)))
}

pub async fn delete_state(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let id = parse_id(&id, "状态列")?;
    st.team.delete_workflow_state(id)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize)]
pub struct PatchState {
    pub name: Option<String>,
    pub color: Option<String>,
}

pub async fn update_state(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<PatchState>,
) -> Result<Json<WorkflowState>, ApiError> {
    let id = parse_id(&id, "状态列")?;
    Ok(Json(st.team.update_workflow_state(
        id,
        req.name.as_deref(),
        req.color.as_deref(),
    )?))
}

#[derive(Debug, Deserialize)]
pub struct MoveState {
    pub direction: String,
}

pub async fn move_state(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<MoveState>,
) -> Result<Json<Vec<WorkflowState>>, ApiError> {
    let id = parse_id(&id, "状态列")?;
    Ok(Json(st.team.move_workflow_state(id, &req.direction)?))
}

#[derive(Debug, Default, Deserialize)]
pub struct MemberQuery {
    /// 角色过滤：owner/admin/member/viewer/all
    pub role: Option<String>,
    /// 类型过滤：human/agent/all
    pub kind: Option<String>,
}

pub async fn members(
    State(st): State<AppState>,
    Query(q): Query<MemberQuery>,
) -> Result<Json<Vec<Member>>, ApiError> {
    Ok(Json(
        st.team
            .members_filtered(q.role.as_deref(), q.kind.as_deref())?,
    ))
}

pub async fn agents(
    State(st): State<AppState>,
    Extension(actor): Extension<CurrentMember>,
    Query(q): Query<AgentQuery>,
) -> Result<Json<Vec<Agent>>, ApiError> {
    let enabled = parse_enabled_filter(q.enabled.as_deref())?;
    let agents = st
        .team
        .agents_filtered(enabled)?
        .into_iter()
        .filter(|a| st.team.member_can_run_agent(&actor.0, a.id).unwrap_or(false))
        .collect();
    Ok(Json(agents))
}

/// 内置/自定义 Provider 目录（31 个 CLI 预设 + 环境变量接入）。
///
/// 不包含「本机是否已安装」；那部分由 `GET /api/runtimes` / `POST /api/runtimes/detect`
/// 的 `runtime_apps` 提供，界面按 provider 名合并。
pub async fn providers(State(st): State<AppState>) -> Json<Vec<ProviderInfo>> {
    Json(st.team.providers())
}

#[derive(Debug, Default, Deserialize)]
pub struct AgentQuery {
    /// 启用状态过滤：true / false
    pub enabled: Option<String>,
}

fn parse_enabled_filter(raw: Option<&str>) -> Result<Option<bool>, ApiError> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some(raw) => match raw.to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" | "enabled" | "启用" => Ok(Some(true)),
            "false" | "0" | "no" | "disabled" | "停用" => Ok(Some(false)),
            other => Err(ApiError::bad_request(format!(
                "enabled 应为 true/false：{other}"
            ))),
        },
    }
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

#[derive(Debug, Default, Deserialize)]
pub struct SkillQuery {
    /// 来源过滤：local / repo / all
    pub source: Option<String>,
    /// 启用状态过滤：true / false
    pub enabled: Option<String>,
}

pub async fn skills(
    State(st): State<AppState>,
    Query(q): Query<SkillQuery>,
) -> Result<Json<Vec<Skill>>, ApiError> {
    let enabled = parse_enabled_filter(q.enabled.as_deref())?;
    Ok(Json(
        st.team.skills_filtered(q.source.as_deref(), enabled)?,
    ))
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
