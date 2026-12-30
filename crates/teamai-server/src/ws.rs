//! WebSocket 事件推送。
//!
//! 一条连接就是一个 [`DomainEvent`] 订阅者：任务变了、日志来了、权限卡弹出来了，
//! 全部从这里推给客户端，客户端不需要轮询。令牌放在查询串里，
//! 因为浏览器的 `WebSocket` 构造函数无法自定义 header。

use std::sync::Arc;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::json;
use teamai_service::Team;
use tokio::sync::broadcast::error::RecvError;

use crate::state::AppState;

#[derive(Debug, Deserialize)]
pub struct WsQuery {
    pub token: Option<String>,
}

pub async fn handler(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
    Query(q): Query<WsQuery>,
) -> Response {
    match q
        .token
        .as_deref()
        .and_then(|token| state.authenticate(token))
    {
        Some(member) => {
            ws.on_upgrade(move |socket| session(socket, state.team.clone(), member.id))
        }
        None => (
            StatusCode::UNAUTHORIZED,
            axum::Json(json!({ "error": "令牌无效或缺失" })),
        )
            .into_response(),
    }
}

async fn session(
    socket: WebSocket,
    team: Arc<Team>,
    viewer: teamai_core::ids::MemberId,
) {
    let (mut sink, mut stream) = socket.split();
    let mut rx = team.subscribe();

    let hello = json!({
        "type": "hello",
        "workspace": team.workspace().id.to_string(),
    });
    if sink.send(Message::Text(hello.to_string().into())).await.is_err() {
        return;
    }

    loop {
        tokio::select! {
            event = rx.recv() => match event {
                Ok(ev) => {
                    if ev.private_to.is_some_and(|p| p != viewer) {
                        continue;
                    }
                    let Ok(text) = serde_json::to_string(&ev) else { continue };
                    if sink.send(Message::Text(text.into())).await.is_err() {
                        break;
                    }
                }
                Err(RecvError::Lagged(skipped)) => {
                    // 客户端读得太慢：告诉它丢了多少，让它自己拉一次全量对齐
                    let note = json!({ "type": "lagged", "skipped": skipped });
                    if sink.send(Message::Text(note.to_string().into())).await.is_err() {
                        break;
                    }
                }
                Err(RecvError::Closed) => break,
            },
            incoming = stream.next() => match incoming {
                Some(Ok(Message::Close(_))) | None => break,
                Some(Ok(Message::Ping(payload))) => {
                    if sink.send(Message::Pong(payload)).await.is_err() {
                        break;
                    }
                }
                // 客户端不该往这条连接写东西，忽略即可
                Some(Ok(_)) => {}
                Some(Err(_)) => break,
            },
        }
    }
}
