//! Slack Events API 入站：验签、URL 校验，以及把消息事件转成任务。
//!
//! 渠道配置：`config.signing_secret`（兼容 `config.secret`）存 Slack App 的
//! Signing Secret；`config.project` / `config.agent` 与通用 Webhook 入站一致。

use std::sync::Arc;

use serde_json::{Value, json};
use teamai_core::ids::ChannelId;
use teamai_core::integration::ChannelKind;

use crate::inbound::secret_matches;
use crate::{ServiceError, ServiceResult, Team};

/// 计算 Slack 请求签名：`v0=<hex(hmac_sha256(signing_secret, "v0:{ts}:{body}"))>`。
pub fn slack_signature(secret: &str, timestamp: &str, body: &str) -> String {
    let base = format!("v0:{timestamp}:{body}");
    format!(
        "v0={}",
        hex_encode(&hmac_sha256(secret.as_bytes(), base.as_bytes()))
    )
}

impl Team {
    pub fn ingest_slack_event(
        self: &Arc<Self>,
        channel_id: ChannelId,
        timestamp: &str,
        signature: &str,
        raw_body: &str,
    ) -> ServiceResult<Value> {
        let channel = self.channel(channel_id)?;
        if channel.kind != ChannelKind::Slack {
            return Err(ServiceError::invalid("这不是 Slack 渠道"));
        }
        if !channel.enabled {
            return Err(ServiceError::Forbidden("渠道已停用，不能接收消息".into()));
        }
        let expected = channel
            .config
            .get("signing_secret")
            .or_else(|| channel.config.get("secret"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                ServiceError::Forbidden("渠道未配置 Slack signing_secret".into())
            })?;
        let timestamp = timestamp.trim();
        let ts: i64 = timestamp
            .parse()
            .map_err(|_| ServiceError::Forbidden("Slack 请求时间戳无效".into()))?;
        let now = teamai_core::time::now_ms() / 1000;
        if (now - ts).abs() > 300 {
            return Err(ServiceError::Forbidden("Slack 请求时间戳已过期".into()));
        }
        let want = slack_signature(expected, timestamp, raw_body);
        if !secret_matches(&want, signature.trim()) {
            return Err(ServiceError::Forbidden("Slack 签名不正确".into()));
        }
        let payload: Value = serde_json::from_str(raw_body)
            .map_err(|_| ServiceError::invalid("Slack 负载不是合法 JSON"))?;
        match payload.get("type").and_then(Value::as_str).unwrap_or("") {
            "url_verification" => {
                let challenge = payload
                    .get("challenge")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                Ok(json!({ "challenge": challenge }))
            }
            "event_callback" => {
                let event = payload
                    .get("event")
                    .ok_or_else(|| ServiceError::invalid("Slack 负载缺少 event"))?;
                let event_type = event.get("type").and_then(Value::as_str).unwrap_or("");
                if event_type != "message" && event_type != "app_mention" {
                    return Ok(json!({
                        "ok": true,
                        "ignored": true,
                        "reason": "非消息事件",
                    }));
                }
                if event.get("bot_id").is_some() || event.get("subtype").is_some() {
                    return Ok(json!({
                        "ok": true,
                        "ignored": true,
                        "reason": "忽略机器人或子类型消息",
                    }));
                }
                let text = event
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                if text.is_empty() {
                    return Ok(json!({
                        "ok": true,
                        "ignored": true,
                        "reason": "空消息",
                    }));
                }
                let event_key = payload
                    .get("event_id")
                    .and_then(Value::as_str)
                    .or_else(|| event.get("client_msg_id").and_then(Value::as_str))
                    .map(str::to_string);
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
            _ => Ok(json!({
                "ok": true,
                "ignored": true,
                "reason": "未知事件类型",
            })),
        }
    }
}

fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    const BLOCK: usize = 64;
    let mut k = [0u8; BLOCK];
    if key.len() > BLOCK {
        let digest = Sha256::digest(key);
        k[..32].copy_from_slice(&digest);
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut inner_pad = [0x36u8; BLOCK];
    let mut outer_pad = [0x5cu8; BLOCK];
    for i in 0..BLOCK {
        inner_pad[i] ^= k[i];
        outer_pad[i] ^= k[i];
    }
    let mut inner = Sha256::new();
    inner.update(inner_pad);
    inner.update(msg);
    let inner_hash = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(outer_pad);
    outer.update(inner_hash);
    let result = outer.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&result);
    out
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hmac_sha256_known_vector() {
        let mac = hmac_sha256(b"Jefe", b"what do ya want for nothing?");
        assert_eq!(
            hex_encode(&mac),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        assert!(slack_signature("s", "1700000000", "{}").starts_with("v0="));
    }
}
