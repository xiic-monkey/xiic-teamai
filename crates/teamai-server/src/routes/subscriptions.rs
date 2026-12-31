//! 任务订阅：当前成员是否关注一条任务，以及全部订阅者。

use axum::Extension;
use axum::Json;
use axum::extract::{Path, State};
use serde_json::{Value, json};

use crate::auth::CurrentMember;
use crate::error::ApiError;
use crate::routes::issues::resolve_issue;
use crate::state::AppState;

pub async fn get(
    State(st): State<AppState>,
    Extension(actor): Extension<CurrentMember>,
    Path(raw): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let issue = resolve_issue(&st.team, &raw)?;
    let subscribed = st.team.is_issue_subscribed(&actor.0, issue)?;
    let subscribers = st.team.issue_subscribers(issue)?;
    Ok(Json(json!({
        "issue_id": issue.to_string(),
        "subscribed": subscribed,
        "subscribers": subscribers,
    })))
}

pub async fn subscribe(
    State(st): State<AppState>,
    Extension(actor): Extension<CurrentMember>,
    Path(raw): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let issue = resolve_issue(&st.team, &raw)?;
    let subscribed = st.team.subscribe_issue(&actor.0, issue)?;
    let subscribers = st.team.issue_subscribers(issue)?;
    Ok(Json(json!({
        "issue_id": issue.to_string(),
        "subscribed": subscribed,
        "subscribers": subscribers,
    })))
}

pub async fn unsubscribe(
    State(st): State<AppState>,
    Extension(actor): Extension<CurrentMember>,
    Path(raw): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let issue = resolve_issue(&st.team, &raw)?;
    let subscribed = st.team.unsubscribe_issue(&actor.0, issue)?;
    let subscribers = st.team.issue_subscribers(issue)?;
    Ok(Json(json!({
        "issue_id": issue.to_string(),
        "subscribed": subscribed,
        "subscribers": subscribers,
    })))
}
