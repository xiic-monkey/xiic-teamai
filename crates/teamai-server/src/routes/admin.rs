//! 管理对象的写接口：智能体、项目、标签、技能、Autopilot。
//!
//! 与 [`super::meta`]（只读的基础资料）分开：那边只负责列出来，
//! 这边负责建、改、删。CLI 的 `--server` 模式要能改这些对象，
//! 就得把它们开成 HTTP 接口。

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};
use teamai_core::agent::{Agent, AgentStatus};
use teamai_core::automation::{Autopilot, AutopilotFire, TriggerKind};
use teamai_core::ids::{AgentId, AutopilotId, LabelId, ProjectId, RuntimeId, SkillId};
use teamai_core::issue::Label;
use teamai_core::org::Skill;
use teamai_core::project::Project;

use crate::error::{ApiError, parse_id};
use crate::routes::{double_option, non_empty, non_empty_str};
use crate::state::AppState;

// ---------------------------------------------------------------- 智能体

#[derive(Debug, Deserialize)]
pub struct NewAgent {
    pub name: String,
    #[serde(default = "default_provider")]
    pub provider: String,
    pub model: Option<String>,
    /// 思考/推理级别；留空用 provider 默认。
    pub thinking_level: Option<String>,
    /// Agent 级 MCP 配置（`mcpServers` / `mcp` 对象）。
    pub mcp_config: Option<Value>,
    #[serde(default)]
    pub system_prompt: String,
    pub max_concurrency: Option<u32>,
    pub runtime_id: Option<String>,
}

fn default_provider() -> String {
    "mcode".to_string()
}

pub async fn create_agent(
    State(st): State<AppState>,
    Json(req): Json<NewAgent>,
) -> Result<(StatusCode, Json<Agent>), ApiError> {
    let mut agent = Agent::new(st.team.workspace().id, req.name.trim(), req.provider);
    agent.model = req.model;
    agent.thinking_level = req
        .thinking_level
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    agent.mcp_config = req.mcp_config;
    agent.system_prompt = req.system_prompt;
    if let Some(n) = req.max_concurrency {
        agent.max_concurrency = n.max(1);
    }
    if let Some(raw) = non_empty(&req.runtime_id) {
        agent.runtime_id = Some(parse_id::<RuntimeId>(raw, "运行时")?);
    }
    let agent = st.team.create_agent(agent)?;
    Ok((StatusCode::CREATED, Json(agent)))
}

#[derive(Debug, Default, Deserialize)]
pub struct PatchAgent {
    pub name: Option<String>,
    pub provider: Option<String>,
    #[serde(default, deserialize_with = "double_option")]
    pub model: Option<Option<String>>,
    #[serde(default, deserialize_with = "double_option")]
    pub thinking_level: Option<Option<String>>,
    #[serde(default, deserialize_with = "double_option")]
    pub mcp_config: Option<Option<Value>>,
    pub system_prompt: Option<String>,
    pub max_concurrency: Option<u32>,
    /// idle / busy / offline / disabled
    pub status: Option<AgentStatus>,
    #[serde(default, deserialize_with = "double_option")]
    pub runtime_id: Option<Option<String>>,
}

pub async fn update_agent(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<PatchAgent>,
) -> Result<Json<Agent>, ApiError> {
    let id: AgentId = parse_id(&id, "智能体")?;
    let mut agent = st
        .team
        .store()
        .get_agent(id)?
        .ok_or_else(|| ApiError::not_found(format!("智能体 {id} 不存在")))?;
    if let Some(name) = req.name {
        agent.name = name;
    }
    if let Some(provider) = req.provider {
        agent.provider = provider;
    }
    if let Some(model) = req.model {
        agent.model = model.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    }
    if let Some(level) = req.thinking_level {
        agent.thinking_level = level.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    }
    if let Some(config) = req.mcp_config {
        agent.mcp_config = config;
    }
    if let Some(prompt) = req.system_prompt {
        agent.system_prompt = prompt;
    }
    if let Some(n) = req.max_concurrency {
        agent.max_concurrency = n.max(1);
    }
    if let Some(runtime_id) = req.runtime_id {
        agent.runtime_id = match runtime_id {
            Some(raw) => Some(parse_id::<RuntimeId>(&raw, "运行时")?),
            None => None,
        };
    }
    let agent = st.team.update_agent(agent)?;
    // 状态单独走：它有额外的副作用（复位与广播）
    if let Some(status) = req.status {
        return Ok(Json(st.team.set_agent_status(id, status)?));
    }
    Ok(Json(agent))
}

