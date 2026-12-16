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
        self.ingest_pull_request_webhook_auth(
            issue_key,
            number,
            Some(secret),
            None,
            None,
            status,
        )
    }

    /// GitHub 直接 Webhook：用 `X-Hub-Signature-256: sha256=<hex>` 与原始请求体验签。
    pub fn ingest_pull_request_webhook_github(
        &self,
        issue_key: &str,
        number: i64,
        signature: &str,
        raw_body: &str,
        status: Option<PullRequestStatus>,
    ) -> ServiceResult<PullRequest> {
        self.ingest_pull_request_webhook_auth(
            issue_key,
            number,
            None,
            Some(signature),
            Some(raw_body),
            status,
        )
    }

    fn ingest_pull_request_webhook_auth(
        &self,
        issue_key: &str,
        number: i64,
        secret: Option<&str>,
        github_sig: Option<&str>,
        raw_body: Option<&str>,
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
            let authorized = if let Some(sig) = github_sig {
                let expected_sig = github_signature(expected, raw_body.unwrap_or(""));
                secret_matches(&expected_sig, sig.trim())
            } else {
                secret_matches(expected, secret.unwrap_or("").trim())
            };
            if authorized {
                matched = Some(pr.clone());
                break;
            }
        }
        let pr = matched.ok_or_else(|| {
            ServiceError::Forbidden(
                "PR Webhook 密钥/签名不正确，或关联集成未配置 config.webhook_secret/secret".into(),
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

/// GitHub Webhook 签名：`sha256=<hex(hmac_sha256(secret, raw_body))>`。
pub fn github_signature(secret: &str, body: &str) -> String {
    let mac = hmac_sha256(secret.as_bytes(), body.as_bytes());
    format!("sha256={}", hex_encode(&mac))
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

fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    const BLOCK: usize = 64;
    let mut k = [0u8; BLOCK];
    if key.len() > BLOCK {
        let digest = Sha256::digest(key);
        k[..32].copy_from_slice(&digest);
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut inner_pad = [0x36u8; BLOCK];
    let mut outer_pad = [0x5cu8; BLOCK];
    for i in 0..BLOCK {
        inner_pad[i] ^= k[i];
        outer_pad[i] ^= k[i];
    }
    let mut inner = Sha256::new();
    inner.update(inner_pad);
    inner.update(msg);
    let inner_hash = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(outer_pad);
    outer.update(inner_hash);
    let result = outer.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&result);
    out
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn github_signature_known_vector() {
        let mac = hmac_sha256(b"Jefe", b"what do ya want for nothing?");
        assert_eq!(
            hex_encode(&mac),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        assert!(github_signature("secret", "{}").starts_with("sha256="));
    }
}
