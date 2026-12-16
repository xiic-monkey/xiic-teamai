//! 事件 → Webhook 渠道自动推送。
//!
//! 只推「需要人知道」的关键事件，跳过输出/思考/工具调用等高频事件。

use std::sync::Arc;

use teamai_core::event::{DomainEvent, EventKind};
use teamai_core::integration::ChannelKind;
use teamai_service::Team;
use tokio::sync::broadcast;

/// 订阅事件总线并启动后台通知循环。
///
/// 在 `app()` 里调用；没有 tokio runtime 时（例如同步装配 router）跳过。
pub fn spawn(team: Arc<Team>) {
    let rx = team.store().subscribe();
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn(run(team, rx));
    }
}

async fn run(team: Arc<Team>, mut rx: broadcast::Receiver<DomainEvent>) {
    loop {
        let event = match rx.recv().await {
            Ok(event) => event,
            Err(broadcast::error::RecvError::Lagged(_)) => continue,
            Err(broadcast::error::RecvError::Closed) => break,
        };
        if !should_notify(&event.kind) {
            continue;
        }
        let channels = match team.channels() {
            Ok(channels) => channels,
            Err(error) => {
                tracing::warn!("读取渠道失败：{error}");
                continue;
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
            if let Err(error) = team.send_channel_text(&channel, text, Some(&event)).await {
                tracing::warn!(channel = %channel.id, "Webhook 推送失败：{error}");
            }
        }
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
