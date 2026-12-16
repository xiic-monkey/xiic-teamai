//! 外部集成、聊天渠道与任务 PR 回链。
//!
//! 本轮只做配置对象与 PR 关联的增删改查，不实现 OAuth、拉取 PR 或向群推送消息。
//! token / webhook 密钥等敏感信息刻意不放进 `config`，这里只存非敏感参数。

use crate::{ServiceError, ServiceResult, Team};
use serde_json::Value;
use teamai_core::ids::{ChannelId, IntegrationId, IssueId, PullRequestId};
use teamai_core::integration::{
    Channel, Integration, PullRequest, PullRequestStatus,
};

fn clean_name(raw: &str, what: &str) -> ServiceResult<String> {
    let name = raw.trim().to_string();
    if name.is_empty() {
        return Err(ServiceError::invalid(format!("{what}名字不能为空")));
    }
    Ok(name)
}

fn clean_opt(raw: Option<String>) -> Option<String> {
    raw.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn clean_config(config: Value) -> ServiceResult<Value> {
    if config.is_object() {
        Ok(config)
    } else {
        Err(ServiceError::invalid("config 必须是 JSON 对象"))
    }
}

impl Team {
    // ------------------------------------------------------------ 集成

    pub fn integration(&self, id: IntegrationId) -> ServiceResult<Integration> {
        self.integrations()?
            .into_iter()
            .find(|i| i.id == id)
            .ok_or_else(|| ServiceError::not_found("集成", id))
    }

    pub fn create_integration(&self, mut integration: Integration) -> ServiceResult<Integration> {
        integration.workspace_id = self.workspace().id;
        integration.name = clean_name(&integration.name, "集成")?;
        integration.base_url = clean_opt(integration.base_url);
        integration.config = clean_config(integration.config)?;
        self.store().insert_integration(&integration)?;
        Ok(integration)
    }

    pub fn update_integration(&self, mut integration: Integration) -> ServiceResult<Integration> {
        let existing = self.integration(integration.id)?;
        integration.workspace_id = existing.workspace_id;
        integration.created_at = existing.created_at;
        integration.name = clean_name(&integration.name, "集成")?;
        integration.base_url = clean_opt(integration.base_url);
        integration.config = clean_config(integration.config)?;
        self.store().update_integration(&integration)?;
        Ok(integration)
    }

    pub fn delete_integration(&self, id: IntegrationId) -> ServiceResult<()> {
        if !self.store().delete_integration(id)? {
            return Err(ServiceError::not_found("集成", id));
        }
        Ok(())
    }

    // ------------------------------------------------------------ 渠道

    pub fn channel(&self, id: ChannelId) -> ServiceResult<Channel> {
        self.channels()?
            .into_iter()
            .find(|c| c.id == id)
            .ok_or_else(|| ServiceError::not_found("渠道", id))
    }

    pub fn create_channel(&self, mut channel: Channel) -> ServiceResult<Channel> {
        channel.workspace_id = self.workspace().id;
        channel.name = clean_name(&channel.name, "渠道")?;
        channel.room = clean_opt(channel.room);
        channel.config = clean_config(channel.config)?;
        self.store().insert_channel(&channel)?;
        Ok(channel)
    }

    pub fn update_channel(&self, mut channel: Channel) -> ServiceResult<Channel> {
        let existing = self.channel(channel.id)?;
        channel.workspace_id = existing.workspace_id;
        channel.created_at = existing.created_at;
        channel.name = clean_name(&channel.name, "渠道")?;
        channel.room = clean_opt(channel.room);
        channel.config = clean_config(channel.config)?;
        self.store().update_channel(&channel)?;
        Ok(channel)
    }

    pub fn delete_channel(&self, id: ChannelId) -> ServiceResult<()> {
        if !self.store().delete_channel(id)? {
            return Err(ServiceError::not_found("渠道", id));
        }
        Ok(())
    }

    // ------------------------------------------------------------ PR 回链

    pub fn pull_requests(&self, issue_id: IssueId) -> ServiceResult<Vec<PullRequest>> {
        let _ = self.issue(issue_id)?;
        Ok(self.store().list_pull_requests(issue_id)?)
    }

    pub fn pull_request(
        &self,
        issue_id: IssueId,
        pr_id: PullRequestId,
    ) -> ServiceResult<PullRequest> {
        self.pull_requests(issue_id)?
            .into_iter()
            .find(|p| p.id == pr_id)
            .ok_or_else(|| ServiceError::not_found("合并请求", pr_id))
    }

    pub fn link_pull_request(&self, mut pr: PullRequest) -> ServiceResult<PullRequest> {
        let _ = self.issue(pr.issue_id)?;
        if let Some(integration_id) = pr.integration_id {
            let _ = self.integration(integration_id)?;
        }
        pr.provider = pr.provider.trim().to_string();
        if pr.provider.is_empty() {
            return Err(ServiceError::invalid("PR 的 provider 不能为空"));
        }
        if pr.number <= 0 {
            return Err(ServiceError::invalid("PR 编号必须是正整数"));
        }
        pr.url = pr.url.trim().to_string();
        if pr.url.is_empty() {
            return Err(ServiceError::invalid("PR 链接不能为空"));
        }
        pr.head = clean_opt(pr.head);
        pr.base = clean_opt(pr.base);
        pr.created_at = teamai_core::time::now_ms();
        self.store().insert_pull_request(&pr)?;
        Ok(pr)
    }

    pub fn update_pull_request_status(
        &self,
        issue_id: IssueId,
        pr_id: PullRequestId,
        status: PullRequestStatus,
    ) -> ServiceResult<PullRequest> {
        let mut pr = self.pull_request(issue_id, pr_id)?;
        self.store().update_pull_request_status(pr.id, status)?;
        pr.status = status;
        Ok(pr)
    }

    pub fn unlink_pull_request(
        &self,
        issue_id: IssueId,
        pr_id: PullRequestId,
    ) -> ServiceResult<()> {
        let _ = self.pull_request(issue_id, pr_id)?;
        if !self.store().delete_pull_request(pr_id)? {
            return Err(ServiceError::not_found("合并请求", pr_id));
        }
        Ok(())
    }
}
