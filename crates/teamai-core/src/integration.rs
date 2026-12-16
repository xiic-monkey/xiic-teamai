//! 外部集成：代码托管（PR 回链）与聊天渠道绑定。
//!
//! 第一版只落数据与状态，不实现 OAuth 与 webhook 收包；
//! 但表结构先立住，后续加同步逻辑不用改 schema。

use crate::ids::{ChannelId, IntegrationId, IssueId, PullRequestId, WorkspaceId};
use crate::time::now_ms;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntegrationKind {
    #[serde(rename = "github", alias = "git_hub")]
    GitHub,
    #[serde(rename = "gitlab", alias = "git_lab")]
    GitLab,
    Gitea,
    Forgejo,
}

impl IntegrationKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::GitHub => "github",
            Self::GitLab => "gitlab",
            Self::Gitea => "gitea",
            Self::Forgejo => "forgejo",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::GitHub => "GitHub",
            Self::GitLab => "GitLab",
            Self::Gitea => "Gitea",
            Self::Forgejo => "Forgejo",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Integration {
    pub id: IntegrationId,
    pub workspace_id: WorkspaceId,
    pub kind: IntegrationKind,
    pub name: String,
    /// 自建实例填自己的地址；官方站点留空用默认。
    pub base_url: Option<String>,
    /// token 等敏感信息不进这里，只放非敏感连接参数。
    pub config: Value,
    pub enabled: bool,
    pub created_at: i64,
}

impl Integration {
    pub fn new(workspace_id: WorkspaceId, kind: IntegrationKind, name: impl Into<String>) -> Self {
        Self {
            id: IntegrationId::new(),
            workspace_id,
            kind,
            name: name.into(),
            base_url: None,
            config: Value::Object(Default::default()),
            enabled: true,
            created_at: now_ms(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PullRequestStatus {
    Draft,
    Open,
    Merged,
    Closed,
}

impl PullRequestStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Open => "open",
            Self::Merged => "merged",
            Self::Closed => "closed",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Draft => "草稿",
            Self::Open => "待合并",
            Self::Merged => "已合并",
            Self::Closed => "已关闭",
        }
    }
}

/// 任务与 PR 的关联，用于在任务详情里直接看到交付状态。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PullRequest {
    pub id: PullRequestId,
    pub issue_id: IssueId,
    pub integration_id: Option<IntegrationId>,
    pub provider: String,
    pub number: i64,
    pub url: String,
    pub head: Option<String>,
    pub base: Option<String>,
    pub status: PullRequestStatus,
    pub created_at: i64,
}

impl PullRequest {
    pub fn new(
        issue_id: IssueId,
        provider: impl Into<String>,
        number: i64,
        url: impl Into<String>,
    ) -> Self {
        Self {
            id: PullRequestId::new(),
            issue_id,
            integration_id: None,
            provider: provider.into(),
            number,
            url: url.into(),
            head: None,
            base: None,
            status: PullRequestStatus::Open,
            created_at: now_ms(),
        }
    }
}

// ---------------------------------------------------------------- 渠道

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelKind {
    Slack,
    Feishu,
    #[serde(rename = "dingtalk", alias = "ding_talk")]
    DingTalk,
    #[serde(rename = "wecom", alias = "we_com")]
    WeCom,
    Telegram,
    #[serde(rename = "wechat", alias = "we_chat")]
    WeChat,
    /// 自定义 Webhook：room 存接收地址，config.secret 可选签名头。
    Webhook,
}

impl ChannelKind {
    pub const ALL: [ChannelKind; 7] = [
        Self::Slack,
        Self::Feishu,
        Self::DingTalk,
        Self::WeCom,
        Self::Telegram,
        Self::WeChat,
        Self::Webhook,
    ];

    pub fn label(&self) -> &'static str {
        match self {
            Self::Slack => "Slack",
            Self::Feishu => "飞书",
            Self::DingTalk => "钉钉",
            Self::WeCom => "企业微信",
            Self::Telegram => "Telegram",
            Self::WeChat => "微信",
            Self::Webhook => "Webhook",
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Slack => "slack",
            Self::Feishu => "feishu",
            Self::DingTalk => "dingtalk",
            Self::WeCom => "wecom",
            Self::Telegram => "telegram",
            Self::WeChat => "wechat",
            Self::Webhook => "webhook",
        }
    }
}

/// 把某个外部群绑到工作区：群里的消息可以变任务，任务进展也能推回群。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Channel {
    pub id: ChannelId,
    pub workspace_id: WorkspaceId,
    pub kind: ChannelKind,
    pub name: String,
    /// 外部群 / 频道标识。
    pub room: Option<String>,
    /// 非敏感配置（接收策略、默认项目等）。
    pub config: Value,
    pub enabled: bool,
    pub created_at: i64,
}

impl Channel {
    pub fn new(workspace_id: WorkspaceId, kind: ChannelKind, name: impl Into<String>) -> Self {
        Self {
            id: ChannelId::new(),
            workspace_id,
            kind,
            name: name.into(),
            room: None,
            config: Value::Object(Default::default()),
            enabled: false,
            created_at: now_ms(),
        }
    }
}
