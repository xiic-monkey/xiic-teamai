//! 聊天渠道主动推送。
//!
//! 支持通用 Webhook、Slack/飞书/钉钉/企微群机器人（room 存 Webhook 地址）
//! 与 Telegram（room 存 chat_id，config.token 存 Bot Token，config.api_base 可覆盖 API 地址）。
//! 微信个人号没有官方群机器人出站接口，返回明确错误。

use std::time::Duration;
use std::sync::Arc;

use serde_json::{Value, json};
use teamai_core::event::{DomainEvent, EventKind};
use teamai_core::ids::ChannelId;
use teamai_core::integration::{Channel, ChannelKind};

use crate::{ServiceError, ServiceResult, Team};
use tokio::sync::broadcast;

impl Team {
    /// 长期运行的进程（服务端 / 桌面端 / MCP）订阅事件总线，把关键事件推给 Webhook 渠道。
    pub fn notify_loop(
        self: Arc<Self>,
    ) -> impl std::future::Future<Output = ()> + Send + 'static {
        let mut rx = self.store().subscribe();
        async move {
            let mut reminder_tick = tokio::time::interval(Duration::from_secs(30));
            reminder_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    event = rx.recv() => match event {
                        Ok(event) => self.dispatch_channel_event(event).await,
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(broadcast::error::RecvError::Closed) => break,
                    },
                    _ = reminder_tick.tick() => {
                        if let Err(error) = self.remind_due_issues() {
                            tracing::warn!("逾期提醒扫描失败：{error}");
                        }
                    }
                }
            }
        }
    }

    /// 处理一条事件：筛选关键类型并推给所有启用的可出站渠道。
    pub async fn dispatch_channel_event(&self, event: DomainEvent) {
        // 私密事件只属于会话拥有者，绝不外推到群机器人。
        if event.private_to.is_some() {
            return;
        }
        if !should_notify(&event.kind) {
            return;
        }
        let channels = match self.channels() {
            Ok(channels) => channels,
            Err(error) => {
                tracing::warn!("读取渠道失败：{error}");
                return;
            }
        };
        let kind_type = event_type(&event.kind);
        for channel in channels {
            if !channel.enabled
                || !supports_outbound(channel.kind)
                || channel.room.as_deref().is_none_or(str::is_empty)
            {
                continue;
            }
            if !channel_allows_event(&channel, &kind_type) {
                continue;
            }
            let text = event.kind.summary();
            if let Err(error) = self
                .send_channel_text_with_retry(&channel, &text, Some(&event))
                .await
            {
                tracing::warn!(channel = %channel.id, "渠道推送失败（已重试）：{error}");
            }
        }
    }

    /// 手动向一个支持出站的渠道推送一段文本（不要求渠道处于启用状态）。
    pub async fn notify_channel(
        &self,
        id: ChannelId,
        text: impl Into<String>,
    ) -> ServiceResult<()> {
        let channel = self.channel(id)?;
        let text = text.into();
        self.send_channel_text_with_retry(&channel, &text, None).await
    }

    /// 推送失败时自动重试；次数取渠道 `config.retry_attempts`（1-5，默认 3）。
    async fn send_channel_text_with_retry(
        &self,
        channel: &Channel,
        text: &str,
        event: Option<&DomainEvent>,
    ) -> ServiceResult<()> {
        let attempts = channel
            .config
            .get("retry_attempts")
            .and_then(Value::as_u64)
            .map(|n| n.clamp(1, 5) as usize)
            .unwrap_or(3);
        let mut last_error = None;
        for attempt in 1..=attempts {
            match self
                .send_channel_text(channel, text.to_string(), event)
                .await
            {
                Ok(()) => return Ok(()),
                Err(error) => {
                    if attempt < attempts {
                        tokio::time::sleep(Duration::from_millis(100 * attempt as u64)).await;
                    }
                    last_error = Some(error);
                }
            }
        }
        Err(last_error.unwrap_or_else(|| ServiceError::invalid("渠道推送失败")))
    }

    /// 发送一条渠道消息。自动通知器会在事件触发时调用。
    pub async fn send_channel_text(
        &self,
        channel: &Channel,
        text: String,
        event: Option<&DomainEvent>,
    ) -> ServiceResult<()> {
        let text = text.trim().to_string();
        if text.is_empty() {
            return Err(ServiceError::invalid("推送内容不能为空"));
        }
        let workspace = self.workspace();
        let (url, payload) = match channel.kind {
            ChannelKind::Webhook => {
                let url = webhook_url(channel, "Webhook")?;
                let mut payload = json!({
                    "text": text,
                    "workspace": workspace.name,
                    "channel": channel.name,
                    "at": teamai_core::time::now_ms(),
                });
                if let Some(event) = event {
                    payload["event"] = json!({
                        "seq": event.seq,
                        "at": event.at,
                        "type": event_type(&event.kind),
                        "summary": event.kind.summary(),
                        "kind": &event.kind,
                    });
                }
                (url, payload)
            }
            ChannelKind::Slack => {
                let url = webhook_url(channel, "Slack")?;
                (url, json!({ "text": text }))
            }
            ChannelKind::Feishu => {
                let url = webhook_url(channel, "飞书")?;
                let mut payload = json!({ "msg_type": "text", "content": { "text": text } });
                if let Some(secret) = channel_secret(channel) {
                    let timestamp = (teamai_core::time::now_ms() / 1000).to_string();
                    payload["timestamp"] = json!(timestamp);
                    payload["sign"] = json!(feishu_sign(&timestamp, secret));
                }
                (url, payload)
            }
            ChannelKind::DingTalk => {
                let mut url = webhook_url(channel, "钉钉")?;
                if let Some(secret) = channel_secret(channel) {
                    url = dingtalk_signed_url(&url, secret, teamai_core::time::now_ms());
                }
                (url, json!({ "msgtype": "text", "text": { "content": text } }))
            }
            ChannelKind::WeCom => {
                let url = webhook_url(channel, "企业微信")?;
                (url, json!({ "msgtype": "text", "text": { "content": text } }))
            }
            ChannelKind::Telegram => {
                let token = channel
                    .config
                    .get("token")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        ServiceError::invalid("Telegram 渠道需要在 config.token 配置 Bot Token")
                    })?;
                let chat_id = channel
                    .room
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        ServiceError::invalid("Telegram 渠道需要把群/频道设为 chat_id")
                    })?;
                let base = channel
                    .config
                    .get("api_base")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("https://api.telegram.org");
                if !(base.starts_with("http://") || base.starts_with("https://")) {
                    return Err(ServiceError::invalid(format!(
                        "Telegram api_base 必须以 http:// 或 https:// 开头：{base}"
                    )));
                }
                (
                    format!("{}/bot{token}/sendMessage", base.trim_end_matches('/')),
                    json!({ "chat_id": chat_id, "text": text }),
                )
            }
            ChannelKind::WeChat => {
                return Err(ServiceError::invalid(
                    "微信渠道暂无官方群机器人出站接口，请改用 Webhook / 企业微信",
                ));
            }
        };
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
            .map_err(|e| ServiceError::invalid(format!("渠道客户端初始化失败：{e}")))?;
        let mut req = client.post(url).json(&payload);
        if channel.kind == ChannelKind::Webhook
            && let Some(secret) = channel_secret(channel)
        {
            req = req.header("X-Teamai-Secret", secret);
        }
        let response = req
            .send()
            .await
            .map_err(|e| ServiceError::invalid(format!("渠道发送失败：{e}")))?;
        if !response.status().is_success() {
            return Err(ServiceError::invalid(format!(
                "渠道返回 {}",
                response.status()
            )));
        }
        Ok(())
    }
}

