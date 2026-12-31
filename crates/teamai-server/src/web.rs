//! 内嵌的响应式 Web 工作台（PWA）。
//!
//! 页面与脚本都通过 `include_str!` 编进服务端二进制，部署时不需要额外的静态目录或
//! 前端构建链。所有业务数据仍然走带令牌鉴权的 `/api/*`，页面本身不包含任何数据。

use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};

const INDEX: &str = include_str!("../web/index.html");
const CSS: &str = include_str!("../web/app.css");
const JS: &str = include_str!("../web/app.js");
const MANIFEST: &str = include_str!("../web/manifest.webmanifest");
const SERVICE_WORKER: &str = include_str!("../web/sw.js");
const ICON: &str = include_str!("../web/icon.svg");

const CSP: &str = "default-src 'self'; connect-src 'self' ws: wss:; \
img-src 'self' data:; style-src 'self' 'unsafe-inline'; script-src 'self'; \
manifest-src 'self'; worker-src 'self'; base-uri 'none'; \
frame-ancestors 'none'; form-action 'self'";

fn asset(body: &'static str, content_type: &'static str, html: bool) -> Response {
    let mut res = body.into_response();
    *res.status_mut() = StatusCode::OK;
    let headers = res.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    if html {
        headers.insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(CSP),
        );
    }
    res
}

pub async fn index() -> Response {
    asset(INDEX, "text/html; charset=utf-8", true)
}

pub async fn css() -> Response {
    asset(CSS, "text/css; charset=utf-8", false)
}

pub async fn js() -> Response {
    asset(JS, "text/javascript; charset=utf-8", false)
}

pub async fn manifest() -> Response {
    asset(MANIFEST, "application/manifest+json; charset=utf-8", false)
}

pub async fn service_worker() -> Response {
    asset(SERVICE_WORKER, "text/javascript; charset=utf-8", false)
}

pub async fn icon() -> Response {
    asset(ICON, "image/svg+xml; charset=utf-8", false)
}
