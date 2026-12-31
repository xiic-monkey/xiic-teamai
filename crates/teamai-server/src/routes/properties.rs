//! 自定义属性定义与任务属性值接口。

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};
use teamai_core::ids::{IssueId, IssuePropertyId};
use teamai_core::issue::Issue;
use teamai_core::property::{IssueProperty, PropertyConfig, PropertyType};
use teamai_service::Team;

use crate::error::{ApiError, parse_id};
use crate::routes::flag;
use crate::state::AppState;

fn resolve_property(team: &Team, raw: &str) -> Result<IssueProperty, ApiError> {
    if let Ok(id) = raw.parse::<IssuePropertyId>()
        && let Ok(prop) = team.property(id)
    {
        return Ok(prop);
    }
    team.property_by_ref(raw)
        .map_err(|_| ApiError::not_found(format!("找不到自定义属性：{raw}")))
}

#[derive(Debug, Default, Deserialize)]
pub struct ListPropertiesQuery {
    pub include_archived: Option<String>,
    pub include_usage: Option<String>,
}

pub async fn list(
    State(st): State<AppState>,
    Query(q): Query<ListPropertiesQuery>,
) -> Result<Json<Value>, ApiError> {
    let include_archived = flag(q.include_archived.as_deref());
    let include_usage = !matches!(
        q.include_usage.as_deref().map(str::trim),
        Some("false" | "0" | "no")
    );
    let mut props = st.team.properties(include_archived)?;
    if !include_usage {
        for prop in &mut props {
            prop.usage_count = 0;
        }
    }
    let total = props.len();
    Ok(Json(json!({ "properties": props, "total": total })))
}

pub async fn get(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<IssueProperty>, ApiError> {
    Ok(Json(resolve_property(&st.team, &id)?))
}

#[derive(Debug, Deserialize)]
pub struct NewProperty {
    pub name: String,
    #[serde(rename = "type")]
    pub property_type: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub icon: String,
    #[serde(default)]
    pub config: PropertyConfig,
}

pub async fn create(
    State(st): State<AppState>,
    Json(req): Json<NewProperty>,
) -> Result<(StatusCode, Json<IssueProperty>), ApiError> {
    let property_type: PropertyType = req
        .property_type
        .parse()
        .map_err(ApiError::bad_request)?;
    let mut prop = IssueProperty::new(st.team.workspace().id, req.name, property_type);
    prop.description = req.description;
    prop.icon = req.icon;
    prop.config = req.config;
    let prop = st.team.create_property(prop)?;
    Ok((StatusCode::CREATED, Json(prop)))
}

#[derive(Debug, Deserialize)]
pub struct PatchProperty {
    pub name: Option<String>,
    pub description: Option<String>,
    pub icon: Option<String>,
    pub config: Option<PropertyConfig>,
    pub archived: Option<bool>,
}

pub async fn update(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<PatchProperty>,
) -> Result<Json<IssueProperty>, ApiError> {
    let mut prop = resolve_property(&st.team, &id)?;
    if let Some(name) = req.name {
        prop.name = name;
    }
    if let Some(description) = req.description {
        prop.description = description;
    }
    if let Some(icon) = req.icon {
        prop.icon = icon;
    }
    if let Some(mut config) = req.config {
        // 选项按名字保留原编号，方便 HTTP 客户端只传名字/颜色。
        for opt in &mut config.options {
            if opt.id.trim().is_empty()
                && let Some(old) = prop.config.option(&opt.name)
            {
                opt.id = old.id.clone();
            }
        }
        prop.config = config;
    }
    let mut updated = st.team.update_property(prop)?;
    if let Some(archived) = req.archived {
        updated = st.team.set_property_archived(updated.id, archived)?;
    }
    Ok(Json(updated))
}

#[derive(Debug, Deserialize)]
pub struct SetValue {
    pub value: Value,
}

pub async fn set_issue_value(
    State(st): State<AppState>,
    Path((issue, property)): Path<(String, String)>,
    Json(req): Json<SetValue>,
) -> Result<Json<Issue>, ApiError> {
    let issue_id: IssueId = parse_id(&issue, "任务")?;
    let prop = resolve_property(&st.team, &property)?;
    Ok(Json(
        st.team.set_issue_property(issue_id, prop.id, req.value)?,
    ))
}

pub async fn clear_issue_value(
    State(st): State<AppState>,
    Path((issue, property)): Path<(String, String)>,
) -> Result<Json<Issue>, ApiError> {
    let issue_id: IssueId = parse_id(&issue, "任务")?;
    let prop = resolve_property(&st.team, &property)?;
    Ok(Json(st.team.clear_issue_property(issue_id, prop.id)?))
}
