//! 外部系统触发 Autopilot 的 webhook 入口。
//!
//! 这条路由不在 `/api` 的 Bearer 鉴权层里：调用方是外部 webhook 系统，
//! 它带的是每条 Autopilot 自己的 `webhook_secret`，而不是工作台主令牌。
//! 密钥可放 `X-Teamai-Secret` 请求头，或 `?secret=` 查询串。

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use serde::Deserialize;
use serde_json::{Value, json};
use teamai_core::ids::AutopilotId;

use crate::error::{ApiError, parse_id};
use crate::state::AppState;

#[derive(Debug, Default, Deserialize)]
pub struct WebhookQuery {
    pub secret: Option<String>,
}

/// POST /webhooks/autopilots/{id}
pub async fn fire_autopilot(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<WebhookQuery>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let id: AutopilotId = parse_id(&id, "Autopilot")?;
    let secret = headers
        .get("x-teamai-secret")
        .or_else(|| headers.get("x-webhook-secret"))
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
        .or(q.secret)
        .unwrap_or_default();
    let issue = st.team.fire_autopilot_webhook(id, &secret)?;
    Ok(Json(json!({ "ok": true, "issue_id": issue })))
}
