//! 聊天：会话列表、消息、以及「不建任务就把活派出去」。

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};
use teamai_core::automation::{ChatMessage, ChatThread};
use teamai_core::exec::Run;
use teamai_core::ids::{AgentId, ChatMessageId, ChatThreadId};
use teamai_core::wire::ServerToRuntime;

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
    pub title: Option<String>,
    /// 给了智能体就是 1:1 私聊；此时标题可省略。
    #[serde(default)]
    pub agent_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct RenameThread {
    pub title: String,
}

pub async fn create_thread(
    State(st): State<AppState>,
    Json(req): Json<NewThread>,
) -> Result<(StatusCode, Json<ChatThread>), ApiError> {
    let thread = if let Some(raw) = req.agent_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let agent_id: AgentId = parse_id(raw, "智能体")?;
        st.team
            .create_direct_thread(agent_id, req.title.as_deref(), None)?
    } else {
        let title = req
            .title
            .as_deref()
            .and_then(non_empty_str)
            .ok_or_else(|| ApiError::bad_request("会话标题不能为空"))?;
        st.team.create_thread(title)?
    };
    Ok((StatusCode::CREATED, Json(thread)))
}

pub async fn rename(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<RenameThread>,
) -> Result<Json<ChatThread>, ApiError> {
    let id: ChatThreadId = parse_id(&id, "会话")?;
    let title = non_empty_str(&req.title).ok_or_else(|| ApiError::bad_request("会话标题不能为空"))?;
    Ok(Json(st.team.rename_thread(id, title)?))
}

pub async fn active_run(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Option<Run>>, ApiError> {
    let id: ChatThreadId = parse_id(&id, "会话")?;
    Ok(Json(st.team.thread_active_run(id)?))
}

pub async fn stop(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let id: ChatThreadId = parse_id(&id, "会话")?;
    let stopped = match st.team.thread_active_run(id)? {
        Some(run) => {
            // 绑定了远程 runtime 的运行要把取消送到那台机器，和 `/runs/{id}/cancel` 一致。
            if let Some(runtime_id) = st.team.runtime_of_run(run.id)
                && st.hub.is_connected(runtime_id)
                && st
                    .hub
                    .send(runtime_id, ServerToRuntime::CancelRun { run_id: run.id })
            {
                true
            } else {
                st.team.cancel_run(run.id)
            }
        }
        None => false,
    };
    Ok(Json(json!({ "stopped": stopped })))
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
