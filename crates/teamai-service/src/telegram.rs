//! Telegram Bot Webhook 入站：校验 secret token，把文本消息转成任务。
//!
//! 密钥取渠道 `config.webhook_secret`（兼容 `config.secret`），与请求头
//! `X-Telegram-Bot-Api-Secret-Token` 比较；渠道 `room` 配置了 chat_id 时，
//! 只接收该会话的消息。

use std::sync::Arc;

use serde_json::{Value, json};
use teamai_core::ids::ChannelId;
use teamai_core::integration::ChannelKind;

use crate::inbound::secret_matches;
use crate::{ServiceError, ServiceResult, Team};

impl Team {
    pub fn ingest_telegram_update(
        self: &Arc<Self>,
        channel_id: ChannelId,
        secret: &str,
        raw_body: &str,
    ) -> ServiceResult<Value> {
        let channel = self.channel(channel_id)?;
        if channel.kind != ChannelKind::Telegram {
            return Err(ServiceError::invalid("这不是 Telegram 渠道"));
        }
        if !channel.enabled {
            return Err(ServiceError::Forbidden("渠道已停用，不能接收消息".into()));
        }
        let expected = channel
            .config
            .get("webhook_secret")
            .or_else(|| channel.config.get("secret"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                ServiceError::Forbidden("渠道未配置 Telegram webhook_secret".into())
            })?;
        if !secret_matches(expected, secret.trim()) {
            return Err(ServiceError::Forbidden("Telegram Webhook 密钥不正确".into()));
        }
        let payload: Value = serde_json::from_str(raw_body)
            .map_err(|_| ServiceError::invalid("Telegram 负载不是合法 JSON"))?;
        let Some(message) = payload.get("message") else {
            return Ok(json!({
                "ok": true,
                "ignored": true,
                "reason": "忽略非新消息更新",
            }));
        };
        if let Some(room) = channel.room.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let chat_id = message
                .pointer("/chat/id")
                .and_then(Value::as_i64)
                .map(|n| n.to_string());
            if chat_id.as_deref() != Some(room) {
                return Ok(json!({
                    "ok": true,
                    "ignored": true,
                    "reason": "不在配置的 chat_id 范围内",
                }));
            }
        }
        let text = message
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if text.is_empty() {
            return Ok(json!({
                "ok": true,
                "ignored": true,
                "reason": "非文本或空消息",
            }));
        }
        let event_key = payload
            .get("update_id")
            .and_then(Value::as_i64)
            .map(|n| format!("update:{n}"));
        if self.duplicate_inbound(channel_id, event_key.as_deref())? {
            return Ok(json!({
                "ok": true,
                "ignored": true,
                "reason": "重复事件，已忽略",
            }));
        }
        let (issue, run) = self.ingest_channel_text(&channel, text)?;
        self.remember_inbound(channel_id, event_key.as_deref())?;
        let key = self
            .projects()?
            .into_iter()
            .find(|p| Some(p.id) == issue.project_id)
            .map(|p| p.issue_key(issue.number))
            .unwrap_or_else(|| format!("#{}", issue.number));
        Ok(json!({
            "ok": true,
            "ignored": false,
            "issue_id": issue.id.to_string(),
            "key": key,
            "title": issue.title,
            "run_id": run.map(|r| r.to_string()),
        }))
    }
}
