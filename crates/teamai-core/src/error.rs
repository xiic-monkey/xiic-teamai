use thiserror::Error;

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("非法状态迁移: {from} → {to}")]
    IllegalTransition { from: String, to: String },
    #[error("无效数据: {0}")]
    Invalid(String),
    #[error("{kind} 不存在: {id}")]
    NotFound { kind: &'static str, id: String },
}

impl CoreError {
    pub fn invalid(msg: impl Into<String>) -> Self {
        Self::Invalid(msg.into())
    }

    pub fn not_found(kind: &'static str, id: impl std::fmt::Display) -> Self {
        Self::NotFound {
            kind,
            id: id.to_string(),
        }
    }
}

pub type CoreResult<T> = Result<T, CoreError>;
