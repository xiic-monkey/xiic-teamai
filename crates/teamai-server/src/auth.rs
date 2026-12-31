//! 内部自用级别的鉴权：一个令牌，走 `Authorization: Bearer <token>`。
//!
//! 这是给同一团队内网机器用的，不打算做成多用户体系。令牌从启动参数读，
//! 既不落库也不打日志；比较逻辑见 [`crate::state::token_matches`]。

use axum::extract::{Request, State};
use axum::http::{Method, header, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use teamai_core::ids::{AttachmentId, IssueId, IssueViewId, ProjectId};
use teamai_core::org::Member;
use teamai_core::project::AccessLevel;

use crate::state::AppState;

/// 已认证的当前成员，路由处理函数可通过 `Extension<CurrentMember>` 取用。
#[derive(Clone, Debug)]
pub struct CurrentMember(pub Member);

/// 中间件：没带令牌或令牌不对一律 401；有效令牌再按成员角色做粗粒度授权。
pub async fn guard(State(state): State<AppState>, mut req: Request, next: Next) -> Response {
    let Some(token) = bearer(&req) else {
        return unauthorized();
    };
    let Some(member) = state.authenticate(&token) else {
        return unauthorized();
    };
    if let Some(reason) = authorize(&member, req.method(), req.uri().path()) {
        return forbidden(reason);
    }
    if let Some(reason) = project_gate(&state, &member, req.method(), req.uri().path()) {
        return forbidden(reason);
    }
    req.extensions_mut().insert(CurrentMember(member));
    next.run(req).await
}

fn forbidden(reason: &'static str) -> Response {
    (
        StatusCode::FORBIDDEN,
        axum::Json(serde_json::json!({ "error": reason })),
    )
        .into_response()
}

fn unauthorized() -> Response {
    let mut res = (
        StatusCode::UNAUTHORIZED,
        axum::Json(serde_json::json!({ "error": "令牌无效或缺失" })),
    )
        .into_response();
    res.headers_mut().insert(
        header::WWW_AUTHENTICATE,
        HeaderValue::from_static("Bearer"),
    );
    res
}

/// 粗粒度角色策略：
/// - 所有成员（含 viewer）可读；
/// - viewer 不能写；member 可写任务/评论/派活/评审/聊天/收件箱；
/// - 成员、邀请、令牌、智能体、项目、标签、技能、小队、Autopilot、集成、
///   渠道与运行时探测的管理写操作只给 owner/admin。
fn authorize(member: &teamai_core::org::Member, method: &Method, path: &str) -> Option<&'static str> {
    let write = !matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS);
    // axum 的 nest 在中间件里可能已经把 `/api` 前缀剥掉，这里统一去掉再判断。
    let path = path.strip_prefix("/api").unwrap_or(path);
    let sensitive = path == "/tokens"
        || path.starts_with("/tokens/")
        || path == "/events"
        || (path.starts_with("/projects/") && path.split('/').nth(3) == Some("access"))
        || path.split('/').any(|s| s == "agent-access");
    let admin_path = write && admin_prefix(path);
    if (sensitive || admin_path) && !member.role.can_manage_workspace() {
        return Some("需要管理员权限");
    }
    if write && !member.role.can_write() {
        return Some("当前角色是只读的，不能执行写操作");
    }
    None
}

/// 项目白名单：owner/admin 不受限；普通成员/访客如果项目配置了白名单，
/// 必须显式在名单里，且只读级别不能执行写操作。项目路径与项目下任务路径都生效。
fn project_gate(
    state: &AppState,
    member: &Member,
    method: &Method,
    raw_path: &str,
) -> Option<&'static str> {
    if member.role.can_manage_workspace() {
        return None;
    }
    let path = raw_path.strip_prefix("/api").unwrap_or(raw_path);
    let project_id = if let Some(rest) = path.strip_prefix("/projects/") {
        let seg = rest.split('/').next()?;
        seg.parse::<ProjectId>().ok()?
    } else if let Some(rest) = path.strip_prefix("/issues/by-key/") {
        let key = rest.split('/').next()?;
        state
            .team
            .issue_by_key(key)
            .ok()
            .flatten()?
            .project_id?
    } else if let Some(rest) = path.strip_prefix("/issues/") {
        let seg = rest.split('/').next()?;
        let issue_id = seg.parse::<IssueId>().ok()?;
        state.team.store().get_issue(issue_id).ok().flatten()?.project_id?
    } else if let Some(rest) = path.strip_prefix("/runs/") {
        // 重试/取消/日志等运行级路径也要按所属任务的项目白名单检查，
        // 否则成员可以借运行编号绕开项目访问限制。
        let seg = rest.split('/').next()?;
        let run_id = seg.parse::<teamai_core::ids::RunId>().ok()?;
        let run = state.team.store().get_run(run_id).ok().flatten()?;
        state.team.store().get_issue(run.issue_id).ok().flatten()?.project_id?
    } else if let Some(rest) = path.strip_prefix("/views/") {
        let seg = rest.split('/').next()?;
        let view_id = seg.parse::<IssueViewId>().ok()?;
        state
            .team
            .store()
            .get_issue_view(view_id)
            .ok()
            .flatten()?
            .scope_id?
    } else if let Some(rest) = path.strip_prefix("/attachments/") {
        let seg = rest.split('/').next()?;
        let attachment_id = seg.parse::<AttachmentId>().ok()?;
        let attachment = state
            .team
            .store()
            .get_attachment(attachment_id)
            .ok()
            .flatten()?;
        state
            .team
            .store()
            .get_issue(attachment.issue_id)
            .ok()
            .flatten()?
            .project_id?
    } else {
        return None;
    };
    let entries = state.team.store().list_project_access(project_id).ok()?;
    if entries.is_empty() {
        return None;
    }
    let Some(entry) = entries.iter().find(|a| a.member_id == member.id) else {
        return Some("没有该项目访问权限");
    };
    let write = !matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS);
    if write && entry.level == AccessLevel::Read {
        return Some("该项目只授予只读访问权限");
    }
    None
}

