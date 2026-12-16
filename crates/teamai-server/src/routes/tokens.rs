//! 成员访问令牌接口（仅 owner/admin）。

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use teamai_core::ids::{MemberId, TokenId};
use teamai_core::org::MemberToken;

use crate::error::{ApiError, parse_id};
use crate::state::AppState;

pub async fn list(State(st): State<AppState>) -> Result<Json<Vec<MemberToken>>, ApiError> {
    Ok(Json(st.team.member_tokens()?))
}

#[derive(Debug, Deserialize)]
pub struct NewToken {
    pub member_id: String,
    pub name: String,
}

#[derive(Debug, Serialize)]
pub struct IssuedToken {
    #[serde(flatten)]
    pub info: MemberToken,
    /// 明文令牌只在这里返回一次。
    pub token: String,
}

pub async fn create(
    State(st): State<AppState>,
    Json(req): Json<NewToken>,
) -> Result<(StatusCode, Json<IssuedToken>), ApiError> {
    let member_id: MemberId = parse_id(&req.member_id, "成员")?;
    let (info, token) = st.team.create_member_token(member_id, req.name)?;
    Ok((StatusCode::CREATED, Json(IssuedToken { info, token })))
}

pub async fn delete(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let id: TokenId = parse_id(&id, "令牌")?;
    st.team.revoke_member_token(id)?;
    Ok(StatusCode::NO_CONTENT)
}
