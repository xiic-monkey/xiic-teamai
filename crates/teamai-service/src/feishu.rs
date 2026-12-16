//! 飞书事件订阅入站（支持明文与 Encrypt Key 加密事件）。
//!
//! 用渠道配置的 `config.verification_token` 校验 `token` / `header.token`，
//! 支持 URL 校验与 `im.message.receive_v1` 文本消息转任务；配置
//! `config.encrypt_key` 时解密 `{"encrypt": "..."}`，并可用
//! `X-Lark-Signature` 校验外层请求。

use std::sync::Arc;

use aes::Aes256;
use base64::Engine as _;
use base64::alphabet;
use base64::engine::DecodePaddingMode;
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig};
use cbc::cipher::block_padding::Pkcs7;
use cbc::cipher::{BlockDecryptMut, BlockEncryptMut, KeyIvInit};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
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
        self.ingest_feishu_event_signed(channel_id, raw_body, None, None, None)
    }

    /// 带 `X-Lark-Signature` / 时间戳 / nonce 的飞书事件入站。
    pub fn ingest_feishu_event_signed(
        self: &Arc<Self>,
        channel_id: ChannelId,
        raw_body: &str,
        signature: Option<&str>,
        timestamp: Option<&str>,
        nonce: Option<&str>,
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
        let encrypt_key = channel
            .config
            .get("encrypt_key")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(signature) = signature.map(str::trim).filter(|s| !s.is_empty()) {
            let key = encrypt_key.ok_or_else(|| {
                ServiceError::Forbidden("收到飞书签名请求，但渠道未配置 encrypt_key".into())
            })?;
            verify_lark_signature(
                key,
                raw_body,
                timestamp.unwrap_or(""),
                nonce.unwrap_or(""),
                signature,
            )?;
        }
        let mut payload: Value = serde_json::from_str(raw_body)
            .map_err(|_| ServiceError::invalid("飞书负载不是合法 JSON"))?;
        if let Some(encrypted) = payload.get("encrypt").and_then(Value::as_str) {
            let key = encrypt_key.ok_or_else(|| {
                ServiceError::Forbidden("收到飞书加密事件，但渠道未配置 encrypt_key".into())
            })?;
            let plain = feishu_decrypt_payload(key, encrypted)?;
            payload = serde_json::from_str(&plain)
                .map_err(|_| ServiceError::invalid("飞书解密后的负载不是合法 JSON"))?;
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
        let event_key = payload
            .pointer("/header/event_id")
            .and_then(Value::as_str)
            .or_else(|| {
                event
                    .pointer("/message/message_id")
                    .and_then(Value::as_str)
            })
            .map(str::to_string);
        if self.duplicate_inbound(channel_id, event_key.as_deref())? {
            return Ok(json!({
                "ok": true,
                "ignored": true,
                "reason": "重复事件，已忽略",
            }));
        }
        let (issue, run) = self.ingest_channel_text(&channel, &text)?;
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

/// 飞书事件签名：`hex(sha256(timestamp + nonce + encrypt_key + raw_body))`。
pub fn feishu_event_signature(
    encrypt_key: &str,
    timestamp: &str,
    nonce: &str,
    raw_body: &str,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(timestamp.as_bytes());
    hasher.update(nonce.as_bytes());
    hasher.update(encrypt_key.as_bytes());
    hasher.update(raw_body.as_bytes());
    hex_encode(&hasher.finalize())
}

fn verify_lark_signature(
    encrypt_key: &str,
    raw_body: &str,
    timestamp: &str,
    nonce: &str,
    signature: &str,
) -> ServiceResult<()> {
    let expected = feishu_event_signature(encrypt_key, timestamp, nonce, raw_body);
    if !secret_matches(&expected, signature.trim()) {
        return Err(ServiceError::Forbidden("飞书请求签名不正确".into()));
    }
    Ok(())
}

fn feishu_key_iv(encrypt_key: &str) -> ([u8; 32], [u8; 16]) {
    let digest = Sha256::digest(encrypt_key.as_bytes());
    let mut key = [0u8; 32];
    key.copy_from_slice(&digest);
    let mut iv = [0u8; 16];
    iv.copy_from_slice(&key[..16]);
    (key, iv)
}

/// 生成飞书加密事件载荷（工具/测试用）。
pub fn feishu_encrypt_payload(encrypt_key: &str, plaintext: &str) -> ServiceResult<String> {
    let (key, iv) = feishu_key_iv(encrypt_key);
    let encrypted = cbc::Encryptor::<Aes256>::new(&key.into(), &iv.into())
        .encrypt_padded_vec_mut::<Pkcs7>(plaintext.as_bytes());
    Ok(base64::engine::general_purpose::STANDARD.encode(encrypted))
}

fn feishu_decrypt_payload(encrypt_key: &str, encrypted: &str) -> ServiceResult<String> {
    let (key, iv) = feishu_key_iv(encrypt_key);
    let ciphertext = decode_b64(encrypted.trim())
        .map_err(|_| ServiceError::invalid("飞书 encrypt 不是合法 Base64"))?;
    if ciphertext.is_empty() || ciphertext.len() % 16 != 0 {
        return Err(ServiceError::invalid("飞书密文长度不合法"));
    }
    let plain = cbc::Decryptor::<Aes256>::new(&key.into(), &iv.into())
        .decrypt_padded_vec_mut::<Pkcs7>(&ciphertext)
        .map_err(|_| ServiceError::invalid("飞书密文解密失败"))?;
    String::from_utf8(plain).map_err(|_| ServiceError::invalid("飞书明文不是合法 UTF-8"))
}

fn decode_b64(input: &str) -> Result<Vec<u8>, base64::DecodeError> {
    const ENGINE: GeneralPurpose = GeneralPurpose::new(
        &alphabet::STANDARD,
        GeneralPurposeConfig::new()
            .with_decode_allow_trailing_bits(true)
            .with_decode_padding_mode(DecodePaddingMode::Indifferent),
    );
    ENGINE.decode(input)
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn strip_mentions(text: &str) -> String {
    text.split_whitespace()
        .filter(|word| !word.starts_with("@_user_") && *word != "@_all")
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_feishu_mentions() {
        assert_eq!(strip_mentions("@_user_1 处理发布"), "处理发布");
        assert_eq!(strip_mentions("看看 @_user_12 这个"), "看看 这个");
        assert_eq!(strip_mentions("@_user_1  @_all"), "");
    }

    #[test]
    fn encrypt_decrypt_roundtrip() {
        let encrypted = feishu_encrypt_payload("encrypt-key", r#"{"hello":"世界"}"#).unwrap();
        assert_eq!(
            feishu_decrypt_payload("encrypt-key", &encrypted).unwrap(),
            r#"{"hello":"世界"}"#
        );
        assert!(feishu_decrypt_payload("other-key", &encrypted).is_err());
        assert_eq!(
            feishu_event_signature("k", "1", "n", "{}").len(),
            64
        );
    }
}