pub async fn delete_agent(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let id: AgentId = parse_id(&id, "智能体")?;
    st.team.delete_agent(id)?;
    Ok(StatusCode::NO_CONTENT)
}

// ---------------------------------------------------------------- 项目

#[derive(Debug, Deserialize)]
pub struct NewProject {
    pub name: String,
    pub key: String,
    #[serde(default)]
    pub description: String,
    pub repo_url: Option<String>,
    pub default_branch: Option<String>,
}

pub async fn create_project(
    State(st): State<AppState>,
    Json(req): Json<NewProject>,
) -> Result<(StatusCode, Json<Project>), ApiError> {
    let mut project = Project::new(st.team.workspace().id, req.name.trim(), req.key.trim());
    project.description = req.description;
    project.repo_url = req.repo_url;
    if let Some(branch) = req.default_branch {
        project.default_branch = branch;
    }
    let project = st.team.create_project(project)?;
    Ok((StatusCode::CREATED, Json(project)))
}

#[derive(Debug, Default, Deserialize)]
pub struct PatchProject {
    pub name: Option<String>,
    pub key: Option<String>,
    pub description: Option<String>,
    #[serde(default, deserialize_with = "double_option")]
    pub repo_url: Option<Option<String>>,
    pub default_branch: Option<String>,
}

pub async fn update_project(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<PatchProject>,
) -> Result<Json<Project>, ApiError> {
    let id: ProjectId = parse_id(&id, "项目")?;
    let mut project = st.team.project(id)?;
    if let Some(name) = req.name {
        project.name = name;
    }
    if let Some(key) = req.key {
        project.key = key;
    }
    if let Some(description) = req.description {
        project.description = description;
    }
    if let Some(repo_url) = req.repo_url {
        project.repo_url = match repo_url {
            Some(url) => {
                let url = url.trim();
                if url.is_empty() {
                    None
                } else {
                    Some(url.to_string())
                }
            }
            None => None,
        };
    }
    if let Some(branch) = req.default_branch {
        project.default_branch = branch;
    }
    Ok(Json(st.team.update_project(project)?))
}

pub async fn delete_project(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let id: ProjectId = parse_id(&id, "项目")?;
    st.team.delete_project(id)?;
    Ok(StatusCode::NO_CONTENT)
}

// ---------------------------------------------------------------- 标签

#[derive(Debug, Deserialize)]
pub struct NewLabel {
    pub name: String,
    #[serde(default = "default_color")]
    pub color: String,
}

fn default_color() -> String {
    "#8b8f96".to_string()
}

pub async fn create_label(
    State(st): State<AppState>,
    Json(req): Json<NewLabel>,
) -> Result<(StatusCode, Json<Label>), ApiError> {
    let name = non_empty_str(&req.name).ok_or_else(|| ApiError::bad_request("标签名不能为空"))?;
    let label = st.team.create_label(name, req.color)?;
    Ok((StatusCode::CREATED, Json(label)))
}

#[derive(Debug, Default, Deserialize)]
pub struct PatchLabel {
    pub name: Option<String>,
    pub color: Option<String>,
}

pub async fn update_label(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<PatchLabel>,
) -> Result<Json<Label>, ApiError> {
    let id: LabelId = parse_id(&id, "标签")?;
    let mut label = st
        .team
        .labels()?
        .into_iter()
        .find(|l| l.id == id)
        .ok_or_else(|| ApiError::not_found(format!("标签 {id} 不存在")))?;
    if let Some(name) = req.name {
        label.name = name;
    }
    if let Some(color) = req.color {
        label.color = color;
    }
    Ok(Json(st.team.update_label(label)?))
}

pub async fn delete_label(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let id: LabelId = parse_id(&id, "标签")?;
    st.team.delete_label(id)?;
    Ok(StatusCode::NO_CONTENT)
}

// ---------------------------------------------------------------- 技能

#[derive(Debug, Deserialize)]
pub struct NewSkill {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub body: String,
}

