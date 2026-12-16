//! 聊天渠道主动推送。
//!
//! 支持通用 Webhook、Slack/飞书/钉钉/企微群机器人（room 存 Webhook 地址）
//! 与 Telegram（room 存 chat_id，config.token 存 Bot Token，config.api_base 可覆盖 API 地址）。
//! 微信个人号没有官方群机器人出站接口，返回明确错误。

use std::time::Duration;
use std::sync::Arc;

use serde_json::json;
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
            loop {
                match rx.recv().await {
                    Ok(event) => self.dispatch_channel_event(event).await,
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    }

    /// 处理一条事件：筛选关键类型并推给所有启用的可出站渠道。
    pub async fn dispatch_channel_event(&self, event: DomainEvent) {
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
        for channel in channels {
            if !channel.enabled
                || !supports_outbound(channel.kind)
                || channel.room.as_deref().is_none_or(str::is_empty)
            {
                continue;
            }
            let text = event.kind.summary();
            if let Err(error) = self.send_channel_text(&channel, text, Some(&event)).await {
                tracing::warn!(channel = %channel.id, "渠道推送失败：{error}");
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
        self.send_channel_text(&channel, text.into(), None).await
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
                (url, json!({ "msg_type": "text", "content": { "text": text } }))
            }
            ChannelKind::DingTalk => {
                let url = webhook_url(channel, "钉钉")?;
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
            && let Some(secret) = channel
                .config
                .get("secret")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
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
