//! 路由表。
//!
//! 一层 `/api` 练习 REST 风格：资源名词复数、动词只在「不能表达成字段变化」时出现
//! （`move`、`dispatch`、`cancel`、`decide`）。所有接口都过 [`crate::auth`]。

pub mod admin;
pub mod chat;
pub mod inbox;
pub mod issues;
pub mod meta;
pub mod perm;
pub mod runs;
pub mod squads;

use axum::Router;
use axum::middleware;
use axum::routing::{delete, get, post};
use serde::Deserialize;

use crate::auth;
use crate::state::AppState;

/// 组装完整的 axum 应用：`/health` 免鉴权，其余 `/api`、`/ws` 都要令牌。
pub fn app(state: AppState) -> Router {
    let api = Router::new()
        .route("/workspace", get(meta::workspace))
        .route("/states", get(meta::states))
        .route("/members", get(meta::members))
        .route("/members/{id}/squads", get(squads::member_squads))
        .route("/agents", get(meta::agents).post(admin::create_agent))
        .route(
            "/agents/{id}",
            axum::routing::patch(admin::update_agent).delete(admin::delete_agent),
        )
        .route("/projects", get(meta::projects).post(admin::create_project))
        .route(
            "/projects/{id}",
            axum::routing::patch(admin::update_project).delete(admin::delete_project),
        )
        .route("/labels", get(meta::labels).post(admin::create_label))
        .route(
            "/labels/{id}",
            axum::routing::patch(admin::update_label).delete(admin::delete_label),
        )
        .route("/squads", get(squads::list).post(squads::create))
        .route(
            "/squads/{id}",
            get(squads::get)
                .patch(squads::update)
                .delete(squads::delete),
        )
        .route(
            "/squads/{id}/members",
            get(squads::members).post(squads::add_member),
        )
        .route(
            "/squads/{id}/members/{member}",
            delete(squads::remove_member),
        )
        .route("/skills", get(meta::skills).post(admin::create_skill))
        .route(
            "/skills/{id}",
            axum::routing::patch(admin::update_skill).delete(admin::delete_skill),
        )
        .route(
            "/autopilots",
            get(admin::list_autopilots).post(admin::create_autopilot),
        )
        .route(
            "/autopilots/{id}",
            axum::routing::patch(admin::update_autopilot).delete(admin::delete_autopilot),
        )
        .route("/autopilots/{id}/fire", post(admin::fire_autopilot))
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

/// 区分「字段没传」和「字段传了 null」。
pub(crate) fn double_option<'de, D, T>(de: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::Deserialize<'de>,
{
    Option::<T>::deserialize(de).map(Some)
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
