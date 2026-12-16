//! 飞书事件订阅入站（未加密事件）。
//!
//! 用渠道配置的 `config.verification_token` 校验 `token` / `header.token`，
//! 支持 URL 校验与 `im.message.receive_v1` 文本消息转任务。

use std::sync::Arc;

use serde_json::{Value, json};
use teamai_core::ids::ChannelId;
use teamai_core::integration::ChannelKind;

use crate::inbound::secret_matches;
use crate::{ServiceError, ServiceResult, Team};

impl Team {
    pub fn ingest_feishu_event(
        self: &Arc<Self>,
        channel_id: ChannelId,
        raw_body: &str,
    ) -> ServiceResult<Value> {
        let channel = self.channel(channel_id)?;
        if channel.kind != ChannelKind::Feishu {
            return Err(ServiceError::invalid("这不是飞书渠道"));
        }
        if !channel.enabled {
            return Err(ServiceError::Forbidden("渠道已停用，不能接收消息".into()));
        }
        let expected = channel
            .config
            .get("verification_token")
            .or_else(|| channel.config.get("token"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                ServiceError::Forbidden("渠道未配置飞书 verification_token".into())
            })?;
        let payload: Value = serde_json::from_str(raw_body)
            .map_err(|_| ServiceError::invalid("飞书负载不是合法 JSON"))?;
        if payload.get("encrypt").is_some() {
            return Err(ServiceError::invalid(
                "暂不支持飞书加密事件，请关闭 Encrypt Key 后重试",
            ));
        }
        let token = payload
            .get("token")
            .and_then(Value::as_str)
            .or_else(|| payload.pointer("/header/token").and_then(Value::as_str))
            .unwrap_or("");
        if !secret_matches(expected, token.trim()) {
            return Err(ServiceError::Forbidden("飞书 verification_token 不正确".into()));
        }
        if payload.get("type").and_then(Value::as_str) == Some("url_verification") {
            let challenge = payload
                .get("challenge")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            return Ok(json!({ "challenge": challenge }));
        }
        let event_type = payload
            .pointer("/header/event_type")
            .and_then(Value::as_str)
            .unwrap_or("");
        if event_type != "im.message.receive_v1" {
            return Ok(json!({
                "ok": true,
                "ignored": true,
                "reason": "非消息事件",
            }));
        }
        let event = payload
            .get("event")
            .ok_or_else(|| ServiceError::invalid("飞书负载缺少 event"))?;
        if event
            .pointer("/sender/sender_type")
            .and_then(Value::as_str)
            .is_some_and(|s| s != "user")
        {
            return Ok(json!({
                "ok": true,
                "ignored": true,
                "reason": "忽略应用/机器人消息",
            }));
        }
        let message = event.get("message");
        let message_type = message
            .and_then(|m| m.get("message_type"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if message_type != "text" {
            return Ok(json!({
                "ok": true,
                "ignored": true,
                "reason": "仅支持文本消息",
            }));
        }
        let content = message
            .and_then(|m| m.get("content"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let content_json: Value = serde_json::from_str(content).unwrap_or(Value::Null);
        let raw_text = content_json
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("");
        let text = strip_mentions(raw_text);
        if text.is_empty() {
            return Ok(json!({
                "ok": true,
                "ignored": true,
                "reason": "空消息",
            }));
        }
        let (issue, run) = self.ingest_channel_text(&channel, &text)?;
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

fn strip_mentions(text: &str) -> String {
    text.split_whitespace()
        .filter(|word| !word.starts_with("@_user_") && *word != "@_all")
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::strip_mentions;

    #[test]
    fn strips_feishu_mentions() {
        assert_eq!(strip_mentions("@_user_1 处理发布"), "处理发布");
        assert_eq!(strip_mentions("看看 @_user_12 这个"), "看看 这个");
        assert_eq!(strip_mentions("@_user_1  @_all"), "");
    }
}
