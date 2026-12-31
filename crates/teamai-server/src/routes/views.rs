//! 保存视图接口。

use axum::Json;
use axum::Extension;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};
use teamai_core::ids::{IssueViewId, ProjectId};
use teamai_core::issue_view::{
    BuiltinIssueView, IssueView, IssueViewScopeType, IssueViewScopeVariant, IssueViewVisibility,
    builtin_issue_views,
};
use teamai_service::{Team, ViewHandle, ViewPatch};

use crate::auth::CurrentMember;
use crate::error::ApiError;
use crate::routes::{clamp_limit, double_option, non_empty};
use crate::state::AppState;

const BODY_MAX_BYTES: usize = 128 * 1024;
const LIST_LIMIT: usize = 500;

fn builtin_json(view: &BuiltinIssueView) -> Value {
    json!({
        "id": view.id,
        "name": view.name,
        "description": view.description,
        "scope_type": "workspace",
        "scope_id": null,
        "scope_variant": null,
        "visibility": "private",
        "definition_version": 1,
        "query": view.query,
        "display": view.display,
        "builtin": true,
    })
}

fn view_json(view: &IssueView) -> Value {
    let mut value = serde_json::to_value(view).unwrap_or_else(|_| json!({}));
    if let Some(object) = value.as_object_mut() {
        object.insert("builtin".into(), Value::Bool(false));
    }
    value
}

fn resolve_project(team: &Team, raw: &str) -> Result<ProjectId, ApiError> {
    let projects = team.projects()?;
    if let Ok(id) = raw.parse::<ProjectId>()
        && projects.iter().any(|project| project.id == id)
    {
        return Ok(id);
    }
    projects
        .into_iter()
        .find(|project| {
            project.key.eq_ignore_ascii_case(raw)
                || project.name.eq_ignore_ascii_case(raw)
                || project.id.to_string() == raw
        })
        .map(|project| project.id)
        .ok_or_else(|| ApiError::bad_request(format!("找不到项目：{raw}")))
}

#[derive(Debug, Default, Deserialize)]
pub struct ListViewsQuery {
    /// workspace / my / project / all（缺省 all）
    pub scope_type: Option<String>,
    pub scope_id: Option<String>,
}

pub async fn list(
    State(st): State<AppState>,
    Extension(actor): Extension<CurrentMember>,
    Query(q): Query<ListViewsQuery>,
) -> Result<Json<Value>, ApiError> {
    let scope_type = match non_empty(&q.scope_type) {
        None | Some("all") => None,
        Some(raw) => Some(
            raw.parse::<IssueViewScopeType>()
                .map_err(ApiError::bad_request)?,
        ),
    };
    let scope_id = match non_empty(&q.scope_id) {
        Some(raw) if scope_type == Some(IssueViewScopeType::Project) => {
            Some(resolve_project(&st.team, raw)?)
        }
        Some(_) => {
            return Err(ApiError::bad_request(
                "只有 scope_type=project 时才能传 scope_id",
            ));
        }
        None => None,
    };
    let mut views = st.team.list_views(&actor.0, scope_type, scope_id)?;
    views.truncate(LIST_LIMIT);
    let total = views.len();
    let builtins: Vec<Value> = builtin_issue_views()
        .iter()
        .map(builtin_json)
        .collect();
    Ok(Json(json!({
        "views": views.iter().map(view_json).collect::<Vec<_>>(),
        "builtins": builtins,
        "total": total,
    })))
}

#[derive(Debug, Deserialize)]
pub struct NewView {
    pub name: String,
    pub scope_type: String,
    #[serde(default)]
    pub scope_id: Option<String>,
    #[serde(default)]
    pub scope_variant: Option<String>,
    #[serde(default)]
    pub visibility: Option<String>,
    #[serde(default)]
    pub definition_version: Option<i32>,
    #[serde(default)]
    pub query: Option<Value>,
    #[serde(default)]
    pub display: Option<Value>,
}

