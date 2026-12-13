//! 远程 runtime 的连接管理。
//!
//! 一台远程机器上的 daemon 通过 `/runtime/ws` 连上来，第一条消息自报家门
//! （[`RuntimeHello`]），之后它就是这条连接对应的 runtime：
//!
//! - 服务端要派活时，把 [`ServerToRuntime::StartRun`] 推进它的发送队列
//! - daemon 发权限请求时，这里登记到 [`PermissionBroker`]，于是 HTTP 的
//!   `/api/permissions/{id}/decide` 能直接放行远程运行
//! - daemon 回传结果时，交给 [`teamai_service::Team::apply_run_report`] 落库
//!
//! 连接断开就标离线并广播；任务不会因此丢——运行记录早已落库，
//! 人可以在界面上看到它是「运行中断」还是等重派。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use futures_util::{SinkExt, StreamExt};
use serde_json::json;
use teamai_core::agent::RuntimeStatus;
use teamai_core::event::{DomainEvent, EventKind, PermissionPrompt};
use teamai_core::ids::RuntimeId;
use teamai_core::wire::{RuntimeHello, RuntimeToServer, ServerToRuntime, WireDecision};
use tokio::sync::mpsc;

use crate::state::AppState;
use crate::ws::WsQuery;

/// 一条已连上的 runtime 连接。
#[derive(Clone)]
struct Conn {
    tx: mpsc::UnboundedSender<ServerToRuntime>,
    providers: Vec<String>,
}

/// 在线的 runtime 表。只有内存态：连接没了就是没了，不需要落库。
#[derive(Default)]
pub struct RuntimeHub {
    inner: Mutex<HashMap<RuntimeId, Conn>>,
}

impl RuntimeHub {
    fn insert(&self, id: RuntimeId, conn: Conn) {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, conn);
    }

    fn remove(&self, id: RuntimeId) {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id);
    }

    /// 往指定 runtime 推一条消息。返回是否推成功（没连上就是 false）。
    pub fn send(&self, id: RuntimeId, msg: ServerToRuntime) -> bool {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        match guard.get(&id) {
            Some(conn) => conn.tx.send(msg).is_ok(),
            None => false,
        }
    }

    /// 这台 runtime 声明能跑哪些 provider。
    pub fn providers(&self, id: RuntimeId) -> Option<Vec<String>> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&id)
            .map(|c| c.providers.clone())
    }

    pub fn is_connected(&self, id: RuntimeId) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&id)
    }
}

/// `/runtime/ws?token=...`：daemon 专用入口。
pub async fn handler(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
    Query(q): Query<WsQuery>,
) -> Response {
    match q.token {
        Some(token) if state.accepts(&token) => {
            ws.on_upgrade(move |socket| session(socket, state))
        }
        _ => (
            StatusCode::UNAUTHORIZED,
            axum::Json(json!({ "error": "令牌无效或缺失" })),
        )
            .into_response(),
    }
}

async fn session(socket: WebSocket, state: AppState) {
    let (mut sink, mut stream) = socket.split();

    // 第一条必须自报家门，否则这条连接没法用
    let Some(Ok(Message::Text(text))) = stream.next().await else {
        return;
    };
    let hello: RuntimeHello = match serde_json::from_str(text.as_str()) {
        Ok(RuntimeToServer::Register(h)) => h,
        Ok(_) => {
            tracing::warn!("runtime 连接第一条消息不是 register，拒绝");
            return;
        }
        Err(_) => {
            tracing::warn!("runtime 注册消息解析失败，拒绝");
            return;
        }
    };

    let runtime = match state.team.register_runtime(
        hello.runtime_id,
        &hello.name,
        &hello.host,
        &hello.providers,
    ) {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(error = %e, "登记 runtime 失败");
            return;
        }
    };
    tracing::info!(runtime = %runtime.id, name = %runtime.name, "远程 runtime 已连接");

    let (tx, mut rx) = mpsc::unbounded_channel::<ServerToRuntime>();
    state.hub.insert(
        runtime.id,
        Conn {
            tx: tx.clone(),
            providers: hello.providers.clone(),
        },
    );

    loop {
        tokio::select! {
            out = rx.recv() => {
                let Some(msg) = out else { break };
                let Ok(text) = serde_json::to_string(&msg) else { continue };
                if sink.send(Message::Text(text.into())).await.is_err() {
                    break;
                }
            }
            incoming = stream.next() => match incoming {
                Some(Ok(Message::Text(text))) => {
                    if let Ok(msg) = serde_json::from_str::<RuntimeToServer>(text.as_str()) {
                        on_message(&state, runtime.id, msg, &tx).await;
                    }
                }
                Some(Ok(Message::Ping(p))) => {
                    if sink.send(Message::Pong(p)).await.is_err() {
                        break;
                    }
                }
                Some(Ok(Message::Close(_))) | None => break,
                Some(Ok(_)) => {}
                Some(Err(_)) => break,
            },
        }
    }

    state.hub.remove(runtime.id);
    let _ = state
        .team
        .mark_runtime(runtime.id, RuntimeStatus::Offline);
    tracing::info!(runtime = %runtime.id, "远程 runtime 断开");
}

