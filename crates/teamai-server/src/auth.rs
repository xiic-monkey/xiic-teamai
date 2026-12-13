//! 内部自用级别的鉴权：一个令牌，走 `Authorization: Bearer <token>`。
//!
//! 这是给同一团队内网机器用的，不打算做成多用户体系。令牌从启动参数读，
//! 既不落库也不打日志；比较逻辑见 [`crate::state::token_matches`]。

use axum::extract::{Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crate::state::AppState;

/// 中间件：没带令牌或令牌不对一律 401，且响应体不提示任何细节。
pub async fn guard(State(state): State<AppState>, req: Request, next: Next) -> Response {
    if let Some(token) = bearer(&req)
        && state.accepts(&token)
    {
        return next.run(req).await;
    }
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
}