pub async fn create(
    State(st): State<AppState>,
    Extension(actor): Extension<CurrentMember>,
    Json(req): Json<NewView>,
) -> Result<(StatusCode, Json<IssueView>), ApiError> {
    let scope_type = req
        .scope_type
        .parse::<IssueViewScopeType>()
        .map_err(ApiError::bad_request)?;
    let scope_id = match (scope_type, non_empty(&req.scope_id)) {
        (IssueViewScopeType::Project, Some(raw)) => Some(resolve_project(&st.team, raw)?),
        (IssueViewScopeType::Project, None) => {
            return Err(ApiError::bad_request("项目视图必须指定 scope_id"));
        }
        (_, Some(_)) => {
            return Err(ApiError::bad_request(
                "只有项目视图可以指定 scope_id",
            ));
        }
        (_, None) => None,
    };
    let scope_variant = match non_empty(&req.scope_variant) {
        Some(raw) => Some(
            raw.parse::<IssueViewScopeVariant>()
                .map_err(ApiError::bad_request)?,
        ),
        None => None,
    };
    let visibility = match non_empty(&req.visibility) {
        Some(raw) => raw
            .parse::<IssueViewVisibility>()
            .map_err(ApiError::bad_request)?,
        None => {
            // 与 Multica 一致：我的视图生来私有；其余默认私有。
            IssueViewVisibility::Private
        }
    };
    let query = req.query.unwrap_or_else(|| json!({}));
    let display = req.display.unwrap_or_else(|| json!({}));
    if !query.is_object() {
        return Err(ApiError::bad_request("query 必须是 JSON 对象"));
    }
    if !display.is_object() {
        return Err(ApiError::bad_request("display 必须是 JSON 对象"));
    }
    if serde_json::to_vec(&query).map(|v| v.len()).unwrap_or(0)
        + serde_json::to_vec(&display).map(|v| v.len()).unwrap_or(0)
        > BODY_MAX_BYTES
    {
        return Err(ApiError::bad_request("视图定义过大（query + display 超过 128KB）"));
    }
    let mut view = IssueView::new(
        st.team.workspace().id,
        actor.0.id,
        req.name,
        scope_type,
        scope_id,
    );
    view.scope_variant = scope_variant;
    view.visibility = visibility;
    if let Some(version) = req.definition_version {
        view.definition_version = version;
    }
    view.query = query;
    view.display = display;
    let created = st.team.create_view(&actor.0, view)?;
    Ok((StatusCode::CREATED, Json(created)))
}

pub async fn get(
    State(st): State<AppState>,
    Extension(actor): Extension<CurrentMember>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    match st.team.resolve_view(&actor.0, &id)? {
        ViewHandle::Saved(view) => Ok(Json(view_json(&view))),
        ViewHandle::Builtin(view) => Ok(Json(builtin_json(&view))),
    }
}

#[derive(Debug, Deserialize)]
pub struct PatchView {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default, deserialize_with = "double_option")]
    pub scope_variant: Option<Option<String>>,
    #[serde(default)]
    pub visibility: Option<String>,
    #[serde(default)]
    pub definition_version: Option<i32>,
    #[serde(default)]
    pub query: Option<Value>,
    #[serde(default)]
    pub display: Option<Value>,
    #[serde(default)]
    pub expected_revision: Option<i64>,
}

pub async fn update(
    State(st): State<AppState>,
    Extension(actor): Extension<CurrentMember>,
    Path(id): Path<String>,
    Json(req): Json<PatchView>,
) -> Result<Json<IssueView>, ApiError> {
    let view_id = id
        .parse::<IssueViewId>()
        .map_err(|_| ApiError::bad_request("视图编号无效"))?;
    let expected_revision = req
        .expected_revision
        .ok_or_else(|| ApiError::bad_request("PATCH 视图必须提供 expected_revision"))?;
    let scope_variant = match req.scope_variant {
        None => None,
        Some(None) => Some(None),
        Some(Some(raw)) => {
            if raw.trim().is_empty() {
                Some(None)
            } else {
                Some(Some(
                    raw.parse::<IssueViewScopeVariant>()
                        .map_err(ApiError::bad_request)?,
                ))
            }
        }
    };
    let visibility = match non_empty(&req.visibility) {
        Some(raw) => Some(raw.parse::<IssueViewVisibility>().map_err(ApiError::bad_request)?),
        None => None,
    };
    let patch = ViewPatch {
        name: req.name,
        scope_variant,
        visibility,
        definition_version: req.definition_version,
        query: req.query,
        display: req.display,
        expected_revision: Some(expected_revision),
    };
    let updated = st.team.update_view(&actor.0, view_id, patch)?;
    Ok(Json(updated))
}

pub async fn delete(
    State(st): State<AppState>,
    Extension(actor): Extension<CurrentMember>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let view_id = id
        .parse::<IssueViewId>()
        .map_err(|_| ApiError::bad_request("视图编号无效"))?;
    st.team.delete_view(&actor.0, view_id)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Default, Deserialize)]
pub struct ViewIssuesQuery {
    pub limit: Option<usize>,
    pub offset: Option<usize>,
}

pub async fn issues(
    State(st): State<AppState>,
    Extension(actor): Extension<CurrentMember>,
    Path(id): Path<String>,
    Query(q): Query<ViewIssuesQuery>,
) -> Result<Json<Value>, ApiError> {
    let handle = st.team.resolve_view(&actor.0, &id)?;
    let limit = q.limit.map(|n| clamp_limit(Some(n), 50, 500));
    let offset = q.offset.unwrap_or(0).min(100_000);
    let (total, issues) = st.team.view_issues(&actor.0, &id, limit, offset)?;
    let view = match handle {
        ViewHandle::Saved(view) => view_json(&view),
        ViewHandle::Builtin(view) => builtin_json(&view),
    };
    Ok(Json(json!({
        "view": view,
        "total": total,
        "issues": issues,
    })))
}
