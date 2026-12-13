//! 服务运行时的共享状态。
//!
//! `AppState` 被 axum 克隆到每个 handler：里面只有一个 `Arc<Team>` 和一个令牌。
//! 令牌不进日志——`Debug` 手写成掩码，避免 `tracing::debug!("{state:?}")` 漏出去。

use std::sync::Arc;
use teamai_service::Team;

use crate::runtime::RuntimeHub;

#[derive(Clone)]
pub struct AppState {
    pub team: Arc<Team>,
    /// 在线远程 runtime 表（只在内存里）
    pub hub: Arc<RuntimeHub>,
    /// 单令牌，来自启动参数或配置；所有 `/api`、`/ws` 请求都要带上。
    token: Arc<String>,
}

impl AppState {
    pub fn new(team: Arc<Team>, token: impl Into<String>) -> Self {
        Self {
            team,
            hub: Arc::new(RuntimeHub::default()),
            token: Arc::new(token.into()),
        }
    }

    /// 比对令牌。
    pub fn accepts(&self, candidate: &str) -> bool {
        token_matches(&self.token, candidate)
    }
}

/// 内部自用级别的比对：长度不同立刻 false，同长度按位累积差异。
/// 不做完整的常量时间保证，但至少不把长度信息当成匹配。
pub fn token_matches(want: &str, got: &str) -> bool {
    let want = want.as_bytes();
    let got = got.as_bytes();
    if want.len() != got.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in want.iter().zip(got) {
        diff |= a ^ b;
    }
    diff == 0
}

impl std::fmt::Debug for AppState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppState")
            .field("workspace", &self.team.workspace().id.to_string())
            .field("token", &"<redacted>")
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_must_match_exactly() {
        assert!(token_matches("s3cret", "s3cret"));
        assert!(!token_matches("s3cret", "s3cre"));
        assert!(!token_matches("s3cret", "s3cret2"));
        assert!(!token_matches("s3cret", ""));
        assert!(!token_matches("s3cret", "S3CRET"));
    }
}
