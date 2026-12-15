//! 小队：列表、详情、新建、修改、删除、成员增删。

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};
use teamai_core::ids::{MemberId, SquadId};
use teamai_core::org::Squad;

use crate::error::{ApiError, parse_id};
use crate::routes::{double_option, non_empty, non_empty_str};
use crate::state::AppState;

pub async fn list(State(st): State<AppState>) -> Result<Json<Vec<Squad>>, ApiError> {
    Ok(Json(st.team.squads()?))
}

pub async fn get(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Squad>, ApiError> {
    let id: SquadId = parse_id(&id, "小队")?;
    Ok(Json(st.team.squad(id)?))
}

#[derive(Debug, Deserialize)]
pub struct NewSquad {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub leader_id: Option<String>,
}

pub async fn create(
    State(st): State<AppState>,
    Json(req): Json<NewSquad>,
) -> Result<(StatusCode, Json<Squad>), ApiError> {
    let mut squad = Squad::new(st.team.workspace().id, req.name.trim());
    squad.description = req.description;
    if let Some(leader) = non_empty(&req.leader_id) {
        squad.leader_id = Some(parse_id::<MemberId>(leader, "成员")?);
    }
    let squad = st.team.create_squad(squad)?;
    Ok((StatusCode::CREATED, Json(squad)))
}

#[derive(Debug, Default, Deserialize)]
pub struct PatchSquad {
    pub name: Option<String>,
    pub description: Option<String>,
    #[serde(default, deserialize_with = "double_option")]
    pub leader_id: Option<Option<String>>,
}

pub async fn update(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<PatchSquad>,
) -> Result<Json<Squad>, ApiError> {
    let id: SquadId = parse_id(&id, "小队")?;
    let team = &st.team;
    let mut squad = team.squad(id)?;
    if let Some(name) = req.name {
        squad.name = name;
    }
    if let Some(description) = req.description {
        squad.description = description;
    }
    if let Some(leader) = req.leader_id {
        squad.leader_id = match leader.as_deref().and_then(non_empty_str) {
            Some(raw) => Some(parse_id::<MemberId>(raw, "成员")?),
            None => None,
        };
    }
    Ok(Json(team.update_squad(squad)?))
}

pub async fn delete(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let id: SquadId = parse_id(&id, "小队")?;
    st.team.delete_squad(id)?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn members(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Vec<MemberId>>, ApiError> {
    let id: SquadId = parse_id(&id, "小队")?;
    Ok(Json(st.team.squad_members(id)?))
}

/// 成员在哪些小队里。
pub async fn member_squads(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Vec<SquadId>>, ApiError> {
    let id: MemberId = parse_id(&id, "成员")?;
    Ok(Json(st.team.squads_of_member(id)?))
}

#[derive(Debug, Deserialize)]
pub struct AddMember {
    pub member_id: String,
}

pub async fn add_member(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<AddMember>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let id: SquadId = parse_id(&id, "小队")?;
    let raw = non_empty_str(&req.member_id).ok_or_else(|| ApiError::bad_request("缺少 member_id"))?;
    let member: MemberId = parse_id(raw, "成员")?;
    st.team.add_squad_member(id, member)?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "squad_id": id, "member_id": member })),
    ))
}

pub async fn remove_member(
    State(st): State<AppState>,
    Path((id, member)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let id: SquadId = parse_id(&id, "小队")?;
    let member: MemberId = parse_id(&member, "成员")?;
    st.team.remove_squad_member(id, member)?;
    Ok(Json(json!({ "squad_id": id, "member_id": member })))
}
