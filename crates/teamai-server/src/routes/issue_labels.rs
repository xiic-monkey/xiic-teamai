//! 任务标签的挂载 / 移除接口。

use axum::Json;
use axum::extract::{Path, State};
use teamai_core::ids::{IssueId, LabelId};
use teamai_core::issue::Issue;

use crate::error::{ApiError, parse_id};
use crate::state::AppState;

pub async fn add(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<serde_json::Value>,
) -> Result<Json<Issue>, ApiError> {
    let issue_id: IssueId = parse_id(&id, "任务")?;
    let raw = req
        .get("label")
        .and_then(|v| v.as_str())
        .ok_or_else(|| ApiError::bad_request("需要 label（标签编号）"))?;
    let label_id: LabelId = parse_id(raw, "标签")?;
    Ok(Json(st.team.add_label(issue_id, label_id)?))
}

pub async fn remove(
    State(st): State<AppState>,
    Path((id, label)): Path<(String, String)>,
) -> Result<Json<Issue>, ApiError> {
    let issue_id: IssueId = parse_id(&id, "任务")?;
    let label_id: LabelId = parse_id(&label, "标签")?;
    Ok(Json(st.team.remove_label(issue_id, label_id)?))
}
