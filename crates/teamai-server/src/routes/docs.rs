//! 项目文档接口。
//!
//! 文档不产生任务动态，但会被拼进派发提示词，属于项目级长期上下文。
//! 路径挂在 `/api/projects/{id}/docs` 下，和项目配置使用同一套管理语义。

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde::Deserialize;
use teamai_core::doc::{DocComment, DocRevision};
use teamai_core::ids::{DocCommentId, DocId, ProjectId};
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
    /// 保存时基于哪个版本；不传则只按数据库当前版本保存。
    pub base_revision: Option<i64>,
    /// 写入历史时的版本说明。
    pub message: Option<String>,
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
    Ok(Json(st.team.update_project_doc_checked(
        doc,
        req.base_revision,
        req.message.as_deref(),
    )?))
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

pub async fn revisions(
    State(st): State<AppState>,
    Path((project_id, doc_id)): Path<(String, String)>,
) -> Result<Json<Vec<DocRevision>>, ApiError> {
    let project_id: ProjectId = parse_id(&project_id, "项目")?;
    let doc_id: DocId = parse_id(&doc_id, "项目文档")?;
    Ok(Json(st.team.doc_revisions(project_id, doc_id)?))
}

pub async fn restore(
    State(st): State<AppState>,
    Path((project_id, doc_id, revision)): Path<(String, String, i64)>,
) -> Result<Json<ProjectDoc>, ApiError> {
    let project_id: ProjectId = parse_id(&project_id, "项目")?;
    let doc_id: DocId = parse_id(&doc_id, "项目文档")?;
    Ok(Json(
        st.team
            .restore_project_doc_revision(project_id, doc_id, revision)?,
    ))
}

#[derive(Debug, Deserialize)]
pub struct NewDocComment {
    pub body: String,
    pub quote: Option<String>,
    pub parent_id: Option<String>,
}

pub async fn comments(
    State(st): State<AppState>,
    Path((project_id, doc_id)): Path<(String, String)>,
) -> Result<Json<Vec<DocComment>>, ApiError> {
    let project_id: ProjectId = parse_id(&project_id, "项目")?;
    let doc_id: DocId = parse_id(&doc_id, "项目文档")?;
    Ok(Json(st.team.doc_comments(project_id, doc_id)?))
}

pub async fn add_comment(
    State(st): State<AppState>,
    Path((project_id, doc_id)): Path<(String, String)>,
    Json(req): Json<NewDocComment>,
) -> Result<(StatusCode, Json<DocComment>), ApiError> {
    let project_id: ProjectId = parse_id(&project_id, "项目")?;
    let doc_id: DocId = parse_id(&doc_id, "项目文档")?;
    let parent_id = match req
        .parent_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
    {
        Some(raw) => Some(parse_id::<DocCommentId>(raw, "文档评论")?),
        None => None,
    };
    let comment = st.team.add_doc_comment(
        project_id,
        doc_id,
        req.body,
        req.quote.as_deref(),
        parent_id,
    )?;
    Ok((StatusCode::CREATED, Json(comment)))
}

#[derive(Debug, Default, Deserialize)]
pub struct PatchDocComment {
    pub body: Option<String>,
    pub resolved: Option<bool>,
}

pub async fn update_comment(
    State(st): State<AppState>,
    Path((project_id, doc_id, comment_id)): Path<(String, String, String)>,
    Json(req): Json<PatchDocComment>,
) -> Result<Json<DocComment>, ApiError> {
    let project_id: ProjectId = parse_id(&project_id, "项目")?;
    let doc_id: DocId = parse_id(&doc_id, "项目文档")?;
    let comment_id: DocCommentId = parse_id(&comment_id, "文档评论")?;
    let mut comment = st.team.doc_comment(project_id, doc_id, comment_id)?;
    if let Some(body) = req.body {
        comment = st.team.update_doc_comment(project_id, doc_id, comment_id, body)?;
    }
    if let Some(resolved) = req.resolved {
        comment = st
            .team
            .set_doc_comment_resolved(project_id, doc_id, comment_id, resolved)?;
    }
    Ok(Json(comment))
}

pub async fn delete_comment(
    State(st): State<AppState>,
    Path((project_id, doc_id, comment_id)): Path<(String, String, String)>,
) -> Result<StatusCode, ApiError> {
    let project_id: ProjectId = parse_id(&project_id, "项目")?;
    let doc_id: DocId = parse_id(&doc_id, "项目文档")?;
    let comment_id: DocCommentId = parse_id(&comment_id, "文档评论")?;
    st.team.delete_doc_comment(project_id, doc_id, comment_id)?;
    Ok(StatusCode::NO_CONTENT)
}
