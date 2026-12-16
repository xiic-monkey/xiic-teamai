//! 聊天渠道主动推送：目前实现通用 Webhook 出站。
//!
//! 其他平台（Slack/飞书/钉钉/企微/Telegram/微信）各自的签名与消息结构
//! 仍由外部接入，这里先提供可验证的通用 Webhook 通道。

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

    /// 处理一条事件：筛选关键类型并推给所有启用的 Webhook 渠道。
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
                || channel.kind != ChannelKind::Webhook
                || channel.room.as_deref().is_none_or(str::is_empty)
            {
                continue;
            }
            let text = event.kind.summary();
            if let Err(error) = self.send_channel_text(&channel, text, Some(&event)).await {
                tracing::warn!(channel = %channel.id, "Webhook 推送失败：{error}");
            }
        }
    }

    /// 手动向一个 Webhook 渠道推送一段文本（不要求渠道处于启用状态）。
    pub async fn notify_channel(
        &self,
        id: ChannelId,
        text: impl Into<String>,
    ) -> ServiceResult<()> {
        let channel = self.channel(id)?;
        self.send_channel_text(&channel, text.into(), None).await
    }

    /// 发送一条 Webhook 消息。自动通知器会在事件触发时调用。
    pub async fn send_channel_text(
        &self,
        channel: &Channel,
        text: String,
        event: Option<&DomainEvent>,
    ) -> ServiceResult<()> {
        if channel.kind != ChannelKind::Webhook {
            return Err(ServiceError::invalid(
                "当前只支持 Webhook 渠道主动推送（其他平台待接入各自签名协议）",
            ));
        }
        let text = text.trim().to_string();
        if text.is_empty() {
            return Err(ServiceError::invalid("推送内容不能为空"));
        }
        let url = channel
            .room
            .as_deref()
            .map(str::trim)
            .filter(|u| !u.is_empty())
            .ok_or_else(|| {
                ServiceError::invalid("Webhook 渠道需要把群/频道设为 http(s):// 接收地址")
            })?;
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return Err(ServiceError::invalid(format!(
                "Webhook 地址必须以 http:// 或 https:// 开头：{url}"
            )));
        }
        let workspace = self.workspace();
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
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
            .map_err(|e| ServiceError::invalid(format!("Webhook 客户端初始化失败：{e}")))?;
        let mut req = client.post(url).json(&payload);
        if let Some(secret) = channel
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
            .map_err(|e| ServiceError::invalid(format!("Webhook 发送失败：{e}")))?;
        if !response.status().is_success() {
            return Err(ServiceError::invalid(format!(
                "Webhook 返回 {}",
                response.status()
            )));
        }
        Ok(())
    }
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
