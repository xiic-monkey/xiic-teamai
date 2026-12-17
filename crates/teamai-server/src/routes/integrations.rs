//! 代码托管集成、聊天渠道与任务 PR 回链接口。

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};
use teamai_core::ids::{ChannelId, IntegrationId, IssueId, PullRequestId};
use teamai_core::integration::{
    Channel, ChannelKind, Integration, IntegrationKind, PullRequest, PullRequestStatus,
};

use crate::error::{ApiError, parse_id};
use crate::routes::{double_option, non_empty, non_empty_str};
use crate::state::AppState;

fn default_config() -> Value {
    json!({})
}

// ---------------------------------------------------------------- 集成

pub async fn list_integrations(
    State(st): State<AppState>,
    Query(q): Query<IntegrationListQuery>,
) -> Result<Json<Vec<Integration>>, ApiError> {
    Ok(Json(
        st.team
            .integrations_filtered(parse_enabled_query(q.enabled.as_deref())?, q.kind.as_deref())?,
    ))
}

#[derive(Debug, Default, Deserialize)]
pub struct IntegrationListQuery {
    pub enabled: Option<String>,
    pub kind: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ChannelListQuery {
    pub enabled: Option<String>,
    pub kind: Option<String>,
}

fn parse_enabled_query(raw: Option<&str>) -> Result<Option<bool>, ApiError> {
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

#[derive(Debug, Deserialize)]
pub struct NewIntegration {
    pub name: String,
    pub kind: IntegrationKind,
    pub base_url: Option<String>,
    #[serde(default = "default_config")]
    pub config: Value,
    pub enabled: Option<bool>,
}

pub async fn create_integration(
    State(st): State<AppState>,
    Json(req): Json<NewIntegration>,
) -> Result<(StatusCode, Json<Integration>), ApiError> {
    let mut integration = Integration::new(st.team.workspace().id, req.kind, req.name.trim());
    integration.base_url = req.base_url;
    integration.config = req.config;
    if let Some(enabled) = req.enabled {
        integration.enabled = enabled;
    }
    let integration = st.team.create_integration(integration)?;
    Ok((StatusCode::CREATED, Json(integration)))
}

pub async fn get_integration(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Integration>, ApiError> {
    let id: IntegrationId = parse_id(&id, "集成")?;
    Ok(Json(st.team.integration(id)?))
}

#[derive(Debug, Default, Deserialize)]
pub struct PatchIntegration {
    pub name: Option<String>,
    pub kind: Option<IntegrationKind>,
    #[serde(default, deserialize_with = "double_option")]
    pub base_url: Option<Option<String>>,
    pub config: Option<Value>,
    pub enabled: Option<bool>,
}

pub async fn update_integration(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<PatchIntegration>,
) -> Result<Json<Integration>, ApiError> {
    let id: IntegrationId = parse_id(&id, "集成")?;
    let mut integration = st.team.integration(id)?;
    if let Some(name) = req.name {
        integration.name = name;
    }
    if let Some(kind) = req.kind {
        integration.kind = kind;
    }
    if let Some(base_url) = req.base_url {
        integration.base_url = base_url.and_then(|url| non_empty_str(&url).map(str::to_string));
    }
    if let Some(config) = req.config {
        integration.config = config;
    }
    if let Some(enabled) = req.enabled {
        integration.enabled = enabled;
    }
    Ok(Json(st.team.update_integration(integration)?))
}

pub async fn delete_integration(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let id: IntegrationId = parse_id(&id, "集成")?;
    st.team.delete_integration(id)?;
    Ok(StatusCode::NO_CONTENT)
}

// ---------------------------------------------------------------- 渠道

pub async fn list_channels(
    State(st): State<AppState>,
    Query(q): Query<ChannelListQuery>,
) -> Result<Json<Vec<Channel>>, ApiError> {
    Ok(Json(
        st.team
            .channels_filtered(parse_enabled_query(q.enabled.as_deref())?, q.kind.as_deref())?,
    ))
}

#[derive(Debug, Deserialize)]
pub struct NewChannel {
    pub name: String,
    pub kind: ChannelKind,
    pub room: Option<String>,
    #[serde(default = "default_config")]
    pub config: Value,
    pub enabled: Option<bool>,
}

pub async fn create_channel(
    State(st): State<AppState>,
    Json(req): Json<NewChannel>,
) -> Result<(StatusCode, Json<Channel>), ApiError> {
    let mut channel = Channel::new(st.team.workspace().id, req.kind, req.name.trim());
    channel.room = req.room;
    channel.config = req.config;
    if let Some(enabled) = req.enabled {
        channel.enabled = enabled;
    }
    let channel = st.team.create_channel(channel)?;
    Ok((StatusCode::CREATED, Json(channel)))
}

pub async fn get_channel(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Channel>, ApiError> {
    let id: ChannelId = parse_id(&id, "渠道")?;
    Ok(Json(st.team.channel(id)?))
}

#[derive(Debug, Default, Deserialize)]
pub struct PatchChannel {
    pub name: Option<String>,
    pub kind: Option<ChannelKind>,
    #[serde(default, deserialize_with = "double_option")]
    pub room: Option<Option<String>>,
    pub config: Option<Value>,
    pub enabled: Option<bool>,
}

pub async fn update_channel(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<PatchChannel>,
) -> Result<Json<Channel>, ApiError> {
    let id: ChannelId = parse_id(&id, "渠道")?;
    let mut channel = st.team.channel(id)?;
    if let Some(name) = req.name {
        channel.name = name;
    }
    if let Some(kind) = req.kind {
        channel.kind = kind;
    }
    if let Some(room) = req.room {
        channel.room = room.and_then(|room| non_empty_str(&room).map(str::to_string));
    }
    if let Some(config) = req.config {
        channel.config = config;
    }
    if let Some(enabled) = req.enabled {
        channel.enabled = enabled;
    }
    Ok(Json(st.team.update_channel(channel)?))
}

pub async fn delete_channel(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let id: ChannelId = parse_id(&id, "渠道")?;
    st.team.delete_channel(id)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize)]
pub struct NotifyChannel {
    pub text: String,
}

/// 手动向 Webhook 渠道发一条消息（管理员）。自动推送走同一条发送函数。
pub async fn notify_channel(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<NotifyChannel>,
) -> Result<Json<Value>, ApiError> {
    let id: ChannelId = parse_id(&id, "渠道")?;
    st.team.notify_channel(id, req.text).await?;
    Ok(Json(json!({ "sent": true })))
}

// ---------------------------------------------------------------- PR 回链

pub async fn list_pull_requests(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Vec<PullRequest>>, ApiError> {
    let issue_id: IssueId = parse_id(&id, "任务")?;
    Ok(Json(st.team.pull_requests(issue_id)?))
}

#[derive(Debug, Deserialize)]
pub struct NewPullRequest {
    pub provider: String,
    pub number: i64,
    pub url: String,
    pub integration_id: Option<String>,
    pub head: Option<String>,
    pub base: Option<String>,
    pub status: Option<PullRequestStatus>,
}

pub async fn link_pull_request(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<NewPullRequest>,
) -> Result<(StatusCode, Json<PullRequest>), ApiError> {
    let issue_id: IssueId = parse_id(&id, "任务")?;
    let integration_id = match non_empty(&req.integration_id) {
        Some(raw) => Some(parse_id::<IntegrationId>(raw, "集成")?),
        None => None,
    };
    let mut pr = PullRequest::new(issue_id, req.provider, req.number, req.url);
    pr.integration_id = integration_id;
    pr.head = req.head;
    pr.base = req.base;
    if let Some(status) = req.status {
        pr.status = status;
    }
    let pr = st.team.link_pull_request(pr)?;
    Ok((StatusCode::CREATED, Json(pr)))
}

#[derive(Debug, Deserialize)]
pub struct PatchPullRequest {
    pub status: PullRequestStatus,
}

pub async fn update_pull_request(
    State(st): State<AppState>,
    Path((issue_id, pr_id)): Path<(String, String)>,
    Json(req): Json<PatchPullRequest>,
) -> Result<Json<PullRequest>, ApiError> {
    let issue_id: IssueId = parse_id(&issue_id, "任务")?;
    let pr_id: PullRequestId = parse_id(&pr_id, "合并请求")?;
    Ok(Json(
        st.team
            .update_pull_request_status(issue_id, pr_id, req.status)?,
    ))
}

pub async fn unlink_pull_request(
    State(st): State<AppState>,
    Path((issue_id, pr_id)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    let issue_id: IssueId = parse_id(&issue_id, "任务")?;
    let pr_id: PullRequestId = parse_id(&pr_id, "合并请求")?;
    st.team.unlink_pull_request(issue_id, pr_id)?;
    Ok(StatusCode::NO_CONTENT)
}
