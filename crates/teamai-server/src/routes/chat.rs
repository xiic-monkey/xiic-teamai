//! 聊天：会话列表、消息、以及「不建任务就把活派出去」。

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};
use teamai_core::automation::{ChatMessage, ChatThread};
use teamai_core::ids::{AgentId, ChatMessageId, ChatThreadId};

use crate::error::{ApiError, parse_id};
use crate::routes::{clamp_limit, non_empty_str};
use crate::state::AppState;

pub async fn threads(State(st): State<AppState>) -> Result<Json<Vec<ChatThread>>, ApiError> {
    Ok(Json(st.team.threads()?))
}

pub async fn thread(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<ChatThread>, ApiError> {
    let id: ChatThreadId = parse_id(&id, "会话")?;
    Ok(Json(st.team.thread(id)?))
}

#[derive(Debug, Default, Deserialize)]
pub struct MessageQuery {
    pub limit: Option<usize>,
}

pub async fn messages(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<MessageQuery>,
) -> Result<Json<Vec<ChatMessage>>, ApiError> {
    let id: ChatThreadId = parse_id(&id, "会话")?;
    let limit = clamp_limit(q.limit, 200, 2000);
    Ok(Json(st.team.messages(id, limit)?))
}

#[derive(Debug, Deserialize)]
pub struct NewThread {
    pub title: String,
}

pub async fn create_thread(
    State(st): State<AppState>,
    Json(req): Json<NewThread>,
) -> Result<(StatusCode, Json<ChatThread>), ApiError> {
    let title = non_empty_str(&req.title).ok_or_else(|| ApiError::bad_request("会话标题不能为空"))?;
    let thread = st.team.create_thread(title)?;
    Ok((StatusCode::CREATED, Json(thread)))
}

pub async fn rename(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<NewThread>,
) -> Result<Json<ChatThread>, ApiError> {
    let id: ChatThreadId = parse_id(&id, "会话")?;
    let title = non_empty_str(&req.title).ok_or_else(|| ApiError::bad_request("会话标题不能为空"))?;
    Ok(Json(st.team.rename_thread(id, title)?))
}

pub async fn delete(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let id: ChatThreadId = parse_id(&id, "会话")?;
    st.team.delete_thread(id)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize)]
pub struct NewMessage {
    pub body: String,
}

pub async fn send(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<NewMessage>,
) -> Result<(StatusCode, Json<ChatMessage>), ApiError> {
    let id: ChatThreadId = parse_id(&id, "会话")?;
    let message = st.team.send_message(id, req.body)?;
    Ok((StatusCode::CREATED, Json(message)))
}

#[derive(Debug, Deserialize)]
pub struct DispatchReq {
    pub message_id: String,
    pub agent_id: String,
}

pub async fn dispatch(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<DispatchReq>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let thread: ChatThreadId = parse_id(&id, "会话")?;
    let message: ChatMessageId = parse_id(&req.message_id, "消息")?;
    let agent: AgentId = parse_id(&req.agent_id, "智能体")?;
    let (issue, run) = st.team.dispatch_from_chat(thread, message, agent)?;
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({
            "issue_id": issue,
            "run_id": run,
        })),
    ))
}
