//! 人类成员与邀请接口。
//!
//! Agent 成员由智能体接口维护；这里只管人能做的增改删、发邀请、接受与撤销。

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Deserialize;
use teamai_core::ids::{InvitationId, MemberId};
use teamai_core::org::{Invitation, Member, Role};

use crate::error::{ApiError, parse_id};
use crate::routes::double_option;
use crate::state::AppState;

#[derive(Debug, Deserialize)]
pub struct NewMember {
    pub name: String,
    pub email: Option<String>,
    pub role: Option<Role>,
}

pub async fn create(
    State(st): State<AppState>,
    Json(req): Json<NewMember>,
) -> Result<(StatusCode, Json<Member>), ApiError> {
    let member = st
        .team
        .create_member(req.name, req.email, req.role.unwrap_or(Role::Member))?;
    Ok((StatusCode::CREATED, Json(member)))
}

pub async fn get(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Member>, ApiError> {
    let id: MemberId = parse_id(&id, "成员")?;
    Ok(Json(st.team.member(id)?))
}

#[derive(Debug, Default, Deserialize)]
pub struct PatchMember {
    pub name: Option<String>,
    #[serde(default, deserialize_with = "double_option")]
    pub email: Option<Option<String>>,
    pub role: Option<Role>,
}

pub async fn update(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<PatchMember>,
) -> Result<Json<Member>, ApiError> {
    let id: MemberId = parse_id(&id, "成员")?;
    let mut member = st.team.member(id)?;
    if let Some(name) = req.name {
        member.name = name;
    }
    if let Some(email) = req.email {
        member.email = email.filter(|e| !e.trim().is_empty());
    }
    if let Some(role) = req.role {
        member.role = role;
    }
    Ok(Json(st.team.update_member(member)?))
}

pub async fn delete(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let id: MemberId = parse_id(&id, "成员")?;
    st.team.delete_member(id)?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn list_invitations(
    State(st): State<AppState>,
) -> Result<Json<Vec<Invitation>>, ApiError> {
    Ok(Json(st.team.invitations()?))
}

#[derive(Debug, Deserialize)]
pub struct NewInvitation {
    pub email: String,
    pub role: Option<Role>,
}

pub async fn create_invitation(
    State(st): State<AppState>,
    Json(req): Json<NewInvitation>,
) -> Result<(StatusCode, Json<Invitation>), ApiError> {
    let invitation = st.team.invite(req.email, req.role.unwrap_or(Role::Member))?;
    Ok((StatusCode::CREATED, Json(invitation)))
}

#[derive(Debug, Deserialize)]
pub struct AcceptInvitation {
    pub name: String,
}

pub async fn accept_invitation(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<AcceptInvitation>,
) -> Result<(StatusCode, Json<Member>), ApiError> {
    let id: InvitationId = parse_id(&id, "邀请")?;
    let member = st.team.accept_invitation(id, req.name)?;
    Ok((StatusCode::CREATED, Json(member)))
}

pub async fn revoke_invitation(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Invitation>, ApiError> {
    let id: InvitationId = parse_id(&id, "邀请")?;
    Ok(Json(st.team.revoke_invitation(id)?))
}
