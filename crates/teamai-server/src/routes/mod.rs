//! 路由表。
//!
//! 一层 `/api` 练习 REST 风格：资源名词复数、动词只在「不能表达成字段变化」时出现
//! （`move`、`dispatch`、`cancel`、`decide`）。所有接口都过 [`crate::auth`]。

pub mod admin;
pub mod agent_access;
pub mod attachments;
pub mod audit;
pub mod batches;
pub mod chat;
pub mod docs;
pub mod inbox;
pub mod integrations;
pub mod issue_labels;
pub mod issues;
pub mod members;
pub mod meta;
pub mod perm;
pub mod project_access;
pub mod properties;
pub mod relations;
pub mod runs;
pub mod search;
pub mod squads;
pub mod subscriptions;
pub mod tokens;
pub mod usage;
pub mod views;
pub mod webhook;
pub mod workflows;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::middleware;
use axum::routing::{delete, get, patch, post};
use serde::Deserialize;

use crate::auth;
use crate::state::AppState;

/// 组装完整的 axum 应用：`/health` 免鉴权，其余 `/api`、`/ws` 都要令牌。
pub fn app(state: AppState) -> Router {
    let api = Router::new()
        .route(
            "/workspace",
            get(meta::workspace).patch(meta::update_workspace),
        )
        .route(
            "/workspaces",
            get(meta::workspaces).post(meta::create_workspace),
        )
        .route("/workspaces/switch", post(meta::switch_workspace))
        .route(
            "/workspaces/{id}",
            delete(meta::delete_workspace).patch(meta::update_workspace_by_id),
        )
        .route("/events", get(audit::list))
        .route("/search", get(search::search))
        .route("/states", get(meta::states).post(meta::create_state))
        .route(
            "/states/{id}",
            axum::routing::patch(meta::update_state).delete(meta::delete_state),
        )
        .route("/states/{id}/move", post(meta::move_state))
        .route("/members", get(meta::members).post(members::create))
        .route(
            "/members/{id}",
            get(members::get)
                .patch(members::update)
                .delete(members::delete),
        )
        .route(
            "/invitations",
            get(members::list_invitations).post(members::create_invitation),
        )
        .route("/invitations/{id}/accept", post(members::accept_invitation))
        .route("/invitations/{id}/revoke", post(members::revoke_invitation))
        .route("/members/{id}/squads", get(squads::member_squads))
        .route(
            "/members/{id}/agent-access",
            get(agent_access::list).post(agent_access::set),
        )
        .route(
            "/members/{id}/agent-access/{agent}",
            delete(agent_access::remove),
        )
        .route("/agents", get(meta::agents).post(admin::create_agent))
        .route("/providers", get(meta::providers))
        .route(
            "/agents/{id}",
            axum::routing::patch(admin::update_agent).delete(admin::delete_agent),
        )
        .route("/projects", get(meta::projects).post(admin::create_project))
        .route(
            "/projects/{id}",
            axum::routing::patch(admin::update_project).delete(admin::delete_project),
        )
        .route(
            "/projects/{id}/docs",
            get(docs::list).post(docs::create),
        )
        .route(
            "/projects/{id}/docs/{doc}",
            get(docs::get).patch(docs::update).delete(docs::delete),
        )
        .route(
            "/projects/{id}/docs/{doc}/revisions",
            get(docs::revisions),
        )
        .route(
            "/projects/{id}/docs/{doc}/revisions/{revision}/restore",
            post(docs::restore),
        )
        .route(
            "/projects/{id}/docs/{doc}/comments",
            get(docs::comments).post(docs::add_comment),
        )
        .route(
            "/projects/{id}/docs/{doc}/comments/{comment}",
            patch(docs::update_comment).delete(docs::delete_comment),
        )
        .route("/projects/{id}/docs/sync", post(docs::sync))
        .route(
            "/projects/{id}/access",
            get(project_access::list).post(project_access::set),
        )
        .route(
            "/projects/{id}/access/{member}",
            delete(project_access::remove),
        )
        .route(
            "/projects/{id}/workflow",
            get(workflows::get_project_workflow)
                .put(workflows::set_project_workflow)
                .delete(workflows::reset_project_workflow),
        )
        .route("/labels", get(meta::labels).post(admin::create_label))
        .route(
            "/labels/{id}",
            axum::routing::patch(admin::update_label).delete(admin::delete_label),
        )
        .route("/properties", get(properties::list).post(properties::create))
        .route(
            "/properties/{id}",
            get(properties::get).patch(properties::update),
        )
        .route("/squads", get(squads::list).post(squads::create))
        .route("/views", get(views::list).post(views::create))
        .route(
            "/views/{id}",
            get(views::get)
                .patch(views::update)
                .delete(views::delete),
        )
        .route("/views/{id}/issues", get(views::issues))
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
        .route("/skills/sync", axum::routing::post(admin::sync_skills))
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
        .route(
            "/autopilots/{id}/rotate-secret",
            post(admin::rotate_autopilot_secret),
        )
        .route("/autopilots/{id}/fires", get(admin::autopilot_fires))
        .route(
            "/integrations",
            get(integrations::list_integrations).post(integrations::create_integration),
        )
        .route(
            "/integrations/{id}",
            get(integrations::get_integration)
                .patch(integrations::update_integration)
                .delete(integrations::delete_integration),
        )
        .route(
            "/channels",
            get(integrations::list_channels).post(integrations::create_channel),
        )
        .route(
            "/channels/{id}",
            get(integrations::get_channel)
                .patch(integrations::update_channel)
                .delete(integrations::delete_channel),
        )
        .route("/channels/{id}/notify", post(integrations::notify_channel))
        .route("/runtimes", get(meta::runtimes))
        .route("/runtimes/detect", post(meta::detect_runtimes))
        .route("/tokens", get(tokens::list).post(tokens::create))
        .route("/tokens/{id}", delete(tokens::delete))
        .route("/issues", get(issues::list).post(issues::create))
        .route("/issues/by-key/{key}", get(issues::by_key))
        .route("/issues/batch", post(batches::batch_update))
        .route("/issues/{id}/subscription", get(subscriptions::get))
        .route(
            "/issues/{id}/subscribe",
            post(subscriptions::subscribe).delete(subscriptions::unsubscribe),
        )
        .route("/issue-batches", get(batches::list))
        .route("/issue-batches/latest", get(batches::latest))
        .route("/issue-batches/{id}/undo", post(batches::undo))
        .route(
            "/issues/{id}",
            get(issues::get)
                .patch(issues::patch)
                .delete(issues::delete),
        )
        .route("/issues/{id}/move", post(issues::move_to))
        .route("/issues/{id}/clone", post(issues::clone_issue))
        .route(
            "/issues/{id}/properties/{property}",
            axum::routing::put(properties::set_issue_value)
                .delete(properties::clear_issue_value),
        )
        .route(
            "/issues/{id}/comments",
            get(issues::comments).post(issues::add_comment),
        )
        .route(
            "/issues/{id}/comments/{comment}",
            axum::routing::patch(issues::update_comment).delete(issues::delete_comment),
        )
        .route(
            "/issues/{id}/attachments",
            get(attachments::list)
                .post(attachments::upload)
                .layer(DefaultBodyLimit::max(
                    teamai_core::attachment::MAX_ATTACHMENT_BYTES + 1024,
                )),
        )
        .route(
            "/issues/{id}/deliverables",
            get(attachments::deliverables),
        )
        .route(
            "/attachments/{id}",
            get(attachments::get).delete(attachments::delete),
        )
        .route("/attachments/{id}/download", get(attachments::download))
        .route("/issues/{id}/runs", get(issues::runs))
        .route("/issues/{id}/activities", get(issues::activities))
        .route("/issues/{id}/subtasks", get(issues::subtasks))
        .route(
            "/issues/{id}/reviews",
            get(issues::reviews).post(issues::review),
        )
        .route(
            "/issues/{id}/pull_requests",
            get(integrations::list_pull_requests).post(integrations::link_pull_request),
        )
        .route(
            "/issues/{id}/pull_requests/{pr}",
            axum::routing::patch(integrations::update_pull_request)
                .delete(integrations::unlink_pull_request),
        )
        .route(
            "/issues/{id}/labels",
            axum::routing::post(issue_labels::add),
        )
        .route(
            "/issues/{id}/labels/{label}",
            delete(issue_labels::remove),
        )
        .route(
            "/issues/{id}/relations",
            get(relations::list).post(relations::add),
        )
        .route(
            "/issues/{id}/relations/{to}",
            delete(relations::remove),
        )
        .route("/issues/{id}/blockers", get(relations::blockers))
        .route("/issues/{id}/dispatch", post(runs::dispatch))
        .route("/runs/active", get(runs::active))
        .route("/runs/{id}/logs", get(runs::logs))
        .route("/runs/{id}/cancel", post(runs::cancel))
        .route("/runs/{id}/retry", post(runs::retry))
        .route("/inbox", get(inbox::list))
        .route("/inbox/unread_count", get(inbox::unread_count))
        .route("/inbox/clear_read", post(inbox::clear_read))
        .route("/inbox/read_all", post(inbox::read_all))
        .route("/inbox/{id}/read", post(inbox::read))
        .route("/inbox/{id}/unread", post(inbox::unread))
        .route("/inbox/{id}", delete(inbox::delete))
        .route("/usage", get(inbox::usage))
        .route("/usage/agents", get(usage::agents))
        .route("/usage/issues", get(usage::issues))
        .route("/usage/issues/{id}", get(usage::issue))
        .route(
            "/chat/threads",
            get(chat::threads).post(chat::create_thread),
        )
        .route(
            "/chat/threads/{id}",
            get(chat::thread).patch(chat::rename).delete(chat::delete),
        )
        .route(
            "/chat/threads/{id}/messages",
            get(chat::messages).post(chat::send),
        )
        .route("/chat/threads/{id}/dispatch", post(chat::dispatch))
        .route("/chat/threads/{id}/active_run", get(chat::active_run))
        .route("/chat/threads/{id}/stop", post(chat::stop))
        .route("/permissions", get(perm::list))
        .route("/permissions/{entry}/decide", post(perm::decide))
        .route("/permissions/{entry}/cancel", post(perm::cancel))
        .layer(middleware::from_fn_with_state(state.clone(), auth::guard));

    Router::new()
        .route("/health", get(meta::health))
        .route("/", get(crate::web::index))
        .route("/app.css", get(crate::web::css))
        .route("/app.js", get(crate::web::js))
        .route("/manifest.webmanifest", get(crate::web::manifest))
        .route("/sw.js", get(crate::web::service_worker))
        .route("/icon.svg", get(crate::web::icon))
        .route("/ws", get(crate::ws::handler))
        .route("/runtime/ws", get(crate::runtime::handler))
        .route("/webhooks/autopilots/{id}", post(webhook::fire_autopilot))
        .route("/webhooks/channels/{id}", post(webhook::ingest_channel))
        .route(
            "/webhooks/channels/{id}/slack",
            post(webhook::ingest_slack),
        )
        .route(
            "/webhooks/channels/{id}/feishu",
            post(webhook::ingest_feishu),
        )
        .route(
            "/webhooks/channels/{id}/dingtalk",
            post(webhook::ingest_dingtalk),
        )
        .route(
            "/webhooks/channels/{id}/telegram",
            post(webhook::ingest_telegram),
        )
        .route(
            "/webhooks/channels/{id}/wecom",
            get(webhook::verify_wecom).post(webhook::ingest_wecom),
        )
        .route(
            "/webhooks/pull-requests/{key}/{number}",
            post(webhook::sync_pull_request),
        )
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