pub async fn create_skill(
    State(st): State<AppState>,
    Json(req): Json<NewSkill>,
) -> Result<(StatusCode, Json<Skill>), ApiError> {
    let body = non_empty_str(&req.body).ok_or_else(|| ApiError::bad_request("技能正文不能为空"))?;
    let mut skill = Skill::new(st.team.workspace().id, req.name.trim(), body);
    skill.description = req.description;
    let skill = st.team.create_skill(skill)?;
    Ok((StatusCode::CREATED, Json(skill)))
}

#[derive(Debug, Default, Deserialize)]
pub struct PatchSkill {
    pub name: Option<String>,
    pub description: Option<String>,
    pub body: Option<String>,
    #[serde(default, deserialize_with = "double_option")]
    pub enabled: Option<Option<bool>>,
}

pub async fn update_skill(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<PatchSkill>,
) -> Result<Json<Skill>, ApiError> {
    let id: SkillId = parse_id(&id, "技能")?;
    let mut skill = st
        .team
        .skills()?
        .into_iter()
        .find(|s| s.id == id)
        .ok_or_else(|| ApiError::not_found(format!("技能 {id} 不存在")))?;
    if let Some(name) = req.name {
        skill.name = name;
    }
    if let Some(description) = req.description {
        skill.description = description;
    }
    if let Some(body) = req.body {
        skill.body = body;
    }
    if let Some(enabled) = req.enabled {
        skill.enabled = enabled.unwrap_or(false);
    }
    Ok(Json(st.team.update_skill(skill)?))
}

pub async fn delete_skill(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let id: SkillId = parse_id(&id, "技能")?;
    st.team.delete_skill(id)?;
    Ok(StatusCode::NO_CONTENT)
}

/// POST /api/skills/sync：从服务端仓库的 `.teamai/skills/*.md` 导入/更新/清理技能。
pub async fn sync_skills(
    State(st): State<AppState>,
) -> Result<Json<teamai_service::SkillSyncReport>, ApiError> {
    Ok(Json(st.team.sync_repo_skills()?))
}

// ---------------------------------------------------------------- Autopilot

#[derive(Debug, Default, Deserialize)]
pub struct AutopilotQuery {
    /// 启用状态：true / false
    pub enabled: Option<String>,
    /// 触发方式：manual / cron / webhook / all
    pub trigger: Option<String>,
}

pub async fn list_autopilots(
    State(st): State<AppState>,
    Query(q): Query<AutopilotQuery>,
) -> Result<Json<Vec<Autopilot>>, ApiError> {
    let enabled = match q.enabled.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        None => None,
        Some(raw) => match raw.to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" | "enabled" | "启用" => Some(true),
            "false" | "0" | "no" | "disabled" | "停用" => Some(false),
            other => {
                return Err(ApiError::bad_request(format!(
                    "enabled 应为 true/false：{other}"
                )));
            }
        },
    };
    Ok(Json(
        st.team
            .autopilots_filtered(enabled, q.trigger.as_deref())?,
    ))
}

#[derive(Debug, Deserialize)]
pub struct NewAutopilot {
    pub name: String,
    pub prompt: String,
    /// manual / cron / webhook
    pub trigger: Option<TriggerKind>,
    pub cron_expr: Option<String>,
    pub project_id: Option<String>,
    pub agent_id: Option<String>,
    pub assignee: Option<String>,
    pub squad_id: Option<String>,
    pub webhook_secret: Option<String>,
}

pub async fn create_autopilot(
    State(st): State<AppState>,
    Json(req): Json<NewAutopilot>,
) -> Result<(StatusCode, Json<Autopilot>), ApiError> {
    let mut auto = Autopilot::new(
        st.team.workspace().id,
        req.name.trim(),
        req.prompt.trim(),
    );
    if let Some(trigger) = req.trigger {
        auto.trigger = trigger;
    }
    if let Some(expr) = req.cron_expr {
        auto.cron_expr = Some(expr);
    }
    if let Some(p) = non_empty(&req.project_id) {
        auto.project_id = Some(parse_id::<ProjectId>(p, "项目")?);
    }
    if let Some(a) = non_empty(&req.agent_id) {
        auto.agent_id = Some(parse_id::<AgentId>(a, "智能体")?);
    }
    if let Some(a) = non_empty(&req.assignee) {
        auto.assignee = Some(parse_id::<teamai_core::ids::MemberId>(a, "成员")?);
    }
    if let Some(s) = non_empty(&req.squad_id) {
        auto.squad_id = Some(parse_id::<teamai_core::ids::SquadId>(s, "小队")?);
    }
    if let Some(secret) = req.webhook_secret {
        auto.webhook_secret = Some(secret);
    }
    let auto = st.team.create_autopilot(auto)?;
    Ok((StatusCode::CREATED, Json(auto)))
}

