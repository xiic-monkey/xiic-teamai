//! 钉钉 Outgoing 机器人入站：验签与文本消息转任务。
//!
//! 钉钉签名 = Base64(HMAC-SHA256(secret, "{timestamp}\n{secret}"))；
//! 密钥取渠道 `config.signing_secret`（兼容 `config.app_secret` / `config.secret`）。

use std::sync::Arc;

use serde_json::{Value, json};
use teamai_core::ids::ChannelId;
use teamai_core::integration::ChannelKind;

use crate::inbound::secret_matches;
use crate::{ServiceError, ServiceResult, Team};

/// 计算钉钉 Outgoing 机器人签名（原始 Base64，未做 URL 编码）。
pub fn dingtalk_signature(secret: &str, timestamp: &str) -> String {
    let string_to_sign = format!("{timestamp}\n{secret}");
    base64_encode(&hmac_sha256(secret.as_bytes(), string_to_sign.as_bytes()))
}

impl Team {
    pub fn ingest_dingtalk_event(
        self: &Arc<Self>,
        channel_id: ChannelId,
        timestamp: &str,
        sign: &str,
        raw_body: &str,
    ) -> ServiceResult<Value> {
        let channel = self.channel(channel_id)?;
        if channel.kind != ChannelKind::DingTalk {
            return Err(ServiceError::invalid("这不是钉钉渠道"));
        }
        if !channel.enabled {
            return Err(ServiceError::Forbidden("渠道已停用，不能接收消息".into()));
        }
        let secret = channel
            .config
            .get("signing_secret")
            .or_else(|| channel.config.get("app_secret"))
            .or_else(|| channel.config.get("secret"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                ServiceError::Forbidden("渠道未配置钉钉 signing_secret".into())
            })?;
        let timestamp = timestamp.trim();
        let ts: i64 = timestamp
            .parse()
            .map_err(|_| ServiceError::Forbidden("钉钉请求时间戳无效".into()))?;
        if (teamai_core::time::now_ms() - ts).abs() > 300_000 {
            return Err(ServiceError::Forbidden("钉钉请求时间戳已过期".into()));
        }
        let expected = dingtalk_signature(secret, timestamp);
        let trimmed = sign.trim();
        let decoded = percent_decode(trimmed);
        if !secret_matches(&expected, &decoded) && !secret_matches(&expected, trimmed) {
            return Err(ServiceError::Forbidden("钉钉签名不正确".into()));
        }
        let payload: Value = serde_json::from_str(raw_body)
            .map_err(|_| ServiceError::invalid("钉钉负载不是合法 JSON"))?;
        if payload.get("msgtype").and_then(Value::as_str) != Some("text") {
            return Ok(json!({
                "ok": true,
                "ignored": true,
                "reason": "仅支持文本消息",
            }));
        }
        let text = payload
            .pointer("/text/content")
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
            .get("msgId")
            .and_then(|v| {
                v.as_str()
                    .map(str::to_string)
                    .or_else(|| v.as_i64().map(|n| n.to_string()))
            })
            .map(|s| format!("msg:{s}"));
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

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(hi), Some(lo)) = (hi, lo) {
                out.push((hi * 16 + lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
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

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature_and_percent_decode() {
        let sig = dingtalk_signature("secret", "1700000000000");
        assert!(!sig.is_empty());
        assert_eq!(percent_decode("a%2Bb%2Fc%3D"), "a+b/c=");
        assert_eq!(percent_decode("plain"), "plain");
    }
}
