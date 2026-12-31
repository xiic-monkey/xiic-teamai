//! teamai-core：与存储、UI、Agent 协议都无关的领域模型。
//!
//! 对应 Multica 的 `server/internal` 业务实体层，但把「实体 + 状态机」收在一个
//! crate 里，任何入口（GUI / CLI / 未来的 API）改状态都必须过同一套校验。
//!
//! 分层：
//! - [`org`] 工作区 / 成员 / 邀请 / 小队 / 技能
//! - [`agent`] 智能体 / 运行时 / 探测到的 provider
//! - [`project`] 项目 / 项目文档 / 访问级别
//! - [`workflow`] 工作流状态列与迁移规则
//! - [`issue`] 任务 / 标签 / 关系 / 评论 / 活动流
//! - [`exec`] 运行 / 日志 / 工具调用 / 评审
//! - [`automation`] Autopilot（cron / webhook）与会话
//! - [`collab`] 收件箱
//! - [`integration`] 代码托管与聊天渠道
//! - [`event`] 领域事件（UI 唯一的数据来源）
//! - [`wire`] 服务端与远程 runtime 之间的线协议

pub mod agent;
pub mod attachment;
pub mod automation;
pub mod collab;
pub mod doc;
pub mod error;
pub mod event;
pub mod exec;
pub mod ids;
pub mod integration;
pub mod issue;
pub mod issue_batch;
pub mod issue_view;
pub mod org;
pub mod project;
pub mod property;
pub mod provider;
pub mod time;
pub mod usage;
pub mod wire;
pub mod workflow;

pub use error::{CoreError, CoreResult};
pub use event::{DomainEvent, EventKind, PermissionChoice, PermissionChoiceKind, PermissionPrompt};
pub use ids::*;
pub use time::{now_ms, humanize};
pub use usage::{AgentUsage, IssueUsage, Usage};

// 最常用的几个类型提到顶层，省掉满屏模块路径。
pub use agent::{Agent, AgentStatus, Runtime, RuntimeApp, RuntimeKind, RuntimeStatus};
pub use attachment::{
    Attachment, Deliverable, DeliverableCategory, MAX_ATTACHMENT_BYTES,
    MAX_ATTACHMENTS_PER_ISSUE, collect_deliverables, format_size, guess_content_type,
    normalize_content_type,
};
pub use automation::{Autopilot, ChatMessage, ChatThread, TriggerKind};
pub use collab::{InboxItem, InboxKind};
pub use doc::{
    DocComment, DocRevision, MAX_DOC_COMMENT_CHARS, MAX_DOC_QUOTE_CHARS,
    MAX_DOC_REVISION_NOTE_CHARS,
};
pub use exec::{Review, ReviewVerdict, Run, RunLogEntry, RunLogKind, RunStatus, ToolCallRecord};
pub use integration::{Channel, ChannelKind, Integration, IntegrationKind, PullRequest};
pub use issue::{
    Activity, ActivityKind, Comment, Issue, IssuePriority, IssueRelation, IssueSummary, Label,
    RelationKind,
};
pub use issue_batch::{
    IssueBatch, IssueBatchItem, IssueBatchSnapshot, MAX_BATCH_ISSUES,
};
pub use issue_view::{
    BuiltinIssueView, ISSUE_VIEW_MODES, IssueView, IssueViewDisplay, IssueViewQuery,
    IssueViewScopeType, IssueViewScopeVariant, IssueViewVisibility, builtin_issue_view,
    builtin_issue_views,
};
pub use org::{Invitation, Member, MemberKind, Role, Skill, SkillContext, Squad, Workspace};
pub use project::{Project, ProjectDoc, ProjectWorkflow, VcsProvider, MAX_DOC_BODY_CHARS};
pub use property::{
    IssueProperty, PropertyConfig, PropertyFilter, PropertyFilterOp, PropertyFilterValue,
    PropertyOption, PropertyType,
};
pub use provider::{ModelInfo, ProviderInfo, ProviderProtocol, ThinkingLevelInfo};
pub use workflow::{StateCategory, WorkflowState};