/// 处理一条 runtime 消息。
async fn on_message(
    state: &AppState,
    runtime_id: RuntimeId,
    msg: RuntimeToServer,
    tx: &mpsc::UnboundedSender<ServerToRuntime>,
) {
    match msg {
        RuntimeToServer::Register(_) => {
            tracing::warn!("重复注册，忽略");
        }
        RuntimeToServer::Heartbeat { .. } => {
            // 心跳只用来证明「还活着」；在线态由连接本身维护
        }
        RuntimeToServer::Status { status } => {
            let _ = state.team.mark_runtime(runtime_id, status);
        }
        RuntimeToServer::PermissionAsked { prompt } => {
            offer_permission(state, prompt, tx.clone());
        }
        RuntimeToServer::RunReport(report) => {
            if let Err(e) = state.team.apply_run_report(report) {
                tracing::warn!(error = %e, "远程运行结果落库失败");
            }
        }
    }
}

/// 把远程的权限请求登记到全局 broker，等用户点完后把决定发回 daemon。
///
/// 这条链路和本机运行完全一致：`entry_id` 由 broker 全局发号，
/// HTTP 的 `/api/permissions/{entry_id}/decide` 不需要知道运行在哪台机器上。
fn offer_permission(
    state: &AppState,
    prompt: PermissionPrompt,
    tx: mpsc::UnboundedSender<ServerToRuntime>,
) {
    let team = state.team.clone();
    let request_id = prompt.request_id.clone();
    let run_id = prompt.run_id;
    let issue_id = prompt.issue_id;
    let options = prompt.options.clone();

    let (entry_id, rx) = team.perms().offer(&prompt);
    let announced = PermissionPrompt {
        entry_id,
        ..prompt
    };
    let _ = team.store().publish(
        DomainEvent::new(
            team.workspace().id,
            EventKind::PermissionRequested {
                prompt: announced,
            },
        )
        .with_issue(issue_id)
        .with_run(run_id),
    );

    tokio::spawn(async move {
        let decision = rx
            .await
            .unwrap_or(teamai_acp::PermissionDecision::Cancel);
        let wire = match &decision {
            teamai_acp::PermissionDecision::Select(option_id) => WireDecision::Select {
                option_id: option_id.clone(),
            },
            teamai_acp::PermissionDecision::Cancel => WireDecision::Cancel,
        };
        let approved = wire.is_allow(&options);
        let _ = tx.send(ServerToRuntime::PermissionDecision {
            request_id,
            decision: wire,
        });
        let _ = team.store().publish(
            DomainEvent::new(
                team.workspace().id,
                EventKind::PermissionResolved {
                    entry_id,
                    approved,
                    remember: false,
                },
            )
            .with_issue(issue_id)
            .with_run(run_id),
        );
    });
}

/// 供 `/api/runtimes` 用：给每条记录补一个「当前是否连着」。
pub fn describe(runtimes: Vec<teamai_core::agent::Runtime>, hub: &Arc<RuntimeHub>) -> Vec<serde_json::Value> {
    runtimes
        .into_iter()
        .map(|r| {
            let mut v = serde_json::to_value(&r).unwrap_or_else(|_| json!({}));
            if let Some(obj) = v.as_object_mut() {
                obj.insert("connected".into(), json!(hub.is_connected(r.id)));
            }
            v
        })
        .collect()
}
