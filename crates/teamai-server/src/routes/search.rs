//! 全局搜索：任务、项目文档与聊天消息。

use axum::Json;
use axum::extract::{Query, State};
use serde::Deserialize;

use crate::error::ApiError;
use crate::routes::clamp_limit;
use crate::state::AppState;

#[derive(Debug, Default, Deserialize)]
pub struct SearchQuery {
    pub q: Option<String>,
    pub query: Option<String>,
    /// 结果类型过滤：issues/docs/chat/comments/projects/agents/skills，可逗号分隔
    pub kind: Option<String>,
    pub limit: Option<usize>,
}

pub async fn search(
    State(st): State<AppState>,
    Query(q): Query<SearchQuery>,
) -> Result<Json<teamai_service::SearchResults>, ApiError> {
    let query = q.q.or(q.query).unwrap_or_default();
    if query.trim().is_empty() {
        return Err(ApiError::bad_request("需要 q 搜索关键词"));
    }
    let limit = clamp_limit(q.limit, 20, 100);
    Ok(Json(st.team.search_filtered(&query, limit, q.kind.as_deref())?))
}
