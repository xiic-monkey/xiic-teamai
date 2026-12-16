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
use teamai_core::ids::{AutopilotId, ChannelId};

use crate::error::{ApiError, parse_id};
use crate::state::AppState;

#[derive(Debug, Default, Deserialize)]
pub struct WebhookQuery {
    pub secret: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ChannelWebhookBody {
    pub text: Option<String>,
    pub message: Option<String>,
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

/// POST /webhooks/channels/{id}
///
/// 外部聊天系统把消息转成工作区任务；密钥放 `X-Teamai-Secret` 或 `?secret=`，
/// 与渠道 `config.secret` 比较。`config.project` / `config.agent` 可指定项目与接手机器人。
pub async fn ingest_channel(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<WebhookQuery>,
    headers: HeaderMap,
    Json(body): Json<ChannelWebhookBody>,
) -> Result<Json<Value>, ApiError> {
    let id: ChannelId = parse_id(&id, "渠道")?;
    let secret = headers
        .get("x-teamai-secret")
        .or_else(|| headers.get("x-webhook-secret"))
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
        .or(q.secret)
        .unwrap_or_default();
    let text = body.text.or(body.message).unwrap_or_default();
    let (issue, run) = st.team.ingest_channel_message(id, &secret, &text)?;
    let key = st
        .team
        .projects()?
        .into_iter()
        .find(|p| Some(p.id) == issue.project_id)
        .map(|p| format!("{}-{}", p.key, issue.number))
        .unwrap_or_else(|| format!("#{}", issue.number));
    Ok(Json(json!({
        "ok": true,
        "issue_id": issue.id.to_string(),
        "key": key,
        "title": issue.title,
        "run_id": run.map(|r| r.to_string()),
    })))
}
