//! 外部系统触发 Autopilot 的 webhook 入口。
//!
//! 这条路由不在 `/api` 的 Bearer 鉴权层里：调用方是外部 webhook 系统，
//! 它带的是每条 Autopilot 自己的 `webhook_secret`，而不是工作台主令牌。
//! 密钥可放 `X-Teamai-Secret` 请求头，或 `?secret=` 查询串。

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use serde::Deserialize;
use serde_json::{Value, json};
use teamai_core::ids::{AutopilotId, ChannelId};
use teamai_core::integration::PullRequestStatus;

use crate::error::{ApiError, parse_id};
use crate::state::AppState;

#[derive(Debug, Default, Deserialize)]
pub struct WebhookQuery {
    pub secret: Option<String>,
    pub timestamp: Option<String>,
    pub sign: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct WeComQuery {
    pub msg_signature: Option<String>,
    pub timestamp: Option<String>,
    pub nonce: Option<String>,
    pub echostr: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ChannelWebhookBody {
    pub text: Option<String>,
    pub message: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct PullRequestWebhookBody {
    pub status: Option<String>,
    pub action: Option<String>,
    pub pull_request: Option<Value>,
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

/// POST /webhooks/channels/{id}/slack
///
/// Slack Events API 入站：按 `X-Slack-Request-Timestamp` 与
/// `X-Slack-Signature` 验证请求，支持 `url_verification` 与消息事件转任务。
pub async fn ingest_slack(
    State(st): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let id: ChannelId = parse_id(&id, "渠道")?;
    let raw = std::str::from_utf8(&body)
        .map_err(|_| ApiError::bad_request("Slack 请求体不是合法 UTF-8"))?;
    let timestamp = headers
        .get("x-slack-request-timestamp")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let signature = headers
        .get("x-slack-signature")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    Ok(Json(st.team.ingest_slack_event(id, timestamp, signature, raw)?))
}

/// POST /webhooks/channels/{id}/feishu
///
/// 飞书事件订阅（未加密）：用 `config.verification_token` 校验 token，
/// 支持 URL 校验与 `im.message.receive_v1` 文本消息转任务。
pub async fn ingest_feishu(
    State(st): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let id: ChannelId = parse_id(&id, "渠道")?;
    let raw = std::str::from_utf8(&body)
        .map_err(|_| ApiError::bad_request("飞书请求体不是合法 UTF-8"))?;
    let header = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
    };
    let signature = header("x-lark-signature");
    let timestamp = header("x-lark-request-timestamp");
    let nonce = header("x-lark-request-nonce");
    Ok(Json(st.team.ingest_feishu_event_signed(
        id,
        raw,
        signature.as_deref(),
        timestamp.as_deref(),
        nonce.as_deref(),
    )?))
}

/// POST /webhooks/channels/{id}/dingtalk
///
/// 钉钉 Outgoing 机器人：校验 `timestamp` / `sign`（Query 或 Header 都可用），
/// 支持文本消息转任务。
pub async fn ingest_dingtalk(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<WebhookQuery>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let id: ChannelId = parse_id(&id, "渠道")?;
    let raw = std::str::from_utf8(&body)
        .map_err(|_| ApiError::bad_request("钉钉请求体不是合法 UTF-8"))?;
    let timestamp = headers
        .get("timestamp")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
        .or_else(|| q.timestamp.clone())
        .unwrap_or_default();
    let sign = headers
        .get("sign")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
        .or_else(|| q.sign.clone())
        .unwrap_or_default();
    Ok(Json(st.team.ingest_dingtalk_event(
        id, &timestamp, &sign, raw,
    )?))
}

/// POST /webhooks/channels/{id}/telegram
///
/// Telegram Bot Webhook：校验 `X-Telegram-Bot-Api-Secret-Token`，
/// 文本消息转任务；配置了 `room` 时只接收该 chat_id。
pub async fn ingest_telegram(
    State(st): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let id: ChannelId = parse_id(&id, "渠道")?;
    let raw = std::str::from_utf8(&body)
        .map_err(|_| ApiError::bad_request("Telegram 请求体不是合法 UTF-8"))?;
    let secret = headers
        .get("x-telegram-bot-api-secret-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    Ok(Json(st.team.ingest_telegram_update(id, secret, raw)?))
}

/// GET /webhooks/channels/{id}/wecom
///
/// 企业微信回调 URL 校验：验签并解密 `echostr`，返回明文。
pub async fn verify_wecom(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<WeComQuery>,
) -> Result<String, ApiError> {
    let id: ChannelId = parse_id(&id, "渠道")?;
    Ok(st.team.verify_wecom_url(
        id,
        q.msg_signature.as_deref().unwrap_or(""),
        q.timestamp.as_deref().unwrap_or(""),
        q.nonce.as_deref().unwrap_or(""),
        q.echostr.as_deref().unwrap_or(""),
    )?)
}

/// POST /webhooks/channels/{id}/wecom
///
/// 企业微信加密回调：验签、解密 XML 消息，文本消息转任务；返回 `success`。
pub async fn ingest_wecom(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<WeComQuery>,
    body: Bytes,
) -> Result<&'static str, ApiError> {
    let id: ChannelId = parse_id(&id, "渠道")?;
    let raw = std::str::from_utf8(&body)
        .map_err(|_| ApiError::bad_request("企业微信请求体不是合法 UTF-8"))?;
    let _ = st.team.ingest_wecom_event(
        id,
        q.msg_signature.as_deref().unwrap_or(""),
        q.timestamp.as_deref().unwrap_or(""),
        q.nonce.as_deref().unwrap_or(""),
        raw,
    )?;
    Ok("success")
}

/// POST /webhooks/pull-requests/{key}/{number}
///
/// 外部代码托管平台（或 CI）更新任务关联 PR 的状态。密钥取 PR 关联集成的
/// `config.webhook_secret` / `config.secret`，可放 `X-Teamai-Secret` 或 `?secret=`。
/// body 可直接给 `{"status":"merged"}`，也兼容 GitHub 的
/// `{"action":"closed","pull_request":{"merged":true,"state":"closed"}}`。
pub async fn sync_pull_request(
    State(st): State<AppState>,
    Path((key, number)): Path<(String, i64)>,
    Query(q): Query<WebhookQuery>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let raw = std::str::from_utf8(&body)
        .map_err(|_| ApiError::bad_request("PR Webhook 请求体不是合法 UTF-8"))?;
    let parsed: PullRequestWebhookBody = serde_json::from_str(raw)
        .map_err(|e| ApiError::bad_request(format!("PR Webhook 负载不是合法 JSON：{e}")))?;
    let github_sig = headers
        .get("x-hub-signature-256")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let status = pull_request_status(&parsed)?;
    let pr = if let Some(sig) = github_sig {
        st.team
            .ingest_pull_request_webhook_github(&key, number, &sig, raw, status)?
    } else {
        let secret = headers
            .get("x-teamai-secret")
            .or_else(|| headers.get("x-webhook-secret"))
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
            .or(q.secret)
            .unwrap_or_default();
        st.team
            .ingest_pull_request_webhook(&key, number, &secret, status)?
    };
    Ok(Json(json!({
        "ok": true,
        "issue_id": pr.issue_id.to_string(),
        "pull_request_id": pr.id.to_string(),
        "number": pr.number,
        "status": pr.status.as_str(),
    })))
}

fn pull_request_status(body: &PullRequestWebhookBody) -> Result<Option<PullRequestStatus>, ApiError> {
    if let Some(raw) = body.status.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let status = match raw.to_ascii_lowercase().as_str() {
            "draft" => PullRequestStatus::Draft,
            "open" | "opened" => PullRequestStatus::Open,
            "merged" => PullRequestStatus::Merged,
            "closed" => PullRequestStatus::Closed,
            _ => return Err(ApiError::bad_request(format!("未知 PR 状态：{raw}"))),
        };
        return Ok(Some(status));
    }
    if let Some(pr) = body.pull_request.as_ref() {
        if pr.get("merged").and_then(Value::as_bool) == Some(true) {
            return Ok(Some(PullRequestStatus::Merged));
        }
        if let Some(state) = pr.get("state").and_then(Value::as_str) {
            match state.to_ascii_lowercase().as_str() {
                "open" => return Ok(Some(PullRequestStatus::Open)),
                "closed" => return Ok(Some(PullRequestStatus::Closed)),
                _ => {}
            }
        }
        if pr.get("draft").and_then(Value::as_bool) == Some(true) {
            return Ok(Some(PullRequestStatus::Draft));
        }
    }
    if body.action.as_deref() == Some("closed") {
        return Ok(Some(PullRequestStatus::Closed));
    }
    Ok(None)
}
