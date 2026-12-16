//! 企业微信（WeCom）回调入站：URL 校验与加密消息事件转任务。
//!
//! 渠道配置：`config.token`（回调 Token）、`config.encoding_aes_key`
//! （43 位 EncodingAESKey）、`config.corpid`（可选，用于校验 receive_id）。

use std::sync::Arc;

use aes::Aes256;
use base64::Engine as _;
use base64::alphabet;
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig};
use base64::engine::DecodePaddingMode;
use cbc::cipher::block_padding::NoPadding;
use cbc::cipher::{BlockDecryptMut, BlockEncryptMut, KeyIvInit};
use serde_json::{Value, json};
use sha1::{Digest as _, Sha1};
use teamai_core::ids::ChannelId;
use teamai_core::integration::{Channel, ChannelKind};

use crate::inbound::secret_matches;
use crate::{ServiceError, ServiceResult, Team};

/// 企业微信回调签名：sha1(sort(token, timestamp, nonce, encrypt).concat())。
pub fn wecom_signature(token: &str, timestamp: &str, nonce: &str, encrypt: &str) -> String {
    let mut parts = [token, timestamp, nonce, encrypt];
    parts.sort_unstable();
    let mut hasher = Sha1::new();
    for part in parts {
        hasher.update(part.as_bytes());
    }
    hex_encode(&hasher.finalize())
}

/// 生成企业微信加密载荷（工具/测试用；密钥为 43 位 EncodingAESKey）。
pub fn wecom_encrypt_payload(
    encoding_aes_key: &str,
    receive_id: &str,
    message: &str,
) -> ServiceResult<String> {
    let key = decode_key(encoding_aes_key)?;
    let mut plain = Vec::new();
    let random = uuid::Uuid::new_v4();
    plain.extend_from_slice(&random.into_bytes()[..16]);
    plain.extend_from_slice(&(message.as_bytes().len() as u32).to_be_bytes());
    plain.extend_from_slice(message.as_bytes());
    plain.extend_from_slice(receive_id.as_bytes());
    let pad = 32 - (plain.len() % 32);
    plain.extend(std::iter::repeat_n(pad as u8, pad));
    let key_arr: [u8; 32] = key
        .as_slice()
        .try_into()
        .map_err(|_| ServiceError::invalid("encoding_aes_key 解码后必须是 32 字节"))?;
    let iv: [u8; 16] = key[..16].try_into().unwrap_or([0u8; 16]);
    let encrypted = cbc::Encryptor::<Aes256>::new(&key_arr.into(), &iv.into())
        .encrypt_padded_vec_mut::<NoPadding>(&plain);
    Ok(base64::engine::general_purpose::STANDARD.encode(encrypted))
}

impl Team {
    pub fn verify_wecom_url(
        &self,
        channel_id: ChannelId,
        msg_signature: &str,
        timestamp: &str,
        nonce: &str,
        echostr: &str,
    ) -> ServiceResult<String> {
        let (channel, token, encoding_key, corpid) = self.wecom_config(channel_id)?;
        let _ = channel;
        verify_signature(&token, msg_signature, timestamp, nonce, echostr)?;
        decrypt_payload(&encoding_key, echostr, corpid.as_deref())
    }

    pub fn ingest_wecom_event(
        self: &Arc<Self>,
        channel_id: ChannelId,
        msg_signature: &str,
        timestamp: &str,
        nonce: &str,
        raw_body: &str,
    ) -> ServiceResult<Value> {
        let (channel, token, encoding_key, corpid) = self.wecom_config(channel_id)?;
        let encrypt = extract_encrypt(raw_body)
            .ok_or_else(|| ServiceError::invalid("企业微信回调负载缺少 Encrypt"))?;
        verify_signature(&token, msg_signature, timestamp, nonce, &encrypt)?;
        let plaintext = decrypt_payload(&encoding_key, &encrypt, corpid.as_deref())?;
        let msg_type = xml_tag(&plaintext, "MsgType").unwrap_or_default();
        if msg_type != "text" {
            return Ok(json!({
                "ok": true,
                "ignored": true,
                "reason": "仅支持文本消息",
            }));
        }
        let content = xml_tag(&plaintext, "Content").unwrap_or_default();
        let text = content.trim();
        if text.is_empty() {
            return Ok(json!({
                "ok": true,
                "ignored": true,
                "reason": "空消息",
            }));
        }
        let event_key = xml_tag(&plaintext, "MsgId")
            .filter(|s| !s.trim().is_empty())
            .map(|s| format!("msgid:{}", s.trim()));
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

    fn wecom_config(
        &self,
        channel_id: ChannelId,
    ) -> ServiceResult<(Channel, String, String, Option<String>)> {
        let channel = self.channel(channel_id)?;
        if channel.kind != ChannelKind::WeCom {
            return Err(ServiceError::invalid("这不是企业微信渠道"));
        }
        if !channel.enabled {
            return Err(ServiceError::Forbidden("渠道已停用，不能接收消息".into()));
        }
        let token = channel
            .config
            .get("token")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| ServiceError::Forbidden("渠道未配置企业微信回调 token".into()))?
            .to_string();
        let encoding_key = channel
            .config
            .get("encoding_aes_key")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                ServiceError::Forbidden("渠道未配置企业微信 encoding_aes_key".into())
            })?
            .to_string();
        let corpid = channel
            .config
            .get("corpid")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        Ok((channel, token, encoding_key, corpid))
    }
}

