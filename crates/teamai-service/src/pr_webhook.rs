//! PR Webhook 入站同步：外部代码托管平台把合并请求状态推回来。
//!
//! 路由按任务编号 + PR 编号定位；密钥从 PR 关联集成的
//! `config.webhook_secret`（或 `config.secret`）读取，常量时间比较。

use crate::{ServiceError, ServiceResult, Team};
use teamai_core::integration::{PullRequest, PullRequestStatus};

impl Team {
    pub fn ingest_pull_request_webhook(
        &self,
        issue_key: &str,
        number: i64,
        secret: &str,
        status: Option<PullRequestStatus>,
    ) -> ServiceResult<PullRequest> {
        if number <= 0 {
            return Err(ServiceError::invalid("PR 编号必须是正整数"));
        }
        let issue = self
            .issue_by_key(issue_key)?
            .ok_or_else(|| ServiceError::not_found("任务", issue_key))?;
        let candidates: Vec<PullRequest> = self
            .pull_requests(issue.id)?
            .into_iter()
            .filter(|pr| pr.number == number)
            .collect();
        if candidates.is_empty() {
            return Err(ServiceError::not_found(
                "合并请求",
                format!("{issue_key}#{number}"),
            ));
        }
        let mut matched = None;
        for pr in &candidates {
            let Some(integration_id) = pr.integration_id else {
                continue;
            };
            let Ok(integration) = self.integration(integration_id) else {
                continue;
            };
            let Some(expected) = integration
                .config
                .get("webhook_secret")
                .or_else(|| integration.config.get("secret"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            if secret_matches(expected, secret.trim()) {
                matched = Some(pr.clone());
                break;
            }
        }
        let pr = matched.ok_or_else(|| {
            ServiceError::Forbidden(
                "PR Webhook 密钥不正确，或关联集成未配置 config.webhook_secret/secret".into(),
            )
        })?;
        let status = status
            .ok_or_else(|| ServiceError::invalid("必须提供 status 或 GitHub pull_request 负载"))?;
        if pr.status == status {
            return Ok(pr);
        }
        self.update_pull_request_status(issue.id, pr.id, status)
    }
}

fn secret_matches(want: &str, got: &str) -> bool {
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