#[derive(Debug, Default, Deserialize)]
pub struct PatchAutopilot {
    pub name: Option<String>,
    pub prompt: Option<String>,
    pub trigger: Option<TriggerKind>,
    pub cron_expr: Option<String>,
    pub project_id: Option<String>,
    pub agent_id: Option<String>,
    pub assignee: Option<String>,
    pub squad_id: Option<String>,
    pub webhook_secret: Option<String>,
    #[serde(default, deserialize_with = "double_option")]
    pub enabled: Option<Option<bool>>,
}

pub async fn update_autopilot(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<PatchAutopilot>,
) -> Result<Json<Autopilot>, ApiError> {
    let id: AutopilotId = parse_id(&id, "Autopilot")?;
    let mut auto = st
        .team
        .autopilots()?
        .into_iter()
        .find(|a| a.id == id)
        .ok_or_else(|| ApiError::not_found(format!("Autopilot {id} 不存在")))?;
    if let Some(name) = req.name {
        auto.name = name;
    }
    if let Some(prompt) = req.prompt {
        auto.prompt = prompt;
    }
    if let Some(trigger) = req.trigger {
        auto.trigger = trigger;
    }
    if let Some(expr) = req.cron_expr {
        auto.cron_expr = Some(expr);
    }
    if let Some(p) = req.project_id {
        auto.project_id = match non_empty_str(&p) {
            Some(raw) => Some(parse_id::<ProjectId>(raw, "项目")?),
            None => None,
        };
    }
    if let Some(a) = req.agent_id {
        auto.agent_id = match non_empty_str(&a) {
            Some(raw) => Some(parse_id::<AgentId>(raw, "智能体")?),
            None => None,
        };
    }
    if let Some(a) = req.assignee {
        auto.assignee = match non_empty_str(&a) {
            Some(raw) => Some(parse_id::<teamai_core::ids::MemberId>(raw, "成员")?),
            None => None,
        };
    }
    if let Some(s) = req.squad_id {
        auto.squad_id = match non_empty_str(&s) {
            Some(raw) => Some(parse_id::<teamai_core::ids::SquadId>(raw, "小队")?),
            None => None,
        };
    }
    if let Some(secret) = req.webhook_secret {
        auto.webhook_secret = match non_empty_str(&secret) {
            Some(raw) => Some(raw.to_string()),
            None => None,
        };
    }
    if let Some(enabled) = req.enabled {
        auto.enabled = enabled.unwrap_or(false);
    }
    Ok(Json(st.team.update_autopilot(auto)?))
}

/// 为 webhook 触发的 Autopilot 重新生成 webhook 密钥。
pub async fn rotate_autopilot_secret(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<teamai_core::automation::Autopilot>, ApiError> {
    let id: AutopilotId = parse_id(&id, "Autopilot")?;
    Ok(Json(st.team.rotate_autopilot_secret(id)?))
}

pub async fn delete_autopilot(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let id: AutopilotId = parse_id(&id, "Autopilot")?;
    st.team.delete_autopilot(id)?;
    Ok(StatusCode::NO_CONTENT)
}

/// 立刻触发一次 Autopilot。
pub async fn fire_autopilot(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let id: AutopilotId = parse_id(&id, "Autopilot")?;
    let issue = st.team.fire_autopilot(id)?;
    Ok(Json(json!({ "issue_id": issue })))
}

#[derive(Debug, Default, Deserialize)]
pub struct FireQuery {
    pub limit: Option<usize>,
}

pub async fn autopilot_fires(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<FireQuery>,
) -> Result<Json<Vec<AutopilotFire>>, ApiError> {
    let id: AutopilotId = parse_id(&id, "Autopilot")?;
    let limit = q.limit.unwrap_or(20);
    Ok(Json(st.team.autopilot_fires(id, limit)?))
}