fn admin_prefix(path: &str) -> bool {
    // 项目文档的写权限由项目访问白名单（或工作区角色）决定；
    // 项目本身及访问白名单的写操作才只给管理员。
    if path.starts_with("/projects/") && path.split('/').nth(3) == Some("docs") {
        return false;
    }
    [
        "/members",
        "/invitations",
        "/agents",
        "/projects",
        "/labels",
        "/properties",
        "/skills",
        "/squads",
        "/states",
        "/autopilots",
        "/integrations",
        "/channels",
        "/runtimes/detect",
        "/workspace",
        "/workspaces",
    ]
    .iter()
    .any(|prefix| path == *prefix || path.starts_with(&format!("{prefix}/")))
}

/// 从请求里取令牌：优先 `Authorization: Bearer`，其次 `X-Teamai-Token`
/// （个别客户端不方便改 header 时用后者）。
pub fn bearer(req: &Request) -> Option<String> {
    if let Some(raw) = req.headers().get(header::AUTHORIZATION) {
        let raw = raw.to_str().ok()?;
        let (scheme, token) = raw.split_once(' ')?;
        if scheme.eq_ignore_ascii_case("bearer") {
            let token = token.trim();
            if !token.is_empty() {
                return Some(token.to_string());
            }
        }
    }
    req.headers()
        .get("x-teamai-token")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request as HttpRequest;

    fn req(headers: &[(&str, &str)]) -> Request {
        let mut b = HttpRequest::builder().uri("/api/issues");
        for (k, v) in headers {
            b = b.header(*k, *v);
        }
        b.body(Body::empty()).unwrap()
    }

    #[test]
    fn reads_bearer_scheme_case_insensitively() {
        let r = req(&[("authorization", "Bearer abc")]);
        assert_eq!(bearer(&r).as_deref(), Some("abc"));
        let r = req(&[("authorization", "bearer  abc ")]);
        assert_eq!(bearer(&r).as_deref(), Some("abc"));
    }

    #[test]
    fn rejects_non_bearer_and_empty() {
        let r = req(&[("authorization", "Basic abc")]);
        assert!(bearer(&r).is_none());
        let r = req(&[("authorization", "Bearer ")]);
        assert!(bearer(&r).is_none());
        let r = req(&[]);
        assert!(bearer(&r).is_none());
    }

    #[test]
    fn falls_back_to_custom_header() {
        let r = req(&[("x-teamai-token", "tok")]);
        assert_eq!(bearer(&r).as_deref(), Some("tok"));
    }

    #[test]
    fn role_policy_gates_writes_and_admin_paths() {
        use teamai_core::ids::WorkspaceId;
        use teamai_core::org::{Member, Role};
        let ws = WorkspaceId::new();
        let owner = Member::human(ws, "owner", None, Role::Owner);
        let admin = Member::human(ws, "admin", None, Role::Admin);
        let member = Member::human(ws, "member", None, Role::Member);
        let viewer = Member::human(ws, "viewer", None, Role::Viewer);

        assert!(authorize(&owner, &Method::POST, "/api/tokens").is_none());
        assert!(authorize(&owner, &Method::POST, "/api/agents").is_none());
        assert!(authorize(&admin, &Method::POST, "/api/agents").is_none());
        assert!(authorize(&member, &Method::POST, "/api/agents").is_some());
        assert!(authorize(&member, &Method::POST, "/api/issues").is_none());
        assert!(authorize(&member, &Method::GET, "/api/tokens").is_some());
        assert!(authorize(&viewer, &Method::GET, "/api/issues").is_none());
        assert!(authorize(&viewer, &Method::POST, "/api/issues").is_some());
        assert!(authorize(&admin, &Method::POST, "/api/tokens").is_none());
    }
}