fn supports_outbound(kind: ChannelKind) -> bool {
    !matches!(kind, ChannelKind::WeChat)
}

fn channel_secret(channel: &Channel) -> Option<&str> {
    channel
        .config
        .get("secret")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// 飞书自定义机器人加签：HMAC-SHA256(key = `timestamp + "\n" + secret`, msg = 空)。
fn feishu_sign(timestamp: &str, secret: &str) -> String {
    let key = format!("{timestamp}\n{secret}");
    base64_encode(&hmac_sha256(key.as_bytes(), b""))
}

/// 钉钉自定义机器人加签：HMAC-SHA256(key = secret, msg = `timestamp + "\n" + secret`)，
/// 结果 base64 后做 URL 编码，追加到 Webhook 地址查询参数。
fn dingtalk_signed_url(url: &str, secret: &str, now_ms: i64) -> String {
    let timestamp = now_ms.to_string();
    let msg = format!("{timestamp}\n{secret}");
    let sign = encode_query_component(&base64_encode(&hmac_sha256(
        secret.as_bytes(),
        msg.as_bytes(),
    )));
    let sep = if url.contains('?') { '&' } else { '?' };
    format!("{url}{sep}timestamp={timestamp}&sign={sign}")
}

fn encode_query_component(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '+' => out.push_str("%2B"),
            '/' => out.push_str("%2F"),
            '=' => out.push_str("%3D"),
            other => out.push(other),
        }
    }
    out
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
        let b0 = chunk[0];
        let b1 = chunk.get(1).copied().unwrap_or(0);
        let b2 = chunk.get(2).copied().unwrap_or(0);
        let n = ((b0 as u32) << 16) | ((b1 as u32) << 8) | b2 as u32;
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