fn verify_signature(
    token: &str,
    msg_signature: &str,
    timestamp: &str,
    nonce: &str,
    encrypt: &str,
) -> ServiceResult<()> {
    let expected = wecom_signature(token, timestamp, nonce, encrypt);
    if !secret_matches(&expected, msg_signature.trim()) {
        return Err(ServiceError::Forbidden("企业微信回调签名不正确".into()));
    }
    Ok(())
}

fn decode_key(encoding_aes_key: &str) -> ServiceResult<Vec<u8>> {
    let raw = format!("{}=", encoding_aes_key.trim());
    let bytes = decode_b64(&raw)
        .map_err(|_| ServiceError::invalid("encoding_aes_key 不是合法 Base64"))?;
    if bytes.len() != 32 {
        return Err(ServiceError::invalid(
            "encoding_aes_key 解码后必须是 32 字节",
        ));
    }
    Ok(bytes)
}

fn decrypt_payload(
    encoding_aes_key: &str,
    encrypt: &str,
    expected_receive: Option<&str>,
) -> ServiceResult<String> {
    let key = decode_key(encoding_aes_key)?;
    let ciphertext = decode_b64(encrypt.trim())
        .map_err(|_| ServiceError::invalid("企业微信 Encrypt 不是合法 Base64"))?;
    if ciphertext.is_empty() || ciphertext.len() % 16 != 0 {
        return Err(ServiceError::invalid("企业微信密文长度不合法"));
    }
    let key_arr: [u8; 32] = key
        .as_slice()
        .try_into()
        .map_err(|_| ServiceError::invalid("encoding_aes_key 解码后必须是 32 字节"))?;
    let iv: [u8; 16] = key[..16].try_into().unwrap_or([0u8; 16]);
    let plain = cbc::Decryptor::<Aes256>::new(&key_arr.into(), &iv.into())
        .decrypt_padded_vec_mut::<NoPadding>(&ciphertext)
        .map_err(|_| ServiceError::invalid("企业微信密文解密失败"))?;
    if plain.is_empty() {
        return Err(ServiceError::invalid("企业微信明文为空"));
    }
    let pad = *plain.last().unwrap_or(&0) as usize;
    if pad == 0 || pad > 32 || pad > plain.len() {
        return Err(ServiceError::invalid("企业微信填充不合法"));
    }
    if !plain[plain.len() - pad..]
        .iter()
        .all(|b| *b as usize == pad)
    {
        return Err(ServiceError::invalid("企业微信填充不合法"));
    }
    let payload = &plain[..plain.len() - pad];
    if payload.len() < 20 {
        return Err(ServiceError::invalid("企业微信明文长度不合法"));
    }
    let msg_len = u32::from_be_bytes(payload[16..20].try_into().unwrap_or([0; 4])) as usize;
    if 20 + msg_len > payload.len() {
        return Err(ServiceError::invalid("企业微信消息长度不合法"));
    }
    let message = std::str::from_utf8(&payload[20..20 + msg_len])
        .map_err(|_| ServiceError::invalid("企业微信消息不是合法 UTF-8"))?
        .to_string();
    let receive_id = std::str::from_utf8(&payload[20 + msg_len..])
        .map_err(|_| ServiceError::invalid("企业微信 receive_id 不是合法 UTF-8"))?;
    if let Some(expected) = expected_receive
        && receive_id != expected
    {
        return Err(ServiceError::Forbidden(
            "企业微信 receive_id 与配置 corpid 不一致".into(),
        ));
    }
    Ok(message)
}

fn extract_encrypt(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.starts_with('{') {
        let value: Value = serde_json::from_str(trimmed).ok()?;
        return value
            .get("Encrypt")
            .or_else(|| value.get("encrypt"))
            .and_then(Value::as_str)
            .map(str::to_string);
    }
    xml_tag(trimmed, "Encrypt")
}

fn xml_tag(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let rest = &xml[start..];
    let end = rest.find(&close)?;
    let inner = &rest[..end];
    if let Some(cdata) = inner.find("<![CDATA[") {
        let after = &inner[cdata + 9..];
        let cend = after.find("]]>")?;
        Some(after[..cend].to_string())
    } else {
        Some(inner.to_string())
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// 企业微信的 EncodingAESKey 常带非规范尾比特，这里用宽松 Base64 解码。
fn decode_b64(input: &str) -> Result<Vec<u8>, base64::DecodeError> {
    const ENGINE: GeneralPurpose = GeneralPurpose::new(
        &alphabet::STANDARD,
        GeneralPurposeConfig::new()
            .with_decode_allow_trailing_bits(true)
            .with_decode_padding_mode(DecodePaddingMode::Indifferent),
    );
    ENGINE.decode(input)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wecom_encrypt_decrypt_roundtrip() {
        let key = "abcdefghijklmnopqrstuvwxyz0123456789ABCDEFG";
        let encrypted = wecom_encrypt_payload(key, "corp1", "<xml>你好</xml>").unwrap();
        let plain = decrypt_payload(key, &encrypted, Some("corp1")).unwrap();
        assert_eq!(plain, "<xml>你好</xml>");
        assert!(decrypt_payload(key, &encrypted, Some("corp2")).is_err());
        let sig = wecom_signature("token", "1700", "nonce", &encrypted);
        assert_eq!(sig.len(), 40);
    }
}
