//! 批量编辑任务与撤销。

use axum::Json;
use axum::Extension;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};
use teamai_core::ids::BatchId;
use teamai_core::issue::IssuePriority;
use teamai_core::issue_batch::IssueBatch;
use teamai_service::{BatchIssuePatch, Team};

use crate::auth::CurrentMember;
use crate::error::{ApiError, parse_id};
use crate::routes::issues::{
    double_option_stage, resolve_issue, resolve_label, resolve_member, resolve_project,
    resolve_squad, resolve_state,
};
use crate::routes::{clamp_limit, double_option, non_empty, non_empty_str};
use crate::state::AppState;

#[derive(Debug, Default, Deserialize)]
pub struct BatchUpdateRequest {
    /// 任务编号、任务 id 或 KEY；也接受 `#1` / `1`。
    #[serde(default)]
    pub issue_ids: Vec<String>,
    pub state_id: Option<String>,
    pub priority: Option<IssuePriority>,
    #[serde(default, deserialize_with = "double_option")]
    pub assignee: Option<Option<String>>,
    #[serde(default, deserialize_with = "double_option")]
    pub project_id: Option<Option<String>>,
    #[serde(default, deserialize_with = "double_option")]
    pub squad_id: Option<Option<String>>,
    #[serde(default, deserialize_with = "double_option_stage")]
    pub stage: Option<Option<i32>>,
    #[serde(default)]
    pub add_labels: Vec<String>,
    #[serde(default)]
    pub remove_labels: Vec<String>,
}

fn resolve_clearable<T>(
    value: Option<String>,
    none_words: &[&str],
    resolve: impl FnOnce(&str) -> Result<T, ApiError>,
) -> Result<Option<T>, ApiError> {
    let Some(raw) = value.as_deref().and_then(non_empty_str) else {
        return Ok(None);
    };
    let lower = raw.to_ascii_lowercase();
    if none_words.contains(&lower.as_str()) {
        return Ok(None);
    }
    resolve(raw).map(Some)
}

pub async fn batch_update(
    State(st): State<AppState>,
    Extension(actor): Extension<CurrentMember>,
    Json(req): Json<BatchUpdateRequest>,
) -> Result<(StatusCode, Json<IssueBatch>), ApiError> {
    let team: &Team = &st.team;
    let mut ids = Vec::with_capacity(req.issue_ids.len());
    for raw in &req.issue_ids {
        if let Some(raw) = non_empty_str(raw) {
            ids.push(resolve_issue(team, raw)?);
        }
    }
    let mut patch = BatchIssuePatch::default();
    if let Some(raw) = non_empty(&req.state_id) {
        patch.state_id = Some(resolve_state(team, raw)?);
    }
    patch.priority = req.priority;
    if let Some(assignee) = req.assignee {
        patch.assignee = Some(resolve_clearable(
            assignee,
            &["none", "-", "unassigned"],
            |raw| resolve_member(team, raw),
        )?);
    }
    if let Some(project) = req.project_id {
        patch.project_id = Some(resolve_clearable(
            project,
            &["none", "-", "0", "null"],
            |raw| resolve_project(team, raw),
        )?);
    }
    if let Some(squad) = req.squad_id {
        patch.squad_id = Some(resolve_clearable(
            squad,
            &["none", "-", "0", "null"],
            |raw| resolve_squad(team, raw),
        )?);
    }
    if let Some(stage) = req.stage {
        patch.stage = Some(stage);
    }
    for raw in &req.add_labels {
        for part in raw.split(',').map(str::trim).filter(|part| !part.is_empty()) {
            patch.add_labels.push(resolve_label(team, part)?);
        }
    }
    for raw in &req.remove_labels {
        for part in raw.split(',').map(str::trim).filter(|part| !part.is_empty()) {
            patch.remove_labels.push(resolve_label(team, part)?);
        }
    }
    let batch = team.batch_update_issues(&actor.0, &ids, &patch)?;
    Ok((StatusCode::CREATED, Json(batch)))
}

#[derive(Debug, Default, Deserialize)]
pub struct BatchListQuery {
    pub limit: Option<usize>,
}

pub async fn list(
    State(st): State<AppState>,
    Extension(actor): Extension<CurrentMember>,
    Query(q): Query<BatchListQuery>,
) -> Result<Json<Value>, ApiError> {
    let limit = clamp_limit(q.limit, 20, 200);
    let batches = st.team.issue_batches(&actor.0, limit)?;
    let total = batches.len();
    Ok(Json(json!({
        "batches": batches,
        "total": total,
    })))
}

pub async fn latest(
    State(st): State<AppState>,
    Extension(actor): Extension<CurrentMember>,
) -> Result<Json<Option<IssueBatch>>, ApiError> {
    Ok(Json(st.team.latest_issue_batch(&actor.0)?))
}

pub async fn undo(
    State(st): State<AppState>,
    Extension(actor): Extension<CurrentMember>,
    Path(id): Path<String>,
) -> Result<Json<IssueBatch>, ApiError> {
    let id: BatchId = parse_id(&id, "批量编辑记录")?;
    let batch = st.team.undo_issue_batch(&actor.0, id)?;
    Ok(Json(batch))
}