fn webhook_url(channel: &Channel, platform: &str) -> ServiceResult<String> {
    let url = channel
        .room
        .as_deref()
        .map(str::trim)
        .filter(|u| !u.is_empty())
        .ok_or_else(|| {
            ServiceError::invalid(format!(
                "{platform} 渠道需要把群/频道设为 http(s):// 接收地址"
            ))
        })?;
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err(ServiceError::invalid(format!(
            "{platform} Webhook 地址必须以 http:// 或 https:// 开头：{url}"
        )));
    }
    Ok(url.to_string())
}

fn should_notify(kind: &EventKind) -> bool {
    matches!(
        kind,
        EventKind::IssueCreated { .. }
            | EventKind::IssueStateChanged { .. }
            | EventKind::IssueAssigned { .. }
            | EventKind::CommentAdded { .. }
            | EventKind::RunFinished { .. }
            | EventKind::ReviewSubmitted { .. }
            | EventKind::PermissionRequested { .. }
            | EventKind::AutopilotFired { .. }
            | EventKind::OverdueReminder { .. }
    )
}

fn event_type(kind: &EventKind) -> String {
    serde_json::to_value(kind)
        .ok()
        .and_then(|v| {
            v.get("type")
                .and_then(|t| t.as_str())
                .map(str::to_string)
        })
        .unwrap_or_else(|| "event".into())
}

/// 渠道可用 `config.events` 限定只接收哪些事件类型（`*` 表示全部）。
fn channel_allows_event(channel: &Channel, event_type: &str) -> bool {
    let Some(filter) = channel.config.get("events") else {
        return true;
    };
    let matches = |raw: &str| {
        let raw = raw.trim();
        raw == "*" || raw.eq_ignore_ascii_case(event_type)
    };
    match filter {
        Value::Array(items) => items
            .iter()
            .filter_map(Value::as_str)
            .any(matches),
        Value::String(raw) => raw.split(',').any(matches),
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_event_filter() {
        let mut channel = Channel::new(
            teamai_core::ids::WorkspaceId::new(),
            ChannelKind::Webhook,
            "事件过滤",
        );
        assert!(channel_allows_event(&channel, "issue_created"));
        channel.config = json!({"events": ["comment_added", "run_finished"]});
        assert!(!channel_allows_event(&channel, "issue_created"));
        assert!(channel_allows_event(&channel, "comment_added"));
        assert!(channel_allows_event(&channel, "RUN_FINISHED"));
        channel.config = json!({"events": "issue_created, run_finished"});
        assert!(channel_allows_event(&channel, "run_finished"));
        assert!(!channel_allows_event(&channel, "autopilot_fired"));
        channel.config = json!({"events": ["*"]});
        assert!(channel_allows_event(&channel, "anything"));
        channel.config = json!({});
        assert!(channel_allows_event(&channel, "issue_created"));
    }

    #[test]
    fn hmac_and_base64_known_vectors() {
        assert_eq!(base64_encode(b"hello"), "aGVsbG8=");
        // RFC 4231 测试用例 2：key="Jefe", data="what do ya want for nothing?"
        let mac = hmac_sha256(b"Jefe", b"what do ya want for nothing?");
        let hex: String = mac.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            hex,
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn feishu_and_dingtalk_signatures_are_stable() {
        let sign = feishu_sign("1700000000", "secret");
        assert_eq!(sign.len(), 44);
        assert!(sign.ends_with('='));

        let url = dingtalk_signed_url(
            "https://oapi.dingtalk.com/robot/send?access_token=abc",
            "secret",
            1_700_000_000_000,
        );
        assert!(url.starts_with("https://oapi.dingtalk.com/robot/send?access_token=abc&"));
        assert!(url.contains("timestamp=1700000000000&sign="));
        let bare = dingtalk_signed_url("https://example.com/hook", "secret", 1_700_000_000_000);
        assert!(bare.contains("hook?timestamp="));
        assert!(!bare.contains("+"));
        assert!(!bare.contains("%3D%3D&"));
    }
}
