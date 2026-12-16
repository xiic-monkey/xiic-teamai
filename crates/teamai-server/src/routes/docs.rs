//! 项目文档接口。
//!
//! 文档不产生任务动态，但会被拼进派发提示词，属于项目级长期上下文。
//! 路径挂在 `/api/projects/{id}/docs` 下，和项目配置使用同一套管理语义。

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde::Deserialize;
use teamai_core::ids::{DocId, ProjectId};
use teamai_core::project::ProjectDoc;

use crate::error::{ApiError, parse_id};
use crate::routes::non_empty_str;
use crate::state::AppState;

#[derive(Debug, Deserialize)]
pub struct NewDoc {
    pub title: String,
    pub body: String,
}

#[derive(Debug, Default, Deserialize)]
pub struct DocsQuery {
    /// 来源过滤：local / repo / all
    pub source: Option<String>,
}

pub async fn list(
    State(st): State<AppState>,
    Path(project_id): Path<String>,
    Query(q): Query<DocsQuery>,
) -> Result<Json<Vec<ProjectDoc>>, ApiError> {
    let project_id: ProjectId = parse_id(&project_id, "项目")?;
    Ok(Json(
        st.team
            .project_docs_filtered(project_id, q.source.as_deref())?,
    ))
}

pub async fn get(
    State(st): State<AppState>,
    Path((project_id, doc_id)): Path<(String, String)>,
) -> Result<Json<ProjectDoc>, ApiError> {
    let project_id: ProjectId = parse_id(&project_id, "项目")?;
    let doc_id: DocId = parse_id(&doc_id, "项目文档")?;
    Ok(Json(st.team.project_doc(project_id, doc_id)?))
}

pub async fn create(
    State(st): State<AppState>,
    Path(project_id): Path<String>,
    Json(req): Json<NewDoc>,
) -> Result<(StatusCode, Json<ProjectDoc>), ApiError> {
    let project_id: ProjectId = parse_id(&project_id, "项目")?;
    let title = non_empty_str(&req.title).ok_or_else(|| ApiError::bad_request("文档标题不能为空"))?;
    let doc = ProjectDoc::new(project_id, title, req.body);
    let doc = st.team.create_project_doc(doc)?;
    Ok((StatusCode::CREATED, Json(doc)))
}

/// POST /api/projects/{id}/docs/sync：从 .teamai/docs/*.md 同步项目文档。
pub async fn sync(
    State(st): State<AppState>,
    Path(project_id): Path<String>,
) -> Result<Json<teamai_service::ProjectDocSyncReport>, ApiError> {
    let project_id: ProjectId = parse_id(&project_id, "项目")?;
    Ok(Json(st.team.sync_repo_project_docs(project_id)?))
}

#[derive(Debug, Default, Deserialize)]
pub struct PatchDoc {
    pub title: Option<String>,
    pub body: Option<String>,
}

pub async fn update(
    State(st): State<AppState>,
    Path((project_id, doc_id)): Path<(String, String)>,
    Json(req): Json<PatchDoc>,
) -> Result<Json<ProjectDoc>, ApiError> {
    let project_id: ProjectId = parse_id(&project_id, "项目")?;
    let doc_id: DocId = parse_id(&doc_id, "项目文档")?;
    let mut doc = st.team.project_doc(project_id, doc_id)?;
    if let Some(title) = req.title {
        doc.title = title;
    }
    if let Some(body) = req.body {
        doc.body = body;
    }
    Ok(Json(st.team.update_project_doc(doc)?))
}

pub async fn delete(
    State(st): State<AppState>,
    Path((project_id, doc_id)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    let project_id: ProjectId = parse_id(&project_id, "项目")?;
    let doc_id: DocId = parse_id(&doc_id, "项目文档")?;
    st.team.delete_project_doc(project_id, doc_id)?;
    Ok(StatusCode::NO_CONTENT)
}
