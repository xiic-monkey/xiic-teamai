//! teamai-server：把本机的团队能力暴露成 HTTP + WebSocket 服务。
//!
//! 目标是把 teamai 从「单机工具」变成「团队共享工作台」：GUI、CLI、另一台机器上的
//! runtime，全都能通过这一层访问同一份任务数据。
//!
//! - HTTP 层只用 axum + tokio + serde，不引入 ORM 或状态机框架
//! - 鉴权是内部自用级别：一个令牌，见 [`auth`]
//! - 事件流是一条 WebSocket，把 [`teamai_core::event::DomainEvent`] 原样推出去，见 [`ws`]
//! - 权限请求能通过 HTTP 回复并放行运行，见 [`routes::perm`]
//!
//! 业务逻辑一律走 `teamai-service`，这一层只做协议转换，不直接写库。

mod auth;
pub mod error;
pub mod routes;
pub mod runtime;
pub mod state;
pub mod ws;

pub use error::ApiError;
pub use state::AppState;

use std::sync::Arc;
use teamai_service::Team;

/// 组装应用但不监听：测试可以直接拿去 `oneshot` 或绑到随机端口。
pub fn app(team: Arc<Team>, token: impl Into<String>) -> axum::Router {
    routes::app(AppState::new(team, token))
}

/// 监听并阻塞到 ctrl-c。
pub async fn serve(team: Arc<Team>, addr: &str, token: impl Into<String>) -> std::io::Result<()> {
    let listener = tokio::net::TcpListener::bind(addr).await?;
    serve_with_listener(team, listener, token).await
}

/// 用已经绑定好的监听器提供服务。
///
/// 拆出来是为了让调用方自己掌握端口：绑定失败时它还没「开始监听」，
/// 不该先把地址报出去。
pub async fn serve_with_listener(
    team: Arc<Team>,
    listener: tokio::net::TcpListener,
    token: impl Into<String>,
) -> std::io::Result<()> {
    let router = app(team, token);
    let local = listener.local_addr()?;
    tracing::info!(%local, "teamai serve 已启动");
    axum::serve(listener, router)
        .with_graceful_shutdown(shutdown_signal())
        .await
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
    tracing::info!("收到中断信号，关闭服务");
}
