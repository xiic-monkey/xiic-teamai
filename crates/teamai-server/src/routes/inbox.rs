//! 收件箱与用量。

use axum::Extension;
use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};
use teamai_core::collab::{InboxItem, InboxKind};
use teamai_core::ids::InboxItemId;
use teamai_core::usage::Usage;

use crate::auth::CurrentMember;
use crate::error::{ApiError, parse_id};
use crate::routes::{clamp_limit, flag, non_empty};
use crate::state::AppState;

#[derive(Debug, Default, Deserialize)]
pub struct InboxQuery {
    pub unread_only: Option<String>,
    /// 通知类型：assigned / mentioned / review_requested / run_finished / permission_needed / autopilot_fired / overdue；可逗号分隔多个
    pub kind: Option<String>,
    pub limit: Option<usize>,
}

pub async fn list(
    State(st): State<AppState>,
    Extension(actor): Extension<CurrentMember>,
    Query(q): Query<InboxQuery>,
) -> Result<Json<Vec<InboxItem>>, ApiError> {
    let limit = clamp_limit(q.limit, 50, 500);
    Ok(Json(st.team.inbox_filtered_kinds_for(
        &actor.0,
        flag(q.unread_only.as_deref()),
        non_empty(&q.kind),
        limit,
    )?))
}

pub async fn unread_count(
    State(st): State<AppState>,
    Extension(actor): Extension<CurrentMember>,
    Query(q): Query<InboxQuery>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(json!({
        "count": st.team.unread_count_filtered_for(&actor.0, non_empty(&q.kind))?
    })))
}

pub async fn read(
    State(st): State<AppState>,
    Extension(actor): Extension<CurrentMember>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let id: InboxItemId = parse_id(&id, "收件箱条目")?;
    st.team.mark_inbox_read_for(&actor.0, id)?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn unread(
    State(st): State<AppState>,
    Extension(actor): Extension<CurrentMember>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let id: InboxItemId = parse_id(&id, "收件箱条目")?;
    st.team.mark_inbox_unread_for(&actor.0, id)?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn delete(
    State(st): State<AppState>,
    Extension(actor): Extension<CurrentMember>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let id: InboxItemId = parse_id(&id, "收件箱条目")?;
    st.team.delete_inbox_for(&actor.0, id)?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn read_all(
    State(st): State<AppState>,
    Extension(actor): Extension<CurrentMember>,
    Query(q): Query<InboxQuery>,
) -> Result<Json<Value>, ApiError> {
    let marked = match non_empty(&q.kind) {
        Some(raw) => {
            let mut kinds = Vec::new();
            for part in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                let kind = InboxKind::parse(part)
                    .ok_or_else(|| ApiError::bad_request(format!("未知通知类型：{part}")))?;
                if !kinds.contains(&kind) {
                    kinds.push(kind);
                }
            }
            st.team.mark_inbox_kinds_read_for(&actor.0, &kinds)?
        }
        None => st.team.mark_all_inbox_read_for(&actor.0)?,
    };
    Ok(Json(json!({ "marked": marked })))
}

pub async fn clear_read(
    State(st): State<AppState>,
    Extension(actor): Extension<CurrentMember>,
) -> Result<Json<Value>, ApiError> {
    let removed = st.team.clear_read_inbox_for(&actor.0)?;
    Ok(Json(json!({ "removed": removed })))
}

pub async fn usage(State(st): State<AppState>) -> Result<Json<Usage>, ApiError> {
    Ok(Json(st.team.usage_total()?))
}
