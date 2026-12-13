//! 路由表。
//!
//! 一层 `/api` 练习 REST 风格：资源名词复数、动词只在「不能表达成字段变化」时出现
//! （`move`、`dispatch`、`cancel`、`decide`）。所有接口都过 [`crate::auth`]。

pub mod chat;
pub mod inbox;
pub mod issues;
pub mod meta;
pub mod perm;
pub mod runs;

use axum::Router;
use axum::middleware;
use axum::routing::{get, post};

use crate::auth;
use crate::state::AppState;

/// 组装完整的 axum 应用：`/health` 免鉴权，其余 `/api`、`/ws` 都要令牌。
pub fn app(state: AppState) -> Router {
    let api = Router::new()
        .route("/workspace", get(meta::workspace))
        .route("/states", get(meta::states))
        .route("/members", get(meta::members))
        .route("/agents", get(meta::agents))
        .route("/projects", get(meta::projects))
        .route("/labels", get(meta::labels))
        .route("/squads", get(meta::squads))
        .route("/skills", get(meta::skills))
        .route("/runtimes", get(meta::runtimes))
        .route("/issues", get(issues::list).post(issues::create))
        .route("/issues/by-key/{key}", get(issues::by_key))
        .route(
            "/issues/{id}",
            get(issues::get)
                .patch(issues::patch)
                .delete(issues::delete),
        )
        .route("/issues/{id}/move", post(issues::move_to))
        .route(
            "/issues/{id}/comments",
            get(issues::comments).post(issues::add_comment),
        )
        .route("/issues/{id}/runs", get(issues::runs))
        .route("/issues/{id}/activities", get(issues::activities))
        .route(
            "/issues/{id}/reviews",
            get(issues::reviews).post(issues::review),
        )
        .route("/issues/{id}/dispatch", post(runs::dispatch))
        .route("/runs/active", get(runs::active))
        .route("/runs/{id}/logs", get(runs::logs))
        .route("/runs/{id}/cancel", post(runs::cancel))
        .route("/inbox", get(inbox::list))
        .route("/inbox/unread_count", get(inbox::unread_count))
        .route("/inbox/read_all", post(inbox::read_all))
        .route("/inbox/{id}/read", post(inbox::read))
        .route("/usage", get(inbox::usage))
        .route(
            "/chat/threads",
            get(chat::threads).post(chat::create_thread),
        )
        .route("/chat/threads/{id}", get(chat::thread))
        .route(
            "/chat/threads/{id}/messages",
            get(chat::messages).post(chat::send),
        )
        .route("/chat/threads/{id}/dispatch", post(chat::dispatch))
        .route("/permissions", get(perm::list))
        .route("/permissions/{entry}/decide", post(perm::decide))
        .route("/permissions/{entry}/cancel", post(perm::cancel))
        .layer(middleware::from_fn_with_state(state.clone(), auth::guard));

    Router::new()
        .route("/health", get(meta::health))
        .route("/ws", get(crate::ws::handler))
        .route("/runtime/ws", get(crate::runtime::handler))
        .nest("/api", api)
        .with_state(state)
}

/// 查询串里的布尔开关。`1` / `true` / `yes` 都算真，其余算假，
/// 省得客户端因为拼 `?open_only=1` 还是 `=true` 踩坑。
pub(crate) fn flag(raw: Option<&str>) -> bool {
    matches!(
        raw.map(|s| s.trim().to_ascii_lowercase()).as_deref(),
        Some("1") | Some("true") | Some("yes") | Some("on")
    )
}

/// 列表条数：默认值兜底，并压到上限，避免一个请求把整库拖出来。
pub(crate) fn clamp_limit(raw: Option<usize>, default: usize, max: usize) -> usize {
    raw.unwrap_or(default).clamp(1, max)
}

/// 请求体里的字符串：空串和「没传」一样对待，省得每个字段写一遍 `trim`。
pub(crate) fn non_empty_str(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then_some(trimmed)
}

pub(crate) fn non_empty(raw: &Option<String>) -> Option<&str> {
    raw.as_deref().and_then(non_empty_str)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flag_accepts_common_spellings() {
        assert!(flag(Some("1")));
        assert!(flag(Some("true")));
        assert!(flag(Some("YES")));
        assert!(!flag(Some("0")));
        assert!(!flag(Some("false")));
        assert!(!flag(None));
    }

    #[test]
    fn limit_is_clamped() {
        assert_eq!(clamp_limit(None, 50, 500), 50);
        assert_eq!(clamp_limit(Some(0), 50, 500), 1);
        assert_eq!(clamp_limit(Some(9999), 50, 500), 500);
        assert_eq!(clamp_limit(Some(20), 50, 500), 20);
    }
}
