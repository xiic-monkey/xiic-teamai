//! HTTP 层的统一错误出口。
//!
//! 服务层的 [`ServiceError`] 直接映射成状态码：找不到 → 404、状态迁移不合法 → 409、
//! 参数不对 → 400，其余 500。响应体固定 `{"error": "..."}`，
//! 客户端只需要看一个字段，不用分辨内部错误类型。

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::json;
use teamai_core::error::CoreError;
use teamai_service::ServiceError;

#[derive(Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub message: String,
}

impl ApiError {
    pub fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }

    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, message)
    }

    pub fn unauthorized() -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "令牌无效或缺失")
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}", self.status.as_u16(), self.message)
    }
}

impl std::error::Error for ApiError {}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(json!({ "error": self.message }))).into_response()
    }
}

impl From<ServiceError> for ApiError {
    fn from(e: ServiceError) -> Self {
        let status = match &e {
            ServiceError::NotFound { .. } => StatusCode::NOT_FOUND,
            ServiceError::Busy => StatusCode::CONFLICT,
            ServiceError::Conflict(_) => StatusCode::CONFLICT,
            ServiceError::Forbidden(_) => StatusCode::FORBIDDEN,
            ServiceError::Invalid(_) => StatusCode::BAD_REQUEST,
            ServiceError::Core(CoreError::NotFound { .. }) => StatusCode::NOT_FOUND,
            ServiceError::Core(CoreError::IllegalTransition { .. }) => StatusCode::CONFLICT,
            ServiceError::Core(CoreError::Invalid(_)) => StatusCode::BAD_REQUEST,
            ServiceError::Store(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };
        Self::new(status, e.to_string())
    }
}

impl From<teamai_store::StoreError> for ApiError {
    fn from(e: teamai_store::StoreError) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
    }
}

/// 解析路径/查询里的短 ID 或完整 UUID，失败按 400 报，而不是变成 500。
pub fn parse_id<T>(raw: &str, what: &str) -> Result<T, ApiError>
where
    T: std::str::FromStr,
    T::Err: std::fmt::Display,
{
    raw.parse()
        .map_err(|e| ApiError::bad_request(format!("{what} 编号无效：{raw}（{e}）")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn not_found_maps_to_404() {
        let e = ApiError::from(ServiceError::not_found("任务", "iss_x"));
        assert_eq!(e.status, StatusCode::NOT_FOUND);
    }

    #[test]
    fn illegal_transition_maps_to_409() {
        let e = ApiError::from(ServiceError::Core(CoreError::IllegalTransition {
            from: "done".into(),
            to: "todo".into(),
        }));
        assert_eq!(e.status, StatusCode::CONFLICT);
    }

    #[test]
    fn bad_id_is_a_400_not_a_panic() {
        let e = parse_id::<teamai_core::ids::IssueId>("nope", "任务").unwrap_err();
        assert_eq!(e.status, StatusCode::BAD_REQUEST);
    }
}
