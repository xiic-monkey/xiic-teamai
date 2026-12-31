//! teamai-app：基于 gpui-kit 的团队工作台。
//!
//! 分层：
//! - [`ui`]：设计令牌与配色，全局唯一来源
//! - [`views`]：视图层，只管摆布，不碰业务
//! - 本文件：数据与动作，读库、派活、评论、聊天都在这里
//!
//! 线程模型：gpui 跑主线程，service + runner 跑独立 tokio 运行时。
//! 跨线程只通过两样东西互动：SQLite 与事件流。UI 定时读库，
//! service 写库并广播，因此不会出现「界面比数据库新」的错觉。

use gpui_kit::Entity;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::{InputState, TextareaState};
use gpui_kit::component::label::Label as GpuiLabel;
use gpui_kit::prelude::*;
use gpui_kit::{Context, Render, ScrollHandle, Window, WindowOptions, div, px};
use std::sync::Arc;
use std::time::Duration;
use teamai_core::agent::{Agent, AgentStatus, Runtime};
use teamai_core::attachment::{Attachment, Deliverable};
use teamai_core::automation::{Autopilot, AutopilotFire, ChatMessage, ChatThread, TriggerKind};
use teamai_core::ids::{
    AgentId, AttachmentId, ChatThreadId, DocCommentId, DocId, IssuePropertyId, LabelId,
    MemberId, ProjectId, SquadId, StateId,
};
use teamai_core::collab::InboxItem;
use teamai_core::doc::{DocComment, DocRevision};
use teamai_core::event::DomainEvent;
use teamai_core::exec::{Review, Run, RunLogEntry};
use teamai_core::ids::IssueId;
use teamai_core::integration::{
    Channel, ChannelKind, Integration, IntegrationKind, PullRequest,
};
use teamai_core::issue::{Comment, Issue, IssuePriority, IssueRelation, Label};
use teamai_core::issue_batch::IssueBatch;
use teamai_core::issue_view::{
    BuiltinIssueView, IssueView, IssueViewDisplay, IssueViewQuery, IssueViewScopeType,
    IssueViewScopeVariant, IssueViewVisibility,
};
use teamai_core::org::{
    AgentAccess, Invitation, Member, MemberToken, Role, Skill, SkillSource, Squad, Workspace,
};
use teamai_core::project::{AccessLevel, DocSource, Project, ProjectAccess, ProjectDoc};
use teamai_core::property::{
    DEFAULT_OPTION_COLOR, IssueProperty, PropertyConfig, PropertyOption, PropertyType,
};
use teamai_core::usage::{AgentUsage, IssueUsage, Usage};
use teamai_core::workflow::{StateCategory, WorkflowState};
use teamai_service::{NewAttachment, NewIssue, PendingPermission, Team};

pub mod ui;
pub mod views;

#[cfg(test)]
mod ui_test;

/// UI 轮询间隔。SQLite 读很便宜，500ms 足够跟手。
const POLL_INTERVAL: Duration = Duration::from_millis(500);

/// 一次最多显示的日志条数。
const LOG_LIMIT: usize = 400;

/// 一次最多拉取的评论条数。
const COMMENT_LIMIT: usize = 200;

/// 一次最多拉取的聊天消息条数。
const CHAT_LIMIT: usize = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Board,
    Inbox,
    Chat,
    Search,
    Agents,
    Settings,
}

impl View {
    pub(crate) fn label(&self) -> &'static str {
        match self {
            Self::Board => "看板",
            Self::Inbox => "收件箱",
            Self::Chat => "聊天",
            Self::Search => "搜索",
            Self::Agents => "智能体",
            Self::Settings => "设置",
        }
    }
}

/// 任务页的布局。保存视图的 display.viewMode 落在这里。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IssueLayout {
    Board,
    List,
    Table,
    Gantt,
    Swimlane,
}

impl IssueLayout {
    pub fn all() -> [Self; 5] {
        [
            Self::Board,
            Self::List,
            Self::Table,
            Self::Gantt,
            Self::Swimlane,
        ]
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Board => "看板",
            Self::List => "列表",
            Self::Table => "表格",
            Self::Gantt => "甘特",
            Self::Swimlane => "泳道",
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Board => "board",
            Self::List => "list",
            Self::Table => "table",
            Self::Gantt => "gantt",
            Self::Swimlane => "swimlane",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "board" | "kanban" => Some(Self::Board),
            "list" => Some(Self::List),
            "table" => Some(Self::Table),
            "gantt" | "timeline" => Some(Self::Gantt),
            "swimlane" | "swimlanes" => Some(Self::Swimlane),
            _ => None,
        }
    }
}

/// 侧栏视图预览：部分任务数 + 前几条标题。
#[derive(Debug, Clone, Default)]
pub(crate) struct ViewPreview {
    pub(crate) total: i64,
    pub(crate) titles: Vec<String>,
}

/// 详情面板的四个标签页。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetailTab {
    Detail,
    Files,
    Log,
    Comment,
    Activity,
}

impl DetailTab {
    pub(crate) fn label(&self) -> &'static str {
        match self {
            Self::Detail => "详情",
            Self::Files => "交付物",
            Self::Log => "日志",
            Self::Comment => "评论",
            Self::Activity => "动态",
        }
    }
}

/// 设置页的分区。每个分区对应一组可以查看、可以改的对象。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTab {
    General,
    Usage,
    Members,
    Projects,
    Docs,
    Labels,
    Properties,
    Views,
    Skills,
    Squads,
    Autopilots,
    Agents,
    Runtimes,
    Integrations,
}

impl SettingsTab {
    pub(crate) fn label(&self) -> &'static str {
        match self {
            Self::General => "常规",
            Self::Usage => "用量",
            Self::Members => "成员",
            Self::Projects => "项目",
            Self::Docs => "项目文档",
            Self::Labels => "标签",
            Self::Properties => "属性",
            Self::Views => "视图",
            Self::Skills => "技能",
            Self::Squads => "小队",
            Self::Autopilots => "Autopilot",
            Self::Agents => "智能体",
            Self::Runtimes => "运行时",
            Self::Integrations => "集成",
        }
    }

    /// 侧边栏里按这个顺序排。
    pub(crate) fn all() -> [SettingsTab; 14] {
        [
            Self::General,
            Self::Usage,
            Self::Members,
            Self::Projects,
            Self::Docs,
            Self::Labels,
            Self::Properties,
            Self::Views,
            Self::Skills,
            Self::Squads,
            Self::Autopilots,
            Self::Agents,
            Self::Runtimes,
            Self::Integrations,
        ]
    }
}

/// 管理模态里正在编辑的那一类对象。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManageKind {
    Issue,
    Comment,
    Relation,
    Parent,
    PullRequest,
    Agent,
    Member,
    Invite,
    Integration,
    Channel,
    Project,
    Doc,
    State,
    Label,
    Property,
    View,
    BatchIssue,
    PropertyValue,
    Skill,
    Squad,
    Autopilot,
    AgentAccess,
    Token,
    ProjectAccess,
    Workspace,
}

impl ManageKind {
    pub(crate) fn label(&self) -> &'static str {
        match self {
            Self::Issue => "任务编辑",
            Self::Comment => "评论",
            Self::Relation => "任务关联",
            Self::Parent => "父任务",
            Self::PullRequest => "关联 PR",
            Self::Agent => "智能体",
            Self::Member => "成员",
            Self::Invite => "邀请",
            Self::Integration => "代码托管集成",
            Self::Channel => "聊天渠道",
            Self::Project => "项目",
            Self::Doc => "文档",
            Self::State => "状态列",
            Self::Label => "标签",
            Self::Property => "自定义属性",
            Self::View => "保存视图",
            Self::BatchIssue => "批量编辑任务",
            Self::PropertyValue => "属性值",
            Self::Skill => "技能",
            Self::Squad => "小队",
            Self::Autopilot => "Autopilot",
            Self::AgentAccess => "智能体访问范围",
            Self::Token => "访问令牌",
            Self::ProjectAccess => "项目访问白名单",
            Self::Workspace => "工作区",
        }
    }

    /// 新建按钮上的动作名。
    pub(crate) fn create_verb(&self) -> &'static str {
        match self {
            Self::Issue => "编辑任务",
            Self::Comment => "编辑评论",
            Self::Relation => "添加关联",
            Self::Parent => "设置父任务",
            Self::PullRequest => "添加 PR 链接",
            Self::Agent => "新建智能体",
            Self::Member => "添加成员",
            Self::Invite => "发邀请",
            Self::Integration => "新建集成",
            Self::Channel => "新建渠道",
            Self::Project => "新建项目",
            Self::Doc => "新建文档",
            Self::State => "新建状态列",
            Self::Label => "新建标签",
            Self::Property => "新建属性",
            Self::View => "新建视图",
            Self::BatchIssue => "批量编辑任务",
            Self::PropertyValue => "设置属性值",
            Self::Skill => "新建技能",
            Self::Squad => "新建小队",
            Self::Autopilot => "新建 Autopilot",
            Self::AgentAccess => "授权智能体",
            Self::Token => "签发令牌",
            Self::ProjectAccess => "授权项目访问",
            Self::Workspace => "新建工作区",
        }
    }
}

/// 管理模态的表单状态。
///
/// 各类对象字段不同，但都用同一套输入框复用：名字 + 一个短字段 +
/// 一段正文 + 两个附加字段。`target` 非空表示在改已有对象。
#[derive(Clone)]
pub(crate) struct ManageForm {
    pub(crate) kind: ManageKind,
    /// 编辑目标的对象 id（字符串形式，各种 id 都一样）。
    pub(crate) target: Option<String>,
    pub(crate) name: Option<Entity<InputState>>,
    /// 项目短码 / 标签颜色 / 智能体 provider / 小队描述。
    pub(crate) sub: Option<Entity<InputState>>,
    /// 技能正文 / Autopilot 提示词 / 智能体系统提示词。
    pub(crate) text: Option<Entity<TextareaState>>,
    /// 智能体模型 / Autopilot cron。
    pub(crate) extra_a: Option<Entity<InputState>>,
    /// 智能体并发数。
    pub(crate) extra_b: Option<Entity<InputState>>,
    /// 智能体 thinking/推理级别。
    pub(crate) extra_c: Option<Entity<InputState>>,
    /// 智能体 MCP 配置（JSON）。
    pub(crate) extra_d: Option<Entity<InputState>>,
    /// Autopilot 交给谁跑。
    pub(crate) agent: Option<AgentId>,
    /// Autopilot 挂的小队。
    pub(crate) squad: Option<SquadId>,
    /// Autopilot 是否走 Webhook 触发。
    pub(crate) webhook: bool,
    /// 成员管理选中的角色。
    pub(crate) role: Option<Role>,
    /// 集成管理选中的类型。
    pub(crate) integration_kind: Option<IntegrationKind>,
    /// 渠道管理选中的类型。
    pub(crate) channel_kind: Option<ChannelKind>,
    /// 集成/渠道是否启用。
    pub(crate) enabled: bool,
    /// 智能体绑定的运行时；None 表示本机默认。
    pub(crate) agent_runtime: Option<teamai_core::ids::RuntimeId>,
    /// 项目访问白名单选中的级别。
    pub(crate) access_level: Option<AccessLevel>,
    /// 任务编辑选中的优先级。
    pub(crate) priority: Option<IssuePriority>,
    /// 小队队长。
    pub(crate) leader: Option<MemberId>,
    /// 小队成员。
    pub(crate) members: Vec<MemberId>,
    /// 编辑已有对象时的初始值。输入框建好后灌进去。
    pub(crate) prefill: ManagePrefill,
    /// 是否已经把初值灌进输入框。
    pub(crate) filled: bool,
}

/// 表单的初始值。
#[derive(Clone, Default)]
pub(crate) struct ManagePrefill {
    pub(crate) name: String,
    pub(crate) sub: String,
    pub(crate) text: String,
    pub(crate) extra_a: String,
    pub(crate) extra_b: String,
    pub(crate) extra_c: String,
    pub(crate) extra_d: String,
}

fn default_view_prefill() -> ManagePrefill {
    ManagePrefill {
        sub: "private".into(),
        text: "{}".into(),
        extra_a: "workspace".into(),
        extra_d: "{}".into(),
        ..Default::default()
    }
}

/// 拖拽中的卡片。只带最小的几样：要移哪条任务、从哪列来、显示什么标题。
#[derive(Clone)]
pub(crate) struct CardDrag {
    pub(crate) issue: IssueId,
    pub(crate) title: String,
}

/// 跟手的缩略卡片。拖拽时贴在指针下面。
pub(crate) struct DragGhost {
    pub(crate) text: String,
}

impl Render for DragGhost {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = ui::Palette::from_theme(cx.theme());
        div()
            .px(px(ui::PAD_ROW_X))
            .py(px(ui::PAD_ROW_Y))
            .rounded(px(ui::RADIUS))
            .bg(p.raised)
            .border_1()
            .border_color(p.accent_line)
            .text_sm()
            .text_color(p.text)
            .shadow_lg()
            .child(GpuiLabel::new(self.text.clone()))
    }
}

/// 工作台根视图。
pub struct Workbench {
    pub(crate) team: Arc<Team>,
    pub(crate) rt: tokio::runtime::Handle,
    pub(crate) view: View,
    pub(crate) states: Vec<WorkflowState>,
    pub(crate) projects: Vec<Project>,
    pub(crate) issues: Vec<Issue>,
    pub(crate) agents: Vec<Agent>,
    pub(crate) inbox: Vec<InboxItem>,
    pub(crate) unread: i64,
    pub(crate) pending: Vec<PendingPermission>,
    pub(crate) selected: Option<IssueId>,
    /// 任务详情删除按钮的二次确认目标。
    pub(crate) confirm_delete: Option<IssueId>,
    /// 评论删除的二次确认目标。
    pub(crate) confirm_delete_comment: Option<teamai_core::ids::CommentId>,
    /// 工作区删除的二次确认目标。
    pub(crate) confirm_delete_workspace: Option<teamai_core::ids::WorkspaceId>,
    pub(crate) latest_run: Option<Run>,
    pub(crate) logs: Vec<RunLogEntry>,
    /// 日志类型过滤：text/thought/tool/permission/usage/system/error
    pub(crate) log_kind: Option<String>,
    pub(crate) last_log_seq: i64,
    pub(crate) follow_tail: bool,
    pub(crate) log_scroll: ScrollHandle,
    pub(crate) notice: Option<String>,
    /// 详情面板当前标签页。
    pub(crate) detail_tab: DetailTab,
    /// 侧边栏里勾选的筛选项（负责人 / 智能体）。
    pub(crate) filters: std::collections::HashSet<String>,
    /// 看板列表排序方式。
    pub(crate) issue_sort: teamai_store::IssueSort,
    /// 任务页当前布局（看板/列表/表格/甘特/泳道）。
    pub(crate) issue_layout: IssueLayout,
    /// 反转排序方向（保存视图 display.sortDirection 用）。
    pub(crate) issue_sort_desc: bool,
    /// 当前成员可见的保存视图。
    pub(crate) saved_views: Vec<IssueView>,
    /// 内置视图。
    pub(crate) builtin_views: Vec<BuiltinIssueView>,
    /// 视图预览，键是内置视图 id 或 `viw_...`。
    pub(crate) view_previews: std::collections::HashMap<String, ViewPreview>,
    /// 当前套用的视图 id（内置视图是 its key）。
    pub(crate) active_view_id: Option<String>,
    /// 视图的分组方式（status/priority/assignee/project）。
    pub(crate) view_grouping: Option<String>,
    /// 套用视图时后端给出的完整匹配 id 集合，保证日期/运行/属性等
    /// 桌面筛选不能表达的字段也准确生效；手动改筛选后清空。
    pub(crate) view_issue_ids: Option<std::collections::HashSet<IssueId>>,
    /// 套用视图后下一帧写进搜索框的文字。
    pub(crate) pending_search: Option<String>,
    /// 打开“保存当前为视图”模态时预填的表单值。
    pub(crate) view_manage_prefill: Option<ManagePrefill>,
    /// 批量编辑勾选的任务。
    pub(crate) batch_selected: std::collections::HashSet<IssueId>,
    /// 最近一次可撤销的批量编辑。
    pub(crate) last_batch: Option<IssueBatch>,
    /// 当前选中任务的订阅者。
    pub(crate) selected_subscribers: Vec<Member>,
    /// 当前成员是否订阅了选中任务。
    pub(crate) selected_subscribed: bool,
    /// 当前选中任务的附件与（评论附件归并出的）交付物。
    pub(crate) attachments: Vec<Attachment>,
    pub(crate) deliverables: Vec<Deliverable>,
    /// 详情页「上传附件」与评论附件的本地路径输入。
    pub(crate) attachment_path: Option<Entity<InputState>>,
    pub(crate) comment_attachment_path: Option<Entity<InputState>>,

    // ---- 工作区配置（设置页要展示与修改的对象）
    pub(crate) members: Vec<Member>,
    pub(crate) labels: Vec<Label>,
    /// 工作区自定义属性定义（含已归档，旧任务值仍可显示）。
    pub(crate) properties: Vec<IssueProperty>,
    pub(crate) skills: Vec<Skill>,
    pub(crate) squads: Vec<Squad>,
    /// 每个小队的成员编号（随 reload 刷新，详情与设置页共用）。
    pub(crate) squad_members: std::collections::HashMap<SquadId, Vec<MemberId>>,
    pub(crate) autopilots: Vec<Autopilot>,
    pub(crate) runtimes: Vec<Runtime>,
    /// Provider 目录（31 个内置 CLI 预设 + 环境变量接入）。
    pub(crate) providers: Vec<teamai_core::provider::ProviderInfo>,
    pub(crate) integrations: Vec<Integration>,
    pub(crate) channels: Vec<Channel>,
    /// 工作区邀请（随 reload 刷新）。
    pub(crate) invitations: Vec<Invitation>,
    /// 所有项目挂的上下文文档（随 reload 刷新）。
    pub(crate) project_docs: Vec<ProjectDoc>,
    /// 所有项目的访问白名单（设置页只读展示，管理走 API/CLI/MCP）。
    pub(crate) project_access: Vec<ProjectAccess>,
    /// 成员可运行智能体的访问范围白名单。
    pub(crate) agent_access: Vec<AgentAccess>,
    /// 每个 Autopilot 最近几次触发记录。
    pub(crate) autopilot_fires:
        std::collections::HashMap<teamai_core::ids::AutopilotId, Vec<AutopilotFire>>,
    /// 成员个人访问令牌（只含元数据，不含明文）。
    pub(crate) member_tokens: Vec<MemberToken>,
    /// 数据库内的全部工作区（设置页切换用）。
    pub(crate) workspaces: Vec<Workspace>,
    /// 最近审计事件（设置页展示用）。
    pub(crate) audit_events: Vec<DomainEvent>,
    /// 设置页审计事件类型过滤；None 为全部。
    pub(crate) audit_kind: Option<String>,
    /// 设置页项目文档来源过滤；None/Some("all") 为全部。
    pub(crate) docs_source: Option<String>,
    /// 设置页当前打开的文档协同面板。
    pub(crate) doc_panel: Option<DocId>,
    pub(crate) doc_revisions: Vec<DocRevision>,
    pub(crate) doc_comments: Vec<DocComment>,
    pub(crate) doc_comment_box: Option<Entity<TextareaState>>,
    pub(crate) doc_quote_input: Option<Entity<InputState>>,
    /// 当前正在回复的文档讨论根帖；为空表示新开讨论。
    pub(crate) doc_reply_to: Option<DocCommentId>,
    /// 打开编辑文档表单时的版本号，用于乐观锁保存。
    pub(crate) doc_edit_base: Option<i64>,
    /// 设置页技能来源过滤；None/Some("all") 为全部。
    pub(crate) skills_source: Option<String>,
    pub(crate) skills_enabled: Option<bool>,
    pub(crate) agents_enabled: Option<bool>,
    pub(crate) autopilots_enabled: Option<bool>,
    pub(crate) autopilots_trigger: Option<String>,
    pub(crate) integrations_enabled: Option<bool>,
    pub(crate) integrations_kind: Option<String>,
    pub(crate) channels_enabled: Option<bool>,
    pub(crate) channels_kind: Option<String>,
    /// 设置页当前分区。
    pub(crate) settings_tab: SettingsTab,
    /// 管理模态。为空表示没在编辑。
    pub(crate) manage: Option<ManageForm>,
    /// 快捷键说明面板是否打开。
    pub(crate) shortcuts_open: bool,
    /// 壳层根节点的焦点句柄，没有别的焦点时由它接收全局快捷键。
    pub(crate) root_focus: gpui_kit::FocusHandle,

    // ---- 写操作输入
    //
    // 输入状态需要 `Window` 才能创建，因此惰性初始化：第一次渲染用到时才建。
    pub(crate) composing: bool,
    pub(crate) new_title: Option<Entity<InputState>>,
    pub(crate) new_body: Option<Entity<TextareaState>>,
    pub(crate) new_due: Option<Entity<InputState>>,
    pub(crate) new_estimate: Option<Entity<InputState>>,
    /// 新建任务时填的父任务 KEY（可选）。
    pub(crate) new_parent: Option<Entity<InputState>>,
    /// 新建任务时填的子任务阶段（可选，>=1）。
    pub(crate) new_stage: Option<Entity<InputState>>,
    /// 从「新建子任务」打开表单时待预填的父任务 KEY。
    pub(crate) pending_parent_key: Option<String>,
    pub(crate) new_priority: IssuePriority,
    /// 新建任务时选的项目。
    pub(crate) new_project: Option<ProjectId>,
    /// 新建任务时选的负责人（人）。
    pub(crate) new_assignee: Option<MemberId>,
    /// 新建任务时选的智能体负责人。
    pub(crate) new_agent: Option<AgentId>,
    /// 新建任务时勾的标签。
    pub(crate) new_labels: std::collections::HashSet<LabelId>,
    /// 新建任务时选的小队。
    pub(crate) new_squad: Option<SquadId>,
    /// 新建任务时选的状态列；为空时由项目和状态机默认 Todo。
    pub(crate) new_state: Option<StateId>,
    /// 新建任务时按自定义属性收集的输入框。
    pub(crate) new_properties: std::collections::HashMap<IssuePropertyId, Entity<InputState>>,
    pub(crate) comment_box: Option<Entity<TextareaState>>,
    /// 待评审任务的评审意见输入框。
    pub(crate) review_note: Option<Entity<InputState>>,
    pub(crate) comments: Vec<Comment>,
    /// 当前选中任务关联的 PR 回链。
    pub(crate) pull_requests: Vec<PullRequest>,
    /// 当前选中任务的关系与未完成阻塞。
    pub(crate) relations: Vec<IssueRelation>,
    pub(crate) blockers: Vec<IssueId>,
    /// 当前选中任务的评审记录。
    pub(crate) reviews: Vec<Review>,
    /// 当前选中任务的最近运行记录（最多 5 条）。
    pub(crate) recent_runs: Vec<Run>,
    /// 正在查看日志的运行；None 表示最新一次运行。
    pub(crate) view_run_id: Option<teamai_core::ids::RunId>,
    /// 设置页用量总览与分组聚合。
    pub(crate) usage_total: Usage,
    pub(crate) usage_agents: Vec<AgentUsage>,
    pub(crate) usage_issues: Vec<IssueUsage>,
    /// 当前选中任务的直接子任务。
    pub(crate) subtasks: Vec<Issue>,
    /// 顶栏搜索框。
    pub(crate) search_box: Option<Entity<InputState>>,
    pub(crate) global_search_box: Option<Entity<InputState>>,
    pub(crate) global_search_results: Option<teamai_service::SearchResults>,
    /// 全局搜索类型过滤；None 为全部。
    pub(crate) search_kind: Option<String>,
    /// 每个会话的消息条数（侧边栏要显示）。
    pub(crate) thread_counts: std::collections::HashMap<ChatThreadId, usize>,

    // ---- 聊天
    pub(crate) threads: Vec<ChatThread>,
    pub(crate) active_thread: Option<ChatThreadId>,
    /// 正在改名的会话；None 时顶部输入框用于新建会话。
    pub(crate) rename_thread_target: Option<ChatThreadId>,
    /// 会话删除的二次确认目标。
    pub(crate) confirm_delete_thread: Option<ChatThreadId>,
    pub(crate) chat_messages: Vec<ChatMessage>,
    pub(crate) chat_input: Option<Entity<TextareaState>>,
    pub(crate) new_thread_title: Option<Entity<InputState>>,
    /// 当前私聊正在回复的运行；用于显示「回复中」与停止按钮。
    pub(crate) chat_active_run: Option<teamai_core::ids::RunId>,
}

impl Workbench {
    pub fn new(team: Arc<Team>, rt: tokio::runtime::Handle, cx: &mut Context<Self>) -> Self {
        let mut wb = Self {
            team,
            rt,
            view: View::Board,
            states: Vec::new(),
            projects: Vec::new(),
            issues: Vec::new(),
            agents: Vec::new(),
            inbox: Vec::new(),
            unread: 0,
            pending: Vec::new(),
            selected: None,
            confirm_delete: None,
            confirm_delete_comment: None,
            confirm_delete_workspace: None,
            latest_run: None,
            logs: Vec::new(),
            log_kind: None,
            last_log_seq: 0,
            follow_tail: true,
            log_scroll: ScrollHandle::new(),
            notice: None,
            composing: false,
            new_title: None,
            new_body: None,
            new_due: None,
            new_estimate: None,
            new_parent: None,
            new_stage: None,
            pending_parent_key: None,
            new_priority: IssuePriority::None,
            new_project: None,
            new_assignee: None,
            new_agent: None,
            new_labels: std::collections::HashSet::new(),
            new_squad: None,
            new_state: None,
            new_properties: std::collections::HashMap::new(),
            comment_box: None,
            review_note: None,
            comments: Vec::new(),
            pull_requests: Vec::new(),
            relations: Vec::new(),
            blockers: Vec::new(),
            reviews: Vec::new(),
            recent_runs: Vec::new(),
            view_run_id: None,
            usage_total: Usage::default(),
            usage_agents: Vec::new(),
            usage_issues: Vec::new(),
            subtasks: Vec::new(),
            threads: Vec::new(),
            active_thread: None,
            rename_thread_target: None,
            confirm_delete_thread: None,
            chat_messages: Vec::new(),
            chat_input: None,
            new_thread_title: None,
            chat_active_run: None,
            detail_tab: DetailTab::Detail,
            filters: std::collections::HashSet::new(),
            issue_sort: teamai_store::IssueSort::Board,
            issue_layout: IssueLayout::Board,
            issue_sort_desc: false,
            saved_views: Vec::new(),
            builtin_views: Vec::new(),
            view_previews: std::collections::HashMap::new(),
            active_view_id: None,
            view_grouping: None,
            view_issue_ids: None,
            pending_search: None,
            view_manage_prefill: None,
            batch_selected: std::collections::HashSet::new(),
            last_batch: None,
            selected_subscribers: Vec::new(),
            selected_subscribed: false,
            attachments: Vec::new(),
            deliverables: Vec::new(),
            attachment_path: None,
            comment_attachment_path: None,
            search_box: None,
            global_search_box: None,
            global_search_results: None,
            search_kind: None,
            thread_counts: std::collections::HashMap::new(),
            members: Vec::new(),
            labels: Vec::new(),
            properties: Vec::new(),
            skills: Vec::new(),
            squads: Vec::new(),
            squad_members: std::collections::HashMap::new(),
            autopilots: Vec::new(),
            runtimes: Vec::new(),
            providers: Vec::new(),
            integrations: Vec::new(),
            channels: Vec::new(),
            invitations: Vec::new(),
            project_docs: Vec::new(),
            project_access: Vec::new(),
            agent_access: Vec::new(),
            autopilot_fires: std::collections::HashMap::new(),
            member_tokens: Vec::new(),
            workspaces: Vec::new(),
            audit_events: Vec::new(),
            audit_kind: None,
            docs_source: None,
            doc_panel: None,
            doc_revisions: Vec::new(),
            doc_comments: Vec::new(),
            doc_comment_box: None,
            doc_quote_input: None,
            shortcuts_open: false,
            root_focus: cx.focus_handle(),
            doc_reply_to: None,
            doc_edit_base: None,
            skills_source: None,
            skills_enabled: None,
            agents_enabled: None,
            autopilots_enabled: None,
            autopilots_trigger: None,
            integrations_enabled: None,
            integrations_kind: None,
            channels_enabled: None,
            channels_kind: None,
            settings_tab: SettingsTab::General,
            manage: None,
        };
        wb.reload();

        // 定时从库里刷新：service 与 runner 的写入会被看到。
        cx.spawn(async move |weak, cx| {
            loop {
                cx.background_executor().timer(POLL_INTERVAL).await;
                if weak
                    .update(cx, |this, cx| {
                        this.reload();
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();

        wb
    }

    // ------------------------------------------------------------ 数据刷新

    fn reload(&mut self) {
        self.states = self.team.states().unwrap_or_default();
        self.projects = self.team.projects().unwrap_or_default();
        self.issues = self.team.issues(&teamai_store::IssueFilter::default()).unwrap_or_default();
        self.last_batch = self
            .team
            .latest_issue_batch(&self.team.me())
            .ok()
            .flatten();
        self.batch_selected
            .retain(|id| self.issues.iter().any(|issue| issue.id == *id));
        self.saved_views = self.team.my_views().unwrap_or_default();
        self.builtin_views = teamai_core::issue_view::builtin_issue_views();
        self.refresh_view_previews();
        if let Some(active) = &self.active_view_id {
            let exists = self.saved_views.iter().any(|v| v.id.to_string() == *active)
                || self.builtin_views.iter().any(|v| v.id == active.as_str());
            if !exists {
                self.active_view_id = None;
                self.view_issue_ids = None;
            }
        }
        self.agents = self.team.agents().unwrap_or_default();
        self.inbox = self.team.inbox(false, 100).unwrap_or_default();
        self.unread = self.team.unread_count().unwrap_or(0);
        self.pending = self.team.perms().pending();
        self.threads = self.team.threads().unwrap_or_default();
        // 设置页要展示的对象
        self.members = self.team.members().unwrap_or_default();
        self.labels = self.team.labels().unwrap_or_default();
        self.properties = self.team.properties(true).unwrap_or_default();
        self.skills = self.team.skills().unwrap_or_default();
        self.squads = self.team.squads().unwrap_or_default();
        self.squad_members = self
            .squads
            .iter()
            .map(|s| (s.id, self.team.squad_members(s.id).unwrap_or_default()))
            .collect();
        self.autopilots = self.team.autopilots().unwrap_or_default();
        self.usage_total = self.team.usage_total().unwrap_or_default();
        self.usage_agents = self.team.usage_by_agent().unwrap_or_default();
        self.usage_issues = self.team.usage_by_issue(10).unwrap_or_default();
        self.autopilot_fires = self
            .autopilots
            .iter()
            .map(|a| (a.id, self.team.autopilot_fires(a.id, 5).unwrap_or_default()))
            .collect();
        self.runtimes = self.team.runtimes().unwrap_or_default();
        self.providers = self.team.providers();
        self.integrations = self.team.integrations().unwrap_or_default();
        self.channels = self.team.channels().unwrap_or_default();
        self.invitations = self.team.invitations().unwrap_or_default();
        self.project_docs = self
            .projects
            .iter()
            .flat_map(|p| self.team.project_docs(p.id).unwrap_or_default())
            .collect();
        let project_ids: Vec<_> = self.projects.iter().map(|p| p.id).collect();
        self.project_access = project_ids
            .into_iter()
            .flat_map(|id| self.team.project_access(id).unwrap_or_default())
            .collect();
        let human_ids: Vec<_> = self
            .members
            .iter()
            .filter(|m| !m.is_agent())
            .map(|m| m.id)
            .collect();
        self.agent_access = human_ids
            .into_iter()
            .flat_map(|id| self.team.member_agent_access(id).unwrap_or_default())
            .collect();
        self.member_tokens = self.team.member_tokens().unwrap_or_default();
        self.workspaces = self.team.workspaces().unwrap_or_default();
        self.audit_events = self
            .team
            .recent_events_kind(20, self.audit_kind.as_deref())
            .unwrap_or_default();
        self.thread_counts = self
            .threads
            .iter()
            .map(|t| (t.id, self.team.messages(t.id, 500).map(|m| m.len()).unwrap_or(0)))
            .collect();
        if self.active_thread.is_none() {
            self.active_thread = self.threads.first().map(|t| t.id);
        }
        self.chat_messages = match self.active_thread {
            Some(id) => self.team.messages(id, CHAT_LIMIT).unwrap_or_default(),
            None => Vec::new(),
        };
        self.chat_active_run = self
            .active_thread
            .and_then(|id| self.team.thread_active_run(id).ok().flatten())
            .map(|run| run.id);

        if self.selected.is_none() {
            // 默认选中最需要看的那个：有权限请求的 > 执行中的 > 最新的
            self.selected = self
                .pending
                .first()
                .map(|p| p.issue_id)
                .or_else(|| {
                    self.issues
                        .iter()
                        .find(|i| i.assignee.is_some() && !self.is_closed(i.state_id))
                        .map(|i| i.id)
                })
                .or_else(|| self.issues.first().map(|i| i.id));
        }

        self.reload_detail();
        self.reload_doc_panel();
    }

    /// 为侧栏的每个视图计算「总数 + 前几条任务」。视图最多 100 个且本地库，
    /// 这个量级足够轻；失败时保留旧预览，不让整个刷新失败。
    fn refresh_view_previews(&mut self) {
        let me = self.team.me();
        let mut previews = std::collections::HashMap::new();
        for id in self
            .builtin_views
            .iter()
            .map(|view| view.id.to_string())
            .chain(self.saved_views.iter().map(|view| view.id.to_string()))
        {
            if let Ok((total, issues)) = self.team.view_preview(&me, &id, 2) {
                previews.insert(
                    id,
                    ViewPreview {
                        total,
                        titles: issues.into_iter().map(|issue| issue.title).collect(),
                    },
                );
            }
        }
        self.view_previews = previews;
    }

    pub(crate) fn set_audit_kind(&mut self, kind: Option<&str>, cx: &mut Context<Self>) {
        self.audit_kind = kind.map(str::to_string);
        self.reload();
        cx.notify();
    }

    /// 切换设置页审计事件类型筛选；None 清空，已选项可多选。
    pub(crate) fn toggle_audit_kind(&mut self, kind: Option<&str>, cx: &mut Context<Self>) {
        let Some(kind) = kind.map(str::trim).filter(|s| !s.is_empty()) else {
            self.set_audit_kind(None, cx);
            return;
        };
        let mut list: Vec<String> = self
            .audit_kind
            .as_deref()
            .map(|raw| {
                raw.split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        if let Some(pos) = list.iter().position(|k| k == kind) {
            list.remove(pos);
        } else {
            list.push(kind.to_string());
        }
        let value = if list.is_empty() {
            None
        } else {
            Some(list.join(","))
        };
        self.set_audit_kind(value.as_deref(), cx);
    }

    fn reload_detail(&mut self) {
        let Some(id) = self.selected else {
            self.latest_run = None;
            self.logs.clear();
            self.comments.clear();
            self.pull_requests.clear();
            self.relations.clear();
            self.blockers.clear();
            self.reviews.clear();
            self.recent_runs.clear();
            self.view_run_id = None;
            self.subtasks.clear();
            self.selected_subscribers.clear();
            self.selected_subscribed = false;
            self.attachments.clear();
            self.deliverables.clear();
            return;
        };
        self.latest_run = self.team.runs(id, 1).unwrap_or_default().into_iter().next();
        self.comments = self.team.comments(id, COMMENT_LIMIT).unwrap_or_default();
        self.pull_requests = self.team.pull_requests(id).unwrap_or_default();
        self.relations = self.team.issue_relations(id).unwrap_or_default();
        self.blockers = self.team.open_blockers(id).unwrap_or_default();
        self.reviews = self.team.reviews(id).unwrap_or_default();
        self.recent_runs = self.team.runs(id, 5).unwrap_or_default();
        if self
            .view_run_id
            .is_some_and(|rid| !self.recent_runs.iter().any(|r| r.id == rid))
        {
            self.view_run_id = None;
        }
        self.subtasks = self.team.issue_children(id).unwrap_or_default();
        self.selected_subscribers = self.team.issue_subscribers(id).unwrap_or_default();
        self.selected_subscribed = self
            .team
            .is_issue_subscribed(&self.team.me(), id)
            .unwrap_or(false);
        self.attachments = self.team.attachments(id).unwrap_or_default();
        self.deliverables = self.team.deliverables(id).unwrap_or_default();
        let viewed_run = self
            .view_run_id
            .and_then(|rid| self.recent_runs.iter().find(|r| r.id == rid).cloned())
            .or_else(|| self.latest_run.clone());
        let (logs, grew) = match &viewed_run {
            Some(run) => {
                let logs = self.team.run_logs(run.id, 0, LOG_LIMIT).unwrap_or_default();
                let grew = logs.len() > self.logs.len();
                (logs, grew)
            }
            None => (Vec::new(), false),
        };
        self.last_log_seq = logs.last().map(|l| l.seq).unwrap_or(0);
        self.logs = logs;
        if grew && self.follow_tail {
            self.log_scroll.scroll_to_bottom();
        }
    }

    /// 查看某次历史运行的日志并切到日志标签页。
    pub(crate) fn view_run_logs(
        &mut self,
        run_id: teamai_core::ids::RunId,
        cx: &mut Context<Self>,
    ) {
        self.view_run_id = Some(run_id);
        self.detail_tab = DetailTab::Log;
        self.logs.clear();
        self.last_log_seq = 0;
        self.reload_detail();
        cx.notify();
    }

    fn state_of(&self, id: teamai_core::ids::StateId) -> Option<&WorkflowState> {
        self.states.iter().find(|s| s.id == id)
    }

    fn is_closed(&self, state: teamai_core::ids::StateId) -> bool {
        self.state_of(state).map(|s| s.is_closed()).unwrap_or(false)
    }

    fn issue(&self, id: IssueId) -> Option<&Issue> {
        self.issues.iter().find(|i| i.id == id)
    }

    fn issue_key(&self, issue: &Issue) -> String {
        match issue
            .project_id
            .and_then(|p| self.projects.iter().find(|x| x.id == p))
        {
            Some(p) => p.issue_key(issue.number),
            None => format!("#{}", issue.number),
        }
    }

    fn select(&mut self, id: IssueId) {
        if self.selected == Some(id) {
            return;
        }
        self.reset_detail_drafts();
        self.selected = Some(id);
        self.confirm_delete = None;
        self.confirm_delete_comment = None;
        self.logs.clear();
        self.last_log_seq = 0;
        self.follow_tail = true;
        self.view_run_id = None;
        self.reload_detail();
    }

    /// 切换任务时丢掉上一条任务的评论/评审草稿，避免误发到别的任务。
    fn reset_detail_drafts(&mut self) {
        self.comment_box = None;
        self.review_note = None;
        self.comment_attachment_path = None;
    }

    // ------------------------------------------------------------ 动作

    fn say(&mut self, msg: impl Into<String>) {
        self.notice = Some(msg.into());
    }

    /// 全局键盘快捷键。事件从当前焦点冒泡到壳层根节点；
    /// 带修饰键的组合不会影响正常输入，Esc 优先关闭最上层的弹层。
    pub(crate) fn handle_shortcut(
        &mut self,
        event: &gpui_kit::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = event.keystroke.key.as_str();
        let modifiers = event.keystroke.modifiers;

        if key == "escape" && !modifiers.modified() && !event.is_held {
            if self.shortcuts_open {
                self.shortcuts_open = false;
                cx.notify();
            } else if self.manage.is_some() {
                self.close_manage(cx);
            } else if self.composing {
                self.close_compose(cx);
            } else if self.doc_panel.is_some() {
                self.close_doc_panel(cx);
            } else if self.confirm_delete.is_some()
                || self.confirm_delete_comment.is_some()
                || self.confirm_delete_workspace.is_some()
                || self.confirm_delete_thread.is_some()
            {
                self.confirm_delete = None;
                self.confirm_delete_comment = None;
                self.confirm_delete_workspace = None;
                self.confirm_delete_thread = None;
                cx.notify();
            } else if self.notice.is_some() {
                self.notice = None;
                cx.notify();
            } else if self.view == View::Board && self.selected.is_some() {
                self.selected = None;
                self.confirm_delete = None;
                self.confirm_delete_comment = None;
                self.reset_detail_drafts();
                self.logs.clear();
                self.view_run_id = None;
                cx.notify();
            } else {
                return;
            }
            cx.stop_propagation();
            return;
        }

        if self.shortcuts_open {
            if modifiers.secondary(cx) && !modifiers.alt && !modifiers.shift && key == "/" {
                self.shortcuts_open = false;
                cx.notify();
                cx.stop_propagation();
            }
            return;
        }
        if self.manage.is_some() || self.composing {
            return;
        }
        if !modifiers.secondary(cx) || modifiers.alt || modifiers.shift {
            return;
        }

        match key {
            "1" => self.view = View::Board,
            "2" => self.view = View::Inbox,
            "3" => self.view = View::Chat,
            "4" => self.view = View::Search,
            "5" => self.view = View::Agents,
            "6" => self.view = View::Settings,
            "k" => {
                self.view = View::Search;
                if let Some(input) = self.global_search_box.clone() {
                    input.update(cx, |state, cx| state.focus(window, cx));
                }
            }
            "n" => {
                self.open_compose(cx);
            }
            "/" => {
                self.shortcuts_open = true;
                cx.notify();
            }
            _ => return,
        }
        cx.notify();
        cx.stop_propagation();
    }

    /// 切换侧栏筛选；点「全部 / all」时清空所有筛选。
    pub(crate) fn toggle_filter(&mut self, key: &str) {
        // 手动改筛选就脱离已套用的视图，否则隐藏的日期/运行等约束
        // 会继续生效而界面上看不到。
        self.view_issue_ids = None;
        self.active_view_id = None;
        self.batch_selected.clear();
        if key == "all" {
            self.filters.clear();
            return;
        }
        if self.filters.contains(key) {
            self.filters.remove(key);
        } else {
            self.filters.insert(key.to_string());
        }
    }

    // ------------------------------------------------------------ 输入状态

    /// 惰性创建输入状态。输入框需要 `Window`，所以只能在渲染路径里建。
    fn ensure_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.new_title.is_none() {
            self.new_title = Some(cx.new(|cx| {
                InputState::new(window, cx).placeholder("标题（可留空，由描述自动生成）")
            }));
        }
        if self.new_body.is_none() {
            self.new_body = Some(cx.new(|cx| {
                let mut state = TextareaState::new(window, cx)
                    .placeholder("描述任务目标、背景或验收标准；标题留空时会自动生成");
                state.set_auto_grow(ui::BODY_MIN_ROWS, ui::BODY_MAX_ROWS, cx);
                state
            }));
        }
        if self.new_due.is_none() {
            self.new_due = Some(cx.new(|cx| {
                InputState::new(window, cx).placeholder("截止日期 YYYY-MM-DD（可选）")
            }));
        }
        if self.new_estimate.is_none() {
            self.new_estimate = Some(cx.new(|cx| {
                InputState::new(window, cx).placeholder("预估点数（整数，可选）")
            }));
        }
        if self.new_parent.is_none() {
            self.new_parent = Some(cx.new(|cx| {
                InputState::new(window, cx).placeholder("父任务 KEY（可选，如 MAIN-1）")
            }));
        }
        if self.new_stage.is_none() {
            self.new_stage = Some(cx.new(|cx| {
                InputState::new(window, cx).placeholder("子任务阶段（可选，正整数，如 1）")
            }));
        }
        if self.chat_input.is_none() {
            self.chat_input = Some(cx.new(|cx| {
                let mut state =
                    TextareaState::new(window, cx).placeholder("说点什么；@名字 会通知到人");
                state.set_auto_grow(ui::COMMENT_MIN_ROWS, ui::COMMENT_MAX_ROWS, cx);
                state
            }));
        }
        if self.new_thread_title.is_none() {
            self.new_thread_title = Some(cx.new(|cx| {
                InputState::new(window, cx).placeholder("新会话的标题")
            }));
        }
        if self.search_box.is_none() {
            self.search_box = Some(cx.new(|cx| {
                InputState::new(window, cx).placeholder("搜索任务、编号、描述…")
            }));
        }
        if self.global_search_box.is_none() {
            self.global_search_box = Some(cx.new(|cx| {
                InputState::new(window, cx).placeholder("全局搜索任务、评论、文档、聊天…")
            }));
        }
        if self.comment_box.is_none() {
            self.comment_box = Some(cx.new(|cx| {
                let mut state = TextareaState::new(window, cx)
                    .placeholder("写评论；写 @名字 会通知到人");
                state.set_auto_grow(ui::COMMENT_MIN_ROWS, ui::COMMENT_MAX_ROWS, cx);
                state
            }));
        }
        if self.review_note.is_none() {
            self.review_note = Some(cx.new(|cx| {
                InputState::new(window, cx).placeholder("评审意见（可选）")
            }));
        }
        if self.attachment_path.is_none() {
            self.attachment_path = Some(cx.new(|cx| {
                InputState::new(window, cx).placeholder("附件路径（本地文件，多个用逗号分隔）")
            }));
        }
        if self.comment_attachment_path.is_none() {
            self.comment_attachment_path = Some(cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("评论附件路径（可选，多个用逗号分隔）")
            }));
        }
        if self.doc_comment_box.is_none() {
            self.doc_comment_box = Some(cx.new(|cx| {
                let mut state = TextareaState::new(window, cx)
                    .placeholder("写文档讨论；写 @成员名 会通知到收件箱");
                state.set_auto_grow(2, 5, cx);
                state
            }));
        }
        if self.doc_quote_input.is_none() {
            self.doc_quote_input = Some(cx.new(|cx| {
                InputState::new(window, cx).placeholder("引用片段（可选，仅新讨论）")
            }));
        }
    }

    /// 新建任务弹窗里每个启用自定义属性各有一个输入框；按属性定义惰性创建。
    fn ensure_compose_property_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.composing {
            return;
        }
        let props: Vec<(IssuePropertyId, String)> = self
            .properties
            .iter()
            .filter(|prop| !prop.archived)
            .map(|prop| (prop.id, prop.property_type.label().to_string()))
            .collect();
        for (id, type_label) in props {
            if !self.new_properties.contains_key(&id) {
                let placeholder = format!("{type_label}，留空不设置");
                let input = cx.new(|cx| {
                    InputState::new(window, cx).placeholder(placeholder)
                });
                self.new_properties.insert(id, input);
            }
        }
    }

    /// 读一个输入框的当前文本。
    fn read_input<T: 'static>(
        state: &Option<Entity<T>>,
        cx: &Context<Self>,
        value: impl Fn(&T) -> String,
    ) -> String {
        state
            .as_ref()
            .map(|s| value(s.read(cx)))
            .unwrap_or_default()
    }

    /// 清空一个输入框。
    fn clear_input<T: 'static>(
        state: &Option<Entity<T>>,
        window: &mut Window,
        cx: &mut Context<Self>,
        set: impl Fn(&mut T, &mut Window, &mut Context<T>),
    ) {
        if let Some(s) = state.clone() {
            let mut window = window;
            s.update(cx, |inner, cx| set(inner, &mut window, cx));
        }
    }

    /// 管理模态的输入框。跟别的输入一样惰性创建：需要 `Window` 才能建。
    fn ensure_manage_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.manage.as_mut() else {
            return;
        };
        // 占位文案按类别来，写在输入框本身上
        let (name_ph, sub_ph, text_ph, extra_a_ph, extra_b_ph) = match form.kind {
            ManageKind::Issue => (
                "任务标题",
                "",
                "任务描述",
                "截止日期 YYYY-MM-DD（可选）",
                "预估点数（可选）",
            ),
            ManageKind::Comment => ("评论正文", "", "", "", ""),
            ManageKind::Relation => (
                "目标任务 KEY",
                "关系类型（blocks/blocked_by/relates/duplicates）",
                "",
                "",
                "",
            ),
            ManageKind::Parent => (
                "父任务 KEY（none 清除）",
                "",
                "",
                "",
                "",
            ),
            ManageKind::PullRequest => (
                "代码平台（如 github）",
                "PR 编号",
                "PR 链接 URL",
                "",
                "",
            ),
            ManageKind::Agent => (
                "智能体名字",
                "provider（用 `teamai provider ls` 查看 31 个内置 CLI 预设）",
                "追加在技能之后的系统提示词",
                "模型，留空用默认",
                "并发数",
            ),
            ManageKind::Member => ("成员名字", "邮箱（可选）", "", "", ""),
            ManageKind::Invite => ("受邀邮箱", "", "", "", ""),
            ManageKind::Integration => (
                "集成名字",
                "实例地址（可选，留空用官方站点）",
                "配置 JSON（可选），非敏感连接参数",
                "",
                "",
            ),
            ManageKind::Channel => (
                "渠道名字",
                "群/频道标识或 Webhook 地址（可选）",
                "配置 JSON（可选），如 {\"secret\":\"...\"} 或 Telegram token/api_base",
                "",
                "",
            ),
            ManageKind::Project => (
                "项目名",
                "英文短码，如 TEAM",
                "项目描述（可选）",
                "仓库地址（可选）",
                "默认分支，留空默认 main",
            ),
            ManageKind::Doc => (
                "文档标题",
                "项目短码（留空用第一个项目）",
                "这段文档会作为项目长期上下文进 Agent 提示词",
                "",
                "",
            ),
            ManageKind::State => (
                "状态列名",
                "颜色（#RRGGBB）",
                "",
                "类别（backlog/todo/in_progress/in_review/done/cancelled，新建必填）",
                "",
            ),
            ManageKind::Label => ("标签名", "#8b8f96", "", "", ""),
            ManageKind::Property => (
                "属性名",
                "类型（text/number/select/multi_select/date/checkbox/url/actor/multi_actor/multi_text/multi_url）",
                "属性说明（可选）",
                "选项（仅单选/多选）：Name:#color, Name2",
                "图标标识（可选）",
            ),
            ManageKind::PropertyValue => ("属性值", "", "", "", ""),
            ManageKind::Skill => ("技能名", "", "这段内容会进 Agent 的提示词", "", ""),
            ManageKind::Squad => ("小队名", "小队描述", "", "", ""),
            ManageKind::Autopilot => (
                "Autopilot 名字",
                "",
                "到点自动开任务时用这段提示词",
                "cron，留空则看 webhook 开关",
                "webhook 密钥，留空自动生成",
            ),
            ManageKind::AgentAccess => ("成员名字/编号", "智能体名字/编号", "", "", ""),
            ManageKind::Token => ("成员名字/编号", "令牌说明（可选）", "", "", ""),
            ManageKind::ProjectAccess => ("成员名字/编号", "项目短码", "", "", ""),
            ManageKind::Workspace => ("工作区名字", "短名（slug）", "", "", ""),
            ManageKind::BatchIssue => (
                "状态列名或类别（留空不改）",
                "负责人名字/我/none（留空不改）",
                "优先级 none/low/medium/high/urgent（留空不改）",
                "项目短码/名字/none（留空不改）",
                "小队名/none（留空不改）",
            ),
            ManageKind::View => (
                "视图名",
                "可见范围 private（仅自己）/ workspace（共享）",
                "筛选 query JSON（留空/{} 为全部）",
                "范围 workspace / my / project",
                "项目（项目视图用短码、名字或编号）",
            ),
        };
        let _ = &form;
        if form.name.is_none() {
            form.name = Some(cx.new(|cx| InputState::new(window, cx).placeholder(name_ph)));
        }
        if form.sub.is_none() {
            form.sub = Some(cx.new(|cx| InputState::new(window, cx).placeholder(sub_ph)));
        }
        if form.text.is_none() {
            form.text = Some(cx.new(|cx| {
                let mut state = TextareaState::new(window, cx).placeholder(text_ph);
                state.set_auto_grow(ui::BODY_MIN_ROWS, ui::BODY_MAX_ROWS, cx);
                state
            }));
        }
        if form.extra_a.is_none() {
            form.extra_a = Some(cx.new(|cx| InputState::new(window, cx).placeholder(extra_a_ph)));
        }
        if form.extra_b.is_none() {
            form.extra_b = Some(cx.new(|cx| InputState::new(window, cx).placeholder(extra_b_ph)));
        }
        if form.kind == ManageKind::Agent && form.extra_c.is_none() {
            form.extra_c = Some(cx.new(|cx| {
                InputState::new(window, cx).placeholder("thinking 级别（如 low/medium/high），留空用默认")
            }));
        }
        if form.kind == ManageKind::Project && form.extra_c.is_none() {
            form.extra_c = Some(cx.new(|cx| {
                InputState::new(window, cx).placeholder(
                    "工作流状态（逗号分隔；留空使用工作区默认，清空保存即重置）",
                )
            }));
        }
        if matches!(
            form.kind,
            ManageKind::Issue | ManageKind::View | ManageKind::BatchIssue
        ) && form.extra_c.is_none()
        {
            form.extra_c = Some(cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("子任务阶段 stage（正整数，留空为未分组）")
            }));
        }
        if form.kind == ManageKind::Agent && form.extra_d.is_none() {
            form.extra_d = Some(cx.new(|cx| {
                InputState::new(window, cx).placeholder(
                    "MCP 配置 JSON（可选，如 {\"mcpServers\":{\"local\":{\"command\":\"npx\"}}}）",
                )
            }));
        }
        if form.kind == ManageKind::View && form.extra_d.is_none() {
            form.extra_d = Some(cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("展示 display JSON（viewMode=list/board/table/gantt/swimlane）")
            }));
        }
        if form.kind == ManageKind::BatchIssue && form.extra_d.is_none() {
            form.extra_d = Some(cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("标签增减：+紧急,-旧标签（留空不改）")
            }));
        }

        // 初值只灌一次，之后就是用户自己输入的
        if form.filled {
            return;
        }
        form.filled = true;
        let prefill = form.prefill.clone();
        let set = |state: &Option<Entity<InputState>>,
                   value: String,
                   window: &mut Window,
                   cx: &mut Context<Self>| {
            if let Some(s) = state.clone() {
                let mut window = window;
                s.update(cx, |inner, cx| inner.set_value(&value, &mut window, cx));
            }
        };
        set(&form.name, prefill.name, window, cx);
        set(&form.sub, prefill.sub, window, cx);
        set(&form.extra_a, prefill.extra_a, window, cx);
        set(&form.extra_b, prefill.extra_b, window, cx);
        set(&form.extra_c, prefill.extra_c, window, cx);
        set(&form.extra_d, prefill.extra_d, window, cx);
        if let Some(s) = form.text.clone() {
            let value = prefill.text;
            let mut window = window;
            s.update(cx, |inner, cx| inner.set_value(&value, &mut window, cx));
        }
    }

    // ------------------------------------------------------------ 写操作

    /// 当前只筛了一个项目时，新建任务与看板状态列都以该项目为准。
    pub(crate) fn active_project_filter(&self) -> Option<ProjectId> {
        let mut ids = self.filters.iter().filter_map(|filter| {
            filter
                .strip_prefix("pj:")
                .and_then(|raw| raw.parse::<ProjectId>().ok())
        });
        let first = ids.next()?;
        if ids.next().is_some() {
            return None;
        }
        Some(first)
    }

    fn states_for_project(&self, project_id: Option<ProjectId>) -> Vec<WorkflowState> {
        if let Some(project_id) = project_id
            && let Ok(workflow) = self.team.project_workflow_info(project_id)
            && workflow.custom
        {
            return workflow.states;
        }
        self.states.clone()
    }

    pub(crate) fn compose_states(&self) -> Vec<WorkflowState> {
        self.states_for_project(self.new_project)
    }

    pub(crate) fn board_states(&self) -> Vec<WorkflowState> {
        self.states_for_project(self.active_project_filter())
    }

    pub(crate) fn select_new_project(&mut self, project: Option<ProjectId>) {
        self.new_project = project;
        if let Some(state_id) = self.new_state
            && !self
                .compose_states()
                .iter()
                .any(|state| state.id == state_id)
        {
            self.new_state = None;
        }
    }

    fn open_compose(&mut self, cx: &mut Context<Self>) {
        self.view = View::Board;
        self.composing = true;
        self.pending_parent_key = None;
        self.notice = None;
        if let Some(project_id) = self.active_project_filter() {
            self.select_new_project(Some(project_id));
        }
        if let Some(state_id) = self.new_state
            && !self
                .compose_states()
                .iter()
                .any(|state| state.id == state_id)
        {
            self.new_state = None;
        }
        cx.notify();
    }

    /// 看板列头「＋」：打开新建任务并预选该状态。
    pub(crate) fn open_compose_in_state(
        &mut self,
        state_id: StateId,
        cx: &mut Context<Self>,
    ) {
        self.open_compose(cx);
        if !self
            .compose_states()
            .iter()
            .any(|state| state.id == state_id)
        {
            self.new_project = None;
        }
        self.new_state = Some(state_id);
        cx.notify();
    }

    /// 打开新建表单，并预填父任务 KEY、项目与负责人。
    pub(crate) fn open_subtask_compose(&mut self, parent_id: IssueId, cx: &mut Context<Self>) {
        let Some(parent) = self.issue(parent_id).cloned() else {
            self.say("找不到父任务");
            cx.notify();
            return;
        };
        let key = self.issue_key(&parent);
        self.view = View::Board;
        self.composing = true;
        self.notice = None;
        self.pending_parent_key = Some(key);
        self.select_new_project(parent.project_id);
        self.new_assignee = None;
        self.new_agent = None;
        if let Some(assignee) = parent.assignee
            && let Some(member) = self.members.iter().find(|member| member.id == assignee)
        {
            if let Some(agent_id) = member.agent_id {
                self.new_agent = Some(agent_id);
            } else {
                self.new_assignee = Some(assignee);
            }
        }
        cx.notify();
    }

    fn close_compose(&mut self, cx: &mut Context<Self>) {
        self.composing = false;
        self.pending_parent_key = None;
        cx.notify();
    }

    fn read_new_property_values(
        &self,
        cx: &Context<Self>,
    ) -> Result<
        std::collections::BTreeMap<IssuePropertyId, serde_json::Value>,
        String,
    > {
        let mut values = std::collections::BTreeMap::new();
        for prop in self.properties.iter().filter(|prop| !prop.archived) {
            let Some(input) = self.new_properties.get(&prop.id) else {
                continue;
            };
            let raw = input.read(cx).value().to_string();
            if raw.trim().is_empty() {
                continue;
            }
            let value = parse_property_value_input(prop, &raw, &self.members)?;
            values.insert(prop.id, value);
        }
        Ok(values)
    }

    fn submit_new(&mut self, cx: &mut Context<Self>) {
        self.submit_new_mode(false, cx);
    }

    /// 创建成功后保留弹窗与项目/状态/负责人等选择，继续录入下一条。
    pub(crate) fn submit_new_continue(&mut self, cx: &mut Context<Self>) {
        self.submit_new_mode(true, cx);
    }

    fn submit_new_mode(&mut self, keep_open: bool, cx: &mut Context<Self>) {
        let title = Self::read_input(&self.new_title, cx, |s| s.value().to_string());
        let title = title.trim().to_string();
        let body = Self::read_input(&self.new_body, cx, |s| s.value().to_string());
        let body = body.trim().to_string();
        if title.is_empty() && body.is_empty() {
            self.say("标题和描述至少填写一个");
            cx.notify();
            return;
        }
        let due_raw = Self::read_input(&self.new_due, cx, |s| s.value().to_string());
        let due_raw = due_raw.trim();
        let due_at = if due_raw.is_empty() {
            None
        } else {
            match teamai_core::time::parse_date_ms(due_raw) {
                Some(ms) => Some(ms),
                None => {
                    self.say("截止日期格式应为 YYYY-MM-DD");
                    cx.notify();
                    return;
                }
            }
        };
        let estimate_raw = Self::read_input(&self.new_estimate, cx, |s| s.value().to_string());
        let estimate_raw = estimate_raw.trim();
        let estimate = if estimate_raw.is_empty() {
            None
        } else {
            match estimate_raw.parse::<i32>() {
                Ok(n) => Some(n),
                Err(_) => {
                    self.say("预估点数必须是整数");
                    cx.notify();
                    return;
                }
            }
        };
        let parent_key = Self::read_input(&self.new_parent, cx, |s| s.value().to_string());
        let stage_raw = Self::read_input(&self.new_stage, cx, |s| s.value().to_string());
        let stage = match parse_stage_input(&stage_raw) {
            Ok(stage) => stage,
            Err(error) => {
                self.say(error);
                cx.notify();
                return;
            }
        };
        let properties = match self.read_new_property_values(cx) {
            Ok(properties) => properties,
            Err(error) => {
                self.say(error);
                cx.notify();
                return;
            }
        };
        self.create_issue_with_options(
            title,
            body,
            due_at,
            estimate,
            parent_key.trim(),
            stage,
            self.new_state,
            properties,
            keep_open,
        );
        cx.notify();
    }

    /// 按当前表单创建任务。
    ///
    /// 项目、负责人、智能体、小队、标签都取表单上的选择，
    /// 一个都不落到「第一个」这种默认值上去。
    #[cfg(test)]
    fn create_issue(
        &mut self,
        title: String,
        body: String,
        due_at: Option<i64>,
        estimate: Option<i32>,
        parent_key: &str,
        stage: Option<i32>,
    ) -> bool {
        self.create_issue_with_options(
            title,
            body,
            due_at,
            estimate,
            parent_key,
            stage,
            self.new_state,
            std::collections::BTreeMap::new(),
            false,
        )
    }

    fn create_issue_with_options(
        &mut self,
        title: String,
        body: String,
        due_at: Option<i64>,
        estimate: Option<i32>,
        parent_key: &str,
        stage: Option<i32>,
        state_id: Option<StateId>,
        properties: std::collections::BTreeMap<IssuePropertyId, serde_json::Value>,
        keep_open: bool,
    ) -> bool {
        let mut new = NewIssue::new(title).body(body);
        new.priority = self.new_priority;
        new.due_at = due_at;
        new.estimate = estimate;
        new.stage = stage;
        new.state_id = state_id;
        new.properties = properties;
        if !parent_key.is_empty() && parent_key != "none" && parent_key != "-" && parent_key != "0"
        {
            match self.team.issue_by_key(parent_key) {
                Ok(Some(parent)) => new.parent = Some(parent.id),
                Ok(None) => {
                    self.say(format!("找不到父任务：{parent_key}"));
                    return false;
                }
                Err(e) => {
                    self.say(format!("父任务无效：{e}"));
                    return false;
                }
            }
        }
        new.project_id = self.new_project;
        new.squad_id = self.new_squad;
        new.labels = self.new_labels.iter().copied().collect();
        // 智能体负责人：智能体本身也有一个同名成员，指派要用成员 id
        if let Some(agent_id) = self.new_agent {
            match self.team.members().ok().and_then(|ms| {
                ms.into_iter()
                    .find(|m| m.agent_id == Some(agent_id))
                    .map(|m| m.id)
            }) {
                Some(member_id) => new.assignee = Some(member_id),
                None => {
                    self.say("这个智能体还没有对应的成员，无法指派");
                    return false;
                }
            }
        } else {
            new.assignee = self.new_assignee;
        }
        match self.team.create_issue(new) {
            Ok(issue) => {
                self.reset_detail_drafts();
                self.selected = Some(issue.id);
                self.composing = keep_open;
                let dispatched = self.claim_now(issue.id);
                self.say(if dispatched {
                    format!("已创建 #{}，已派给负责人", issue.number)
                } else {
                    format!("已创建 #{}", issue.number)
                });
                // 输入框整个丢掉，下次渲染重建一个空的
                self.new_title = None;
                self.new_body = None;
                self.new_due = None;
                self.new_estimate = None;
                self.new_parent = None;
                self.new_stage = None;
                self.pending_parent_key = None;
                self.new_properties.clear();
                if !keep_open {
                    self.new_priority = IssuePriority::None;
                    self.new_project = None;
                    self.new_state = None;
                    self.new_assignee = None;
                    self.new_agent = None;
                    self.new_labels.clear();
                    self.new_squad = None;
                }
                self.reload();
                true
            }
            Err(e) => {
                self.say(format!("创建失败：{e}"));
                false
            }
        }
    }

    fn open_thread(&mut self, id: ChatThreadId, cx: &mut Context<Self>) {
        if self.active_thread != Some(id) {
            self.chat_input = None;
        }
        self.active_thread = Some(id);
        self.rename_thread_target = None;
        self.confirm_delete_thread = None;
        self.chat_messages = self.team.messages(id, CHAT_LIMIT).unwrap_or_default();
        cx.notify();
    }

    pub(crate) fn begin_rename_thread(
        &mut self,
        id: ChatThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(title) = self.threads.iter().find(|t| t.id == id).map(|t| t.title.clone()) else {
            return;
        };
        self.rename_thread_target = Some(id);
        Self::clear_input(&self.new_thread_title, window, cx, |state, window, cx| {
            state.set_value(title.clone(), window, cx);
        });
        self.say("改好标题后点「保存改名」");
        cx.notify();
    }

    pub(crate) fn cancel_rename_thread(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.rename_thread_target = None;
        Self::clear_input(&self.new_thread_title, window, cx, |state, window, cx| {
            state.set_value("", window, cx);
        });
        cx.notify();
    }

    pub(crate) fn delete_thread_ui(&mut self, id: ChatThreadId, cx: &mut Context<Self>) {
        if self.confirm_delete_thread != Some(id) {
            self.confirm_delete_thread = Some(id);
            self.say("再点一次「确认删除会话」才会删除");
            cx.notify();
            return;
        }
        match self.team.delete_thread(id) {
            Ok(()) => {
                self.confirm_delete_thread = None;
                if self.rename_thread_target == Some(id) {
                    self.rename_thread_target = None;
                }
                if self.active_thread == Some(id) {
                    self.active_thread = None;
                    self.chat_input = None;
                    self.chat_messages.clear();
                }
                self.say("会话已删除");
                self.reload();
            }
            Err(e) => {
                self.confirm_delete_thread = None;
                self.say(format!("删除会话失败：{e}"));
            }
        }
        cx.notify();
    }

    fn create_thread(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = Self::read_input(&self.new_thread_title, cx, |s| s.value().to_string());
        let title = title.trim().to_string();
        if let Some(target) = self.rename_thread_target {
            if title.is_empty() {
                self.say("会话标题不能为空");
                cx.notify();
                return;
            }
            match self.team.rename_thread(target, title) {
                Ok(thread) => {
                    self.rename_thread_target = None;
                    self.confirm_delete_thread = None;
                    self.say(format!("会话已改名：{}", thread.title));
                }
                Err(e) => self.say(format!("改名失败：{e}")),
            }
            Self::clear_input(&self.new_thread_title, window, cx, |s, w, cx| {
                s.set_value("", w, cx);
            });
            self.reload();
            cx.notify();
            return;
        }
        if title.is_empty() {
            // 空白就别拦人：按当前时间起个能认出来的名字
            let now = teamai_core::time::now_ms();
            let title = format!("会话 {}", teamai_core::time::humanize(now, now));
            match self.team.create_thread(title) {
                Ok(t) => {
                    self.chat_input = None;
                    self.active_thread = Some(t.id);
                    self.say("已建会话");
                }
                Err(e) => self.say(format!("建会话失败：{e}")),
            }
        } else {
            match self.team.create_thread(title) {
                Ok(t) => {
                    self.chat_input = None;
                    self.active_thread = Some(t.id);
                    self.say("已建会话");
                }
                Err(e) => self.say(format!("建会话失败：{e}")),
            }
        }
        Self::clear_input(&self.new_thread_title, window, cx, |s, w, cx| s.set_value("", w, cx));
        self.reload();
        cx.notify();
    }

    fn send_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread) = self.active_thread else {
            self.say("先开一个会话");
            cx.notify();
            return;
        };
        let body = Self::read_input(&self.chat_input, cx, |s| s.value().to_string());
        let body = body.trim().to_string();
        if body.is_empty() {
            self.say("消息不能为空");
            cx.notify();
            return;
        }
        let direct = self
            .threads
            .iter()
            .find(|t| t.id == thread)
            .is_some_and(|t| t.is_direct());
        let team = Arc::clone(&self.team);
        match self
            .rt
            .block_on(async move { team.send_message(thread, body) })
        {
            Ok(_) => self.say(if direct {
                "已发送，等待智能体回复"
            } else {
                "已发送"
            }),
            Err(e) => self.say(format!("发送失败：{e}")),
        }
        Self::clear_input(&self.chat_input, window, cx, |s, w, cx| s.set_value("", w, cx));
        self.reload();
        cx.notify();
    }

    /// 新建一个仅自己可见的 1:1 私聊。
    fn create_direct_chat(&mut self, agent_id: AgentId) {
        match self.team.create_direct_thread(agent_id, None, None) {
            Ok(thread) => {
                self.active_thread = Some(thread.id);
                self.chat_input = None;
                self.rename_thread_target = None;
                self.confirm_delete_thread = None;
                self.say(format!("已新建私聊：{}", thread.title));
            }
            Err(e) => self.say(format!("新建私聊失败：{e}")),
        }
        self.reload();
    }

    /// 停止当前私聊正在进行的智能体回复。
    fn stop_chat(&mut self) {
        let Some(thread) = self.active_thread else {
            return;
        };
        match self.team.stop_thread(thread) {
            Ok(true) => self.say("已请求停止回复"),
            Ok(false) => self.say("这条会话当前没有进行中的回复"),
            Err(e) => self.say(format!("停止失败：{e}")),
        }
        self.reload();
    }

    /// 把一条聊天消息变成任务派出去。跑完照常进评审，不绕过人。
    fn dispatch_message(&mut self, message: ChatMessage) {
        let Some(thread) = self.active_thread else {
            return;
        };
        let Some(agent) = self.agents.first().cloned() else {
            self.say("还没有智能体");
            return;
        };
        let team = Arc::clone(&self.team);
        let result = self
            .rt
            .block_on(async move { team.dispatch_from_chat(thread, message.id, agent.id) });
        match result {
            Ok((issue, run)) => {
                self.reset_detail_drafts();
                self.selected = Some(issue);
                self.view = View::Board;
                self.say(format!("已派给 {}，运行 {run}", agent.name));
            }
            Err(e) => self.say(format!("派发失败：{e}")),
        }
        self.reload();
    }

    fn submit_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.selected else {
            self.say("先选一个任务");
            cx.notify();
            return;
        };
        let body = Self::read_input(&self.comment_box, cx, |s| s.value().to_string());
        let body = body.trim().to_string();
        if body.is_empty() {
            self.say("评论不能为空");
            cx.notify();
            return;
        }
        let raw_paths = Self::read_input(&self.comment_attachment_path, cx, |s| {
            s.value().to_string()
        });
        let files = match split_attachment_paths(&raw_paths)
            .iter()
            .map(|path| NewAttachment::from_path(path))
            .collect::<Result<Vec<_>, _>>()
        {
            Ok(files) => files,
            Err(e) => {
                self.say(format!("附件读取失败：{e}"));
                cx.notify();
                return;
            }
        };
        match self.team.comment(id, body) {
            Ok(comment) => {
                let mut attachment_errors = Vec::new();
                for file in files {
                    if let Err(e) = self.team.upload_attachment(id, Some(comment.id), file) {
                        attachment_errors.push(e.to_string());
                    }
                }
                let team = Arc::clone(&self.team);
                let report = self
                    .rt
                    .block_on(async move { team.relay_mentions_report(id, &comment) })
                    .unwrap_or_default();
                let mut message = "评论已发送".to_string();
                if !report.dispatched.is_empty() {
                    message.push_str(&format!("；@ 接力给 {}", report.dispatched.join("、")));
                }
                if !report.queued.is_empty() {
                    message.push_str(&format!(
                        "；已排队给 {}，等当前运行结束",
                        report.queued.join("、")
                    ));
                }
                if !attachment_errors.is_empty() {
                    message.push_str(&format!(
                        "；附件上传失败：{}",
                        attachment_errors.join("；")
                    ));
                }
                self.say(message);
            }
            Err(e) => self.say(format!("发送失败：{e}")),
        }
        Self::clear_input(&self.comment_box, window, cx, |s, w, cx| s.set_value("", w, cx));
        Self::clear_input(&self.comment_attachment_path, window, cx, |s, w, cx| {
            s.set_value("", w, cx)
        });
        self.reload();
        cx.notify();
    }

    fn upload_issue_attachments(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(issue_id) = self.selected else {
            self.say("先选一个任务");
            cx.notify();
            return;
        };
        let raw_paths = Self::read_input(&self.attachment_path, cx, |s| s.value().to_string());
        let paths = split_attachment_paths(&raw_paths);
        if paths.is_empty() {
            self.say("请填写附件路径");
            cx.notify();
            return;
        }
        let files = match paths
            .iter()
            .map(|path| NewAttachment::from_path(path))
            .collect::<Result<Vec<_>, _>>()
        {
            Ok(files) => files,
            Err(e) => {
                self.say(format!("附件读取失败：{e}"));
                cx.notify();
                return;
            }
        };
        let mut uploaded = 0usize;
        let mut errors = Vec::new();
        for file in files {
            match self.team.upload_attachment(issue_id, None, file) {
                Ok(_) => uploaded += 1,
                Err(e) => errors.push(e.to_string()),
            }
        }
        let mut message = format!("已上传 {uploaded} 个附件");
        if !errors.is_empty() {
            message.push_str(&format!("；失败：{}", errors.join("；")));
        }
        self.say(message);
        Self::clear_input(&self.attachment_path, window, cx, |s, w, cx| {
            s.set_value("", w, cx)
        });
        self.reload();
        cx.notify();
    }

    fn delete_attachment_ui(&mut self, id: AttachmentId, cx: &mut Context<Self>) {
        match self.team.delete_attachment(id) {
            Ok(attachment) => self.say(format!("已删除附件 {}", attachment.filename)),
            Err(e) => self.say(format!("删除附件失败：{e}")),
        }
        self.reload();
        cx.notify();
    }

    /// 附件在交付物版本列表中的序号（1 起）；描述附件返回 `None`。
    pub(crate) fn attachment_version(&self, id: AttachmentId) -> Option<usize> {
        self.deliverables.iter().find_map(|deliverable| {
            deliverable
                .versions
                .iter()
                .position(|version| version.id == id)
                .map(|index| index + 1)
        })
    }

    fn dispatch(&mut self, issue_id: IssueId, agent_id: teamai_core::ids::AgentId) {
        let team = Arc::clone(&self.team);
        let result = self.rt.block_on(async move { team.dispatch(issue_id, agent_id) });
        match result {
            Ok(run) => self.say(format!("已派发，运行 {run}")),
            Err(e) => self.say(format!("派发失败：{e}")),
        }
        self.reload();
    }

    fn cancel(&mut self, run_id: teamai_core::ids::RunId) {
        if self.team.cancel_run(run_id) {
            self.say("已请求取消，等待 Agent 收尾");
        } else {
            self.say("这次运行已经结束了");
        }
        self.reload();
    }

    fn retry_run(&mut self, run_id: teamai_core::ids::RunId) {
        let team = Arc::clone(&self.team);
        let result = self.rt.block_on(async move { team.retry_run(run_id) });
        match result {
            Ok(new_run) => self.say(format!("已重试，新运行 {new_run}")),
            Err(e) => self.say(format!("重试失败：{e}")),
        }
        self.reload();
    }

    fn decide_permission(&mut self, entry_id: i64, option_id: &str) {
        if self.team.perms().decide(entry_id, option_id) {
            self.say("已回复权限请求");
        } else {
            self.say("这条请求已经不在了");
        }
        self.reload();
    }

    fn review(
        &mut self,
        issue_id: IssueId,
        verdict: teamai_core::exec::ReviewVerdict,
        cx: &mut Context<Self>,
    ) {
        let body = Self::read_input(&self.review_note, cx, |s| s.value().to_string());
        let body = body.trim().to_string();
        match self.team.submit_review(issue_id, verdict, &body) {
            Ok(_) => self.say(format!("评审已提交：{}", verdict.label())),
            Err(e) => self.say(format!("评审失败：{e}")),
        }
        self.review_note = None;
        self.reload();
    }

    /// 把卡片放到某一列。
    ///
    /// 拖拽只是操作方式，规则不变：仍然要过状态机，非法迁移直接说清楚为什么。
    fn drop_card(&mut self, issue_id: IssueId, target: teamai_core::ids::StateId) {
        let Some(target_state) = self.states.iter().find(|s| s.id == target).cloned() else {
            return;
        };
        let Some(issue) = self.issue(issue_id).cloned() else {
            return;
        };
        if issue.state_id == target {
            return;
        }
        if let Some(from) = self.state_of(issue.state_id).map(|s| s.category)
            && !from.can_transition_to(target_state.category)
        {
            self.say(format!(
                "「{}」不能直接到「{}」",
                from.label(),
                target_state.name
            ));
            return;
        }
        match self.team.move_issue(issue_id, target) {
            Ok(_) => self.say(format!("已移到 {}", target_state.name)),
            Err(e) => self.say(format!("迁移失败：{e}")),
        }
        self.reload();
    }

    fn move_to(&mut self, issue_id: IssueId, category: StateCategory) {
        match self.team.move_issue_to(issue_id, category) {
            Ok(_) => self.say(format!("已移到 {}", category.label())),
            Err(e) => self.say(format!("迁移失败：{e}")),
        }
        self.reload();
    }

    /// 把任务挂到小队或移出小队。
    fn assign_squad(&mut self, issue_id: IssueId, squad: Option<SquadId>) {
        match self.team.assign_squad(issue_id, squad) {
            Ok(updated) => {
                let who = updated
                    .assignee
                    .and_then(|id| self.member_name(id))
                    .unwrap_or_else(|| "未指派".to_string());
                let dispatched = squad.is_some() && self.claim_now(updated.id);
                self.say(match squad {
                    Some(_) if dispatched => format!("已改挂小队，负责人：{who}，已派活"),
                    Some(_) => format!("已改挂小队，负责人：{who}"),
                    None => "已移出小队".to_string(),
                });
            }
            Err(e) => self.say(format!("改挂失败：{e}")),
        }
        self.reload();
    }

    /// 改任务负责人；选了智能体成员时立刻尝试派活。
    pub(crate) fn assign_assignee(&mut self, issue_id: IssueId, assignee: Option<MemberId>) {
        match self.team.assign(issue_id, assignee) {
            Ok(updated) => {
                let who = assignee
                    .and_then(|id| self.member_name(id))
                    .unwrap_or_else(|| "未指派".to_string());
                let is_agent = updated
                    .assignee
                    .and_then(|id| self.agent_of_member(id))
                    .is_some();
                let dispatched = is_agent && self.claim_now(updated.id);
                self.say(match assignee {
                    Some(_) if dispatched => format!("负责人已改为 {who}，已派活"),
                    Some(_) => format!("负责人已改为 {who}"),
                    None => "已清空负责人".to_string(),
                });
            }
            Err(e) => self.say(format!("改负责人失败：{e}")),
        }
        self.reload();
    }

    /// 设置或清除子任务阶段。
    pub(crate) fn set_issue_stage_ui(&mut self, issue_id: IssueId, stage: Option<i32>) {
        match self.team.set_stage(issue_id, stage) {
            Ok(updated) => self.say(match updated.stage {
                Some(stage) => format!("{} 阶段已改为 {stage}", self.issue_key(&updated)),
                None => format!("{} 已清除阶段", self.issue_key(&updated)),
            }),
            Err(e) => self.say(format!("设置阶段失败：{e}")),
        }
        self.reload();
    }

    /// 改任务所属项目；目标项目内会重新分配编号，任务 key 随之变化。
    pub(crate) fn assign_project(&mut self, issue_id: IssueId, project_id: Option<ProjectId>) {
        match self.team.set_project(issue_id, project_id) {
            Ok(updated) => {
                let label = project_id
                    .and_then(|id| self.projects.iter().find(|p| p.id == id))
                    .map(|p| format!("{}（{}）", p.name, p.key))
                    .unwrap_or_else(|| "无项目".into());
                self.say(format!("任务已移到项目：{label}，当前编号 #{}", updated.number));
            }
            Err(e) => self.say(format!("改项目失败：{e}")),
        }
        self.reload();
    }

    fn toggle_issue_label(&mut self, issue_id: IssueId, label_id: LabelId) {
        let Some(issue) = self.issues.iter().find(|i| i.id == issue_id) else {
            return;
        };
        let adding = !issue.labels.contains(&label_id);
        let name = self
            .labels
            .iter()
            .find(|l| l.id == label_id)
            .map(|l| l.name.clone())
            .unwrap_or_default();
        let res = if adding {
            self.team.add_label(issue_id, label_id)
        } else {
            self.team.remove_label(issue_id, label_id)
        };
        match res {
            Ok(_) => self.say(format!(
                "{}标签「{}」",
                if adding { "已加" } else { "已移除" },
                name
            )),
            Err(e) => self.say(format!("标签操作失败：{e}")),
        }
        self.reload();
    }

    /// 清除任务上的一个自定义属性值。
    pub(crate) fn clear_issue_property_ui(
        &mut self,
        issue_id: IssueId,
        property_id: teamai_core::ids::IssuePropertyId,
    ) {
        let name = self
            .properties
            .iter()
            .find(|prop| prop.id == property_id)
            .map(|prop| prop.name.clone())
            .unwrap_or_default();
        match self.team.clear_issue_property(issue_id, property_id) {
            Ok(issue) => self.say(format!(
                "{} 已清除属性「{}」",
                self.issue_key(&issue),
                name
            )),
            Err(e) => self.say(format!("清除属性值失败：{e}")),
        }
        self.reload();
    }

    /// 归档或取消归档一个自定义属性定义。
    pub(crate) fn set_property_archived_ui(
        &mut self,
        id: teamai_core::ids::IssuePropertyId,
        archived: bool,
    ) {
        match self.team.set_property_archived(id, archived) {
            Ok(prop) => self.say(format!(
                "{} 已{}",
                prop.name,
                if prop.archived { "归档" } else { "取消归档" }
            )),
            Err(e) => self.say(format!("归档属性失败：{e}")),
        }
        self.reload();
    }

    /// 删除任务：详情按钮第一次点击只进入确认态，第二次才真正删除。
    pub(crate) fn delete_issue_ui(&mut self, issue_id: IssueId, cx: &mut Context<Self>) {
        if self.confirm_delete != Some(issue_id) {
            self.confirm_delete = Some(issue_id);
            self.say("再点一次「确认删除任务」才会删除任务");
            cx.notify();
            return;
        }
        match self.team.delete_issue(issue_id) {
            Ok(()) => {
                if self.selected == Some(issue_id) {
                    self.selected = None;
                    self.reset_detail_drafts();
                }
                self.confirm_delete = None;
                self.say("任务已删除");
                self.reload();
            }
            Err(e) => {
                self.confirm_delete = None;
                self.say(format!("删除任务失败：{e}"));
                self.reload();
            }
        }
        cx.notify();
    }

    /// 复制当前任务并自动选中新副本。
    pub(crate) fn clone_issue_ui(&mut self, issue_id: IssueId, cx: &mut Context<Self>) {
        match self.team.clone_issue(issue_id, None) {
            Ok(clone) => {
                self.reset_detail_drafts();
                self.selected = Some(clone.id);
                self.confirm_delete = None;
                self.confirm_delete_comment = None;
                self.say(format!("已复制为 {}", self.issue_key(&clone)));
                self.reload();
            }
            Err(e) => {
                self.say(format!("复制任务失败：{e}"));
                self.reload();
            }
        }
        cx.notify();
    }

    /// 解除一条任务关联并刷新详情。
    pub(crate) fn remove_relation_ui(
        &mut self,
        from: IssueId,
        to: IssueId,
        kind: teamai_core::issue::RelationKind,
        cx: &mut Context<Self>,
    ) {
        match self.team.remove_issue_relation(from, to, kind) {
            Ok(()) => {
                self.say(format!("已解除{}关系", kind.label()));
                self.reload();
            }
            Err(e) => self.say(format!("解除关联失败：{e}")),
        }
        cx.notify();
    }

    pub(crate) fn unlink_pr_ui(
        &mut self,
        issue_id: IssueId,
        pr_id: teamai_core::ids::PullRequestId,
        cx: &mut Context<Self>,
    ) {
        match self.team.unlink_pull_request(issue_id, pr_id) {
            Ok(()) => {
                self.say("已解除 PR 关联");
                self.reload();
            }
            Err(e) => self.say(format!("解除 PR 关联失败：{e}")),
        }
        cx.notify();
    }

    pub(crate) fn update_pr_status_ui(
        &mut self,
        issue_id: IssueId,
        pr_id: teamai_core::ids::PullRequestId,
        status: teamai_core::integration::PullRequestStatus,
        cx: &mut Context<Self>,
    ) {
        match self.team.update_pull_request_status(issue_id, pr_id, status) {
            Ok(pr) => {
                self.say(format!("PR #{} 状态已更新为 {}", pr.number, pr.status.label()));
                self.reload();
            }
            Err(e) => self.say(format!("更新 PR 状态失败：{e}")),
        }
        cx.notify();
    }

    /// 进程内切换工作区：清空当前选中与详情缓存，再整体刷新。
    fn switch_workspace(&mut self, selector: &str) {
        match self.team.switch_workspace(selector) {
            Ok(ws) => {
                self.selected = None;
                self.reset_detail_drafts();
                self.comments.clear();
                self.logs.clear();
                self.latest_run = None;
                self.active_thread = None;
                self.chat_input = None;
                self.manage = None;
                self.say(format!("已切换到工作区 {}（{}）", ws.name, ws.slug));
            }
            Err(e) => self.say(format!("切换工作区失败：{e}")),
        }
        self.reload();
    }

    /// 重新探测本机 provider CLI，并刷新运行时列表。
    pub(crate) fn detect_runtimes(&mut self, cx: &mut Context<Self>) {
        match self.team.detect_local_runtime_apps() {
            Ok(apps) => {
                self.reload();
                self.say(format!("已探测到 {} 个本机 provider CLI", apps.len()));
            }
            Err(e) => self.say(format!("探测运行时失败：{e}")),
        }
        cx.notify();
    }

    /// 从仓库 `.teamai/skills/*.md` 同步技能并刷新设置页。
    pub(crate) fn sync_repo_skills(&mut self, cx: &mut Context<Self>) {
        match self.team.sync_repo_skills() {
            Ok(report) => self.say(format!(
                "技能同步完成：新增 {}，更新 {}，未变 {}，移除 {}，跳过本地同名 {}",
                report.created,
                report.updated,
                report.unchanged,
                report.removed,
                report.skipped_local
            )),
            Err(e) => self.say(format!("同步技能失败：{e}")),
        }
        self.reload();
        cx.notify();
    }

    pub(crate) fn sync_project_docs(
        &mut self,
        project_id: ProjectId,
        cx: &mut Context<Self>,
    ) {
        match self.team.sync_repo_project_docs(project_id) {
            Ok(report) => self.say(format!(
                "项目文档同步完成：新增 {}，更新 {}，未变 {}，移除 {}，跳过本地同名 {}",
                report.created,
                report.updated,
                report.unchanged,
                report.removed,
                report.skipped_local
            )),
            Err(e) => self.say(format!("同步项目文档失败：{e}")),
        }
        self.reload();
        cx.notify();
    }

    // ------------------------------------------------------------ 文档协同

    fn doc_panel_current(&self) -> Option<ProjectDoc> {
        self.doc_panel
            .and_then(|id| self.project_docs.iter().find(|doc| doc.id == id).cloned())
    }

    fn reload_doc_panel(&mut self) {
        let Some(doc_id) = self.doc_panel else {
            self.doc_revisions.clear();
            self.doc_comments.clear();
            return;
        };
        let Some(doc) = self
            .project_docs
            .iter()
            .find(|doc| doc.id == doc_id)
            .cloned()
        else {
            self.doc_panel = None;
            self.doc_revisions.clear();
            self.doc_comments.clear();
            self.doc_reply_to = None;
            return;
        };
        self.doc_revisions = self
            .team
            .doc_revisions(doc.project_id, doc.id)
            .unwrap_or_default();
        self.doc_comments = self
            .team
            .doc_comments(doc.project_id, doc.id)
            .unwrap_or_default();
        if let Some(reply) = self.doc_reply_to
            && !self.doc_comments.iter().any(|comment| comment.id == reply)
        {
            self.doc_reply_to = None;
        }
    }

    pub(crate) fn open_doc_panel(&mut self, id: DocId, cx: &mut Context<Self>) {
        self.doc_panel = Some(id);
        self.doc_reply_to = None;
        self.doc_comment_box = None;
        self.doc_quote_input = None;
        self.reload_doc_panel();
        cx.notify();
    }

    pub(crate) fn close_doc_panel(&mut self, cx: &mut Context<Self>) {
        self.doc_panel = None;
        self.doc_revisions.clear();
        self.doc_comments.clear();
        self.doc_reply_to = None;
        self.doc_comment_box = None;
        self.doc_quote_input = None;
        cx.notify();
    }

    pub(crate) fn submit_doc_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.doc_panel_current() else {
            self.say("先打开一个文档");
            cx.notify();
            return;
        };
        let body = Self::read_input(&self.doc_comment_box, cx, |s| s.value().to_string());
        let body = body.trim().to_string();
        if body.is_empty() {
            self.say("文档评论不能为空");
            cx.notify();
            return;
        }
        let quote = if self.doc_reply_to.is_none() {
            Self::read_input(&self.doc_quote_input, cx, |s| s.value().to_string())
                .trim()
                .to_string()
        } else {
            String::new()
        };
        let result = self.team.add_doc_comment(
            doc.project_id,
            doc.id,
            body,
            (!quote.is_empty()).then_some(quote.as_str()),
            self.doc_reply_to,
        );
        match result {
            Ok(comment) => {
                self.say(format!("已发表文档评论 {}", comment.id));
                self.doc_reply_to = None;
                Self::clear_input(&self.doc_comment_box, window, cx, |s, w, cx| {
                    s.set_value("", w, cx)
                });
                Self::clear_input(&self.doc_quote_input, window, cx, |s, w, cx| {
                    s.set_value("", w, cx)
                });
                self.reload();
            }
            Err(e) => self.say(format!("发表文档评论失败：{e}")),
        }
        cx.notify();
    }

    pub(crate) fn set_doc_reply_to(&mut self, id: DocCommentId, cx: &mut Context<Self>) {
        self.doc_reply_to = Some(id);
        cx.notify();
    }

    pub(crate) fn cancel_doc_reply(&mut self, cx: &mut Context<Self>) {
        self.doc_reply_to = None;
        cx.notify();
    }

    pub(crate) fn resolve_doc_comment_ui(
        &mut self,
        id: DocCommentId,
        resolved: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(doc) = self.doc_panel_current() else {
            self.say("先打开一个文档");
            cx.notify();
            return;
        };
        match self
            .team
            .set_doc_comment_resolved(doc.project_id, doc.id, id, resolved)
        {
            Ok(comment) => self.say(if comment.resolved {
                format!("讨论 {} 已解决", comment.id)
            } else {
                format!("讨论 {} 已重新打开", comment.id)
            }),
            Err(e) => self.say(format!("更新讨论状态失败：{e}")),
        }
        self.reload();
        cx.notify();
    }

    pub(crate) fn delete_doc_comment_ui(&mut self, id: DocCommentId, cx: &mut Context<Self>) {
        let Some(doc) = self.doc_panel_current() else {
            self.say("先打开一个文档");
            cx.notify();
            return;
        };
        match self
            .team
            .delete_doc_comment(doc.project_id, doc.id, id)
        {
            Ok(()) => {
                if self.doc_reply_to == Some(id) {
                    self.doc_reply_to = None;
                }
                self.say("已删除文档评论");
            }
            Err(e) => self.say(format!("删除文档评论失败：{e}")),
        }
        self.reload();
        cx.notify();
    }

    pub(crate) fn restore_doc_revision_ui(
        &mut self,
        revision: i64,
        cx: &mut Context<Self>,
    ) {
        let Some(doc) = self.doc_panel_current() else {
            self.say("先打开一个文档");
            cx.notify();
            return;
        };
        match self
            .team
            .restore_project_doc_revision(doc.project_id, doc.id, revision)
        {
            Ok(restored) => self.say(format!(
                "已回滚到 v{}，当前 v{}",
                revision, restored.revision
            )),
            Err(e) => self.say(format!("回滚失败：{e}")),
        }
        self.reload();
        cx.notify();
    }

    pub(crate) fn run_global_search(&mut self, cx: &mut Context<Self>) {
        let query = Self::read_input(&self.global_search_box, cx, |s| s.value().to_string());
        let query = query.trim().to_string();
        if query.is_empty() {
            self.global_search_results = None;
            self.say("请输入搜索关键词");
            cx.notify();
            return;
        }
        match self
            .team
            .search_filtered(&query, 20, self.search_kind.as_deref())
        {
            Ok(results) => {
                self.say(format!("搜索到 {} 条结果", results.total));
                self.global_search_results = Some(results);
            }
            Err(e) => self.say(format!("搜索失败：{e}")),
        }
        cx.notify();
    }

    /// 切换全局搜索类型筛选；None 清空，已选类型可多选。
    pub(crate) fn toggle_search_kind(&mut self, kind: Option<&str>, cx: &mut Context<Self>) {
        let Some(kind) = kind.map(str::trim).filter(|s| !s.is_empty()) else {
            self.search_kind = None;
            self.run_global_search(cx);
            return;
        };
        let mut list: Vec<String> = self
            .search_kind
            .as_deref()
            .map(|raw| {
                raw.split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        if let Some(pos) = list.iter().position(|k| k == kind) {
            list.remove(pos);
        } else {
            list.push(kind.to_string());
        }
        self.search_kind = if list.is_empty() {
            None
        } else {
            Some(list.join(","))
        };
        self.run_global_search(cx);
    }

    pub(crate) fn open_search_issue(&mut self, id: IssueId, cx: &mut Context<Self>) {
        self.view = View::Board;
        self.detail_tab = DetailTab::Detail;
        self.view_run_id = None;
        self.reset_detail_drafts();
        self.selected = Some(id);
        self.confirm_delete = None;
        self.logs.clear();
        self.last_log_seq = 0;
        self.follow_tail = true;
        self.reload();
        cx.notify();
    }

    /// 从搜索结果打开某条评论所属任务并切到评论区。
    pub(crate) fn open_search_comment(&mut self, issue_id: IssueId, cx: &mut Context<Self>) {
        self.open_search_issue(issue_id, cx);
        self.detail_tab = DetailTab::Comment;
        self.reload_detail();
        cx.notify();
    }

    pub(crate) fn delete_workspace_ui(
        &mut self,
        id: teamai_core::ids::WorkspaceId,
        cx: &mut Context<Self>,
    ) {
        if id == self.team.workspace().id {
            self.confirm_delete_workspace = None;
            self.say("不能删除当前工作区，请先切换到其他工作区");
            cx.notify();
            return;
        }
        if self.confirm_delete_workspace != Some(id) {
            self.confirm_delete_workspace = Some(id);
            self.say("再点一次「确认删除」才会删除工作区");
            cx.notify();
            return;
        }
        match self.team.delete_workspace(&id.to_string()) {
            Ok(ws) => {
                self.confirm_delete_workspace = None;
                self.say(format!("已删除工作区：{}（{}）", ws.name, ws.slug));
                self.reload();
            }
            Err(e) => {
                self.confirm_delete_workspace = None;
                self.say(format!("删除工作区失败：{e}"));
            }
        }
        cx.notify();
    }

    /// 负责人是智能体时立刻派活，不等后台调度器。
    fn claim_now(&self, issue_id: IssueId) -> bool {
        let _guard = self.rt.enter();
        self.team.claim_issue(issue_id)
    }

    fn mark_all_read(&mut self) {
        match self.team.mark_all_inbox_read() {
            Ok(n) => self.say(format!("已读 {n} 条")),
            Err(e) => self.say(format!("操作失败：{e}")),
        }
        self.reload();
    }

    pub(crate) fn mark_inbox_kinds_read_ui(
        &mut self,
        kinds: Vec<teamai_core::collab::InboxKind>,
        cx: &mut Context<Self>,
    ) {
        match self.team.mark_inbox_kinds_read(&kinds) {
            Ok(n) => self.say(format!("已读 {n} 条")),
            Err(e) => self.say(format!("操作失败：{e}")),
        }
        self.reload();
        cx.notify();
    }

    /// 只把一条收件箱标记已读，不影响其他未读条目。
    pub(crate) fn mark_item_read(&mut self, id: teamai_core::ids::InboxItemId) {
        match self.team.mark_inbox_read(id) {
            Ok(()) => self.reload(),
            Err(e) => self.say(format!("标记已读失败：{e}")),
        }
    }

    /// 清理全部已读通知；未读条目保留。
    pub(crate) fn clear_read_inbox_ui(&mut self, cx: &mut Context<Self>) {
        match self.team.clear_read_inbox() {
            Ok(removed) => {
                self.say(format!("已清理 {removed} 条已读通知"));
                self.reload();
            }
            Err(e) => self.say(format!("清理已读通知失败：{e}")),
        }
        cx.notify();
    }

    /// 订阅/退订当前成员对一条任务的更新通知。
    pub(crate) fn toggle_issue_subscription_ui(
        &mut self,
        id: IssueId,
        cx: &mut Context<Self>,
    ) {
        let result = if self.selected_subscribed {
            self.team.unsubscribe_issue(&self.team.me(), id)
        } else {
            self.team.subscribe_issue(&self.team.me(), id)
        };
        match result {
            Ok(subscribed) => {
                self.say(if subscribed {
                    "已订阅任务更新"
                } else {
                    "已取消订阅"
                });
                self.reload_detail();
            }
            Err(e) => self.say(format!("订阅操作失败：{e}")),
        }
        cx.notify();
    }

    /// 删除当前选中任务的一条评论并刷新详情。
    pub(crate) fn delete_comment(&mut self, comment_id: teamai_core::ids::CommentId) {
        let Some(issue_id) = self.selected else {
            return;
        };
        match self.team.delete_comment(issue_id, comment_id) {
            Ok(()) => {
                self.reload();
                self.say("评论已删除");
            }
            Err(e) => self.say(format!("删除评论失败：{e}")),
        }
    }

    /// 评论删除按钮：第一次只进入确认态，第二次才真正删除。
    pub(crate) fn request_delete_comment(
        &mut self,
        comment_id: teamai_core::ids::CommentId,
        cx: &mut Context<Self>,
    ) {
        if self.confirm_delete_comment != Some(comment_id) {
            self.confirm_delete_comment = Some(comment_id);
            self.say("再点一次「确认删除」才会删除评论");
            cx.notify();
            return;
        }
        self.confirm_delete_comment = None;
        self.delete_comment(comment_id);
        cx.notify();
    }

    // ------------------------------------------------------------ 管理对象

    /// 打开管理模态。`target` 为空表示新建。
    fn open_manage(&mut self, kind: ManageKind, target: Option<String>, cx: &mut Context<Self>) {
        // 编辑已有对象时把当前值带进表单
        let prefill = if kind == ManageKind::View
            && target.is_none()
            && self.view_manage_prefill.is_some()
        {
            self.view_manage_prefill.take().unwrap()
        } else {
            match (&kind, &target) {
            (ManageKind::Issue, Some(id)) => {
                let issue = self.issues.iter().find(|i| i.id.to_string() == *id).cloned();
                match issue {
                    Some(i) => ManagePrefill {
                        name: i.title,
                        text: i.body,
                        extra_a: i.due_at.map(teamai_core::time::format_date).unwrap_or_default(),
                        extra_b: i.estimate.map(|e| e.to_string()).unwrap_or_default(),
                        extra_c: i.stage.map(|stage| stage.to_string()).unwrap_or_default(),
                        ..Default::default()
                    },
                    None => ManagePrefill::default(),
                }
            }
            (ManageKind::Comment, Some(id)) => {
                let comment_id = id.split_once('|').map(|(_, c)| c).unwrap_or(id.as_str());
                match self
                    .comments
                    .iter()
                    .find(|c| c.id.to_string() == comment_id)
                {
                    Some(c) => ManagePrefill {
                        name: c.body.clone(),
                        ..Default::default()
                    },
                    None => ManagePrefill::default(),
                }
            }
            (ManageKind::Agent, Some(id)) => {
                let a = self.agents.iter().find(|a| a.id.to_string() == *id).cloned();
                match a {
                    Some(a) => ManagePrefill {
                        name: a.name,
                        sub: a.provider,
                        text: a.system_prompt,
                        extra_a: a.model.unwrap_or_default(),
                        extra_b: a.max_concurrency.to_string(),
                        extra_c: a.thinking_level.unwrap_or_default(),
                        extra_d: a
                            .mcp_config
                            .as_ref()
                            .map(|v| serde_json::to_string(v).unwrap_or_default())
                            .unwrap_or_default(),
                    },
                    None => ManagePrefill::default(),
                }
            }
            (ManageKind::Member, Some(id)) => {
                let m = self.members.iter().find(|m| m.id.to_string() == *id).cloned();
                match m {
                    Some(m) => ManagePrefill {
                        name: m.name,
                        sub: m.email.unwrap_or_default(),
                        ..Default::default()
                    },
                    None => ManagePrefill::default(),
                }
            }
            (ManageKind::Invite, Some(id)) => {
                let i = self
                    .invitations
                    .iter()
                    .find(|i| i.id.to_string() == *id)
                    .cloned();
                match i {
                    Some(i) => ManagePrefill {
                        name: i.email,
                        ..Default::default()
                    },
                    None => ManagePrefill::default(),
                }
            }
            (ManageKind::Project, Some(id)) => {
                let p = self.projects.iter().find(|p| p.id.to_string() == *id).cloned();
                match p {
                    Some(p) => {
                        let workflow = self
                            .team
                            .project_workflow_info(p.id)
                            .ok()
                            .filter(|workflow| workflow.custom)
                            .map(|workflow| {
                                workflow
                                    .states
                                    .iter()
                                    .map(|state| state.name.clone())
                                    .collect::<Vec<_>>()
                                    .join(",")
                            })
                            .unwrap_or_default();
                        ManagePrefill {
                            name: p.name,
                            sub: p.key,
                            text: p.description,
                            extra_a: p.repo_url.unwrap_or_default(),
                            extra_b: p.default_branch,
                            extra_c: workflow,
                            ..Default::default()
                        }
                    }
                    None => ManagePrefill::default(),
                }
            }
            (ManageKind::Integration, Some(id)) => {
                let i = self
                    .integrations
                    .iter()
                    .find(|i| i.id.to_string() == *id)
                    .cloned();
                match i {
                    Some(i) => ManagePrefill {
                        name: i.name,
                        sub: i.base_url.unwrap_or_default(),
                        text: if i.config.as_object().is_some_and(|o| !o.is_empty()) {
                            serde_json::to_string_pretty(&i.config).unwrap_or_default()
                        } else {
                            String::new()
                        },
                        ..Default::default()
                    },
                    None => ManagePrefill::default(),
                }
            }
            (ManageKind::Channel, Some(id)) => {
                let c = self
                    .channels
                    .iter()
                    .find(|c| c.id.to_string() == *id)
                    .cloned();
                match c {
                    Some(c) => ManagePrefill {
                        name: c.name,
                        sub: c.room.unwrap_or_default(),
                        text: if c.config.as_object().is_some_and(|o| !o.is_empty()) {
                            serde_json::to_string_pretty(&c.config).unwrap_or_default()
                        } else {
                            String::new()
                        },
                        ..Default::default()
                    },
                    None => ManagePrefill::default(),
                }
            }
            (ManageKind::Doc, Some(id)) => {
                let d = self.project_docs.iter().find(|d| d.id.to_string() == *id).cloned();
                match d {
                    Some(d) => {
                        let key = self
                            .projects
                            .iter()
                            .find(|p| p.id == d.project_id)
                            .map(|p| p.key.clone())
                            .unwrap_or_default();
                        ManagePrefill {
                            name: d.title,
                            sub: key,
                            text: d.body,
                            ..Default::default()
                        }
                    }
                    None => ManagePrefill::default(),
                }
            }
            (ManageKind::State, Some(id)) => {
                match self.states.iter().find(|s| s.id.to_string() == *id) {
                    Some(s) => ManagePrefill {
                        name: s.name.clone(),
                        sub: s.color.clone(),
                        ..Default::default()
                    },
                    None => ManagePrefill::default(),
                }
            }
            (ManageKind::Label, Some(id)) => {
                let l = self.labels.iter().find(|l| l.id.to_string() == *id).cloned();
                match l {
                    Some(l) => ManagePrefill {
                        name: l.name,
                        sub: l.color,
                        ..Default::default()
                    },
                    None => ManagePrefill::default(),
                }
            }
            (ManageKind::Property, Some(id)) => {
                match self
                    .properties
                    .iter()
                    .find(|prop| prop.id.to_string() == *id)
                {
                    Some(prop) => ManagePrefill {
                        name: prop.name.clone(),
                        sub: prop.property_type.as_str().to_string(),
                        text: prop.description.clone(),
                        extra_a: format_property_options_input(&prop.config.options),
                        extra_b: prop.icon.clone(),
                        ..Default::default()
                    },
                    None => ManagePrefill::default(),
                }
            }
            (ManageKind::PropertyValue, Some(id)) => {
                let prefill = id.split_once('|').and_then(|(issue_raw, prop_raw)| {
                    let issue_id: IssueId = issue_raw.parse().ok()?;
                    let prop_id: teamai_core::ids::IssuePropertyId = prop_raw.parse().ok()?;
                    let issue = self.issues.iter().find(|i| i.id == issue_id)?;
                    let prop = self.properties.iter().find(|p| p.id == prop_id)?;
                    Some(ManagePrefill {
                        name: issue
                            .properties
                            .get(&prop.id)
                            .map(|value| {
                                property_value_to_input(prop, value, &self.members)
                            })
                            .unwrap_or_default(),
                        sub: prop.name.clone(),
                        ..Default::default()
                    })
                });
                prefill.unwrap_or_default()
            }
            (ManageKind::Skill, Some(id)) => {
                let s = self.skills.iter().find(|s| s.id.to_string() == *id).cloned();
                match s {
                    Some(s) => ManagePrefill {
                        name: s.name,
                        text: s.body,
                        ..Default::default()
                    },
                    None => ManagePrefill::default(),
                }
            }
            (ManageKind::Squad, Some(id)) => {
                let s = self.squads.iter().find(|s| s.id.to_string() == *id).cloned();
                match s {
                    Some(s) => ManagePrefill {
                        name: s.name,
                        sub: s.description,
                        ..Default::default()
                    },
                    None => ManagePrefill::default(),
                }
            }
            (ManageKind::Autopilot, Some(id)) => {
                let a = self.autopilots.iter().find(|a| a.id.to_string() == *id).cloned();
                match a {
                    Some(a) => ManagePrefill {
                        name: a.name,
                        text: a.prompt,
                        extra_a: a.cron_expr.unwrap_or_default(),
                        extra_b: a.webhook_secret.unwrap_or_default(),
                        ..Default::default()
                    },
                    None => ManagePrefill::default(),
                }
            }
            (ManageKind::AgentAccess, Some(id)) => {
                let (mid, aid) = id.split_once('|').unwrap_or((id.as_str(), ""));
                let name = self
                    .members
                    .iter()
                    .find(|m| m.id.to_string() == mid)
                    .map(|m| m.name.clone())
                    .unwrap_or_default();
                let sub = self
                    .agents
                    .iter()
                    .find(|a| a.id.to_string() == aid)
                    .map(|a| a.name.clone())
                    .unwrap_or_default();
                ManagePrefill {
                    name,
                    sub,
                    ..Default::default()
                }
            }
            (ManageKind::ProjectAccess, Some(id)) => {
                let (pid, mid) = id.split_once('|').unwrap_or(("", id.as_str()));
                let project_key = self
                    .projects
                    .iter()
                    .find(|p| p.id.to_string() == pid)
                    .map(|p| p.key.clone())
                    .unwrap_or_default();
                let member_name = self
                    .members
                    .iter()
                    .find(|m| m.id.to_string() == mid)
                    .map(|m| m.name.clone())
                    .unwrap_or_default();
                ManagePrefill {
                    name: member_name,
                    sub: project_key,
                    ..Default::default()
                }
            }
            (ManageKind::Workspace, Some(_)) => {
                let ws = self.team.workspace();
                ManagePrefill {
                    name: ws.name,
                    sub: ws.slug,
                    ..Default::default()
                }
            }
            (ManageKind::View, Some(id)) => {
                match self
                    .saved_views
                    .iter()
                    .find(|view| view.id.to_string() == *id)
                {
                    Some(view) => ManagePrefill {
                        name: view.name.clone(),
                        sub: view.visibility.as_str().to_string(),
                        text: serde_json::to_string_pretty(&view.query).unwrap_or_default(),
                        extra_a: view.scope_type.as_str().to_string(),
                        extra_b: view.scope_id.map(|id| id.to_string()).unwrap_or_default(),
                        extra_c: view
                            .scope_variant
                            .map(|variant| variant.as_str().to_string())
                            .unwrap_or_default(),
                        extra_d: serde_json::to_string_pretty(&view.display)
                            .unwrap_or_default(),
                    },
                    None => default_view_prefill(),
                }
            }
            (ManageKind::View, None) => default_view_prefill(),
            _ => ManagePrefill::default(),
            }
        };
        // 小队额外带出队长与成员
        let mut leader = None;
        let mut members = Vec::new();
        if kind == ManageKind::Squad
            && let Some(id) = &target
            && let Ok(squad_id) = id.parse::<teamai_core::ids::SquadId>()
        {
            if let Ok(squad) = self.team.squad(squad_id) {
                leader = squad.leader_id;
            }
            members = self.team.squad_members(squad_id).unwrap_or_default();
        }
        // Autopilot 额外带出智能体与小队
        let mut agent = None;
        let mut squad = None;
        let mut webhook = false;
        let mut integration_kind = if kind == ManageKind::Integration {
            Some(IntegrationKind::GitHub)
        } else {
            None
        };
        let mut channel_kind = if kind == ManageKind::Channel {
            Some(ChannelKind::Slack)
        } else {
            None
        };
        let mut enabled = true;
        let mut agent_runtime = None;
        if kind == ManageKind::Agent
            && let Some(id) = &target
            && let Some(a) = self.agents.iter().find(|a| a.id.to_string() == *id)
        {
            agent_runtime = a.runtime_id;
        }
        if kind == ManageKind::Integration
            && let Some(id) = &target
            && let Some(i) = self.integrations.iter().find(|i| i.id.to_string() == *id)
        {
            integration_kind = Some(i.kind);
            enabled = i.enabled;
        }
        if kind == ManageKind::Channel
            && let Some(id) = &target
            && let Some(c) = self.channels.iter().find(|c| c.id.to_string() == *id)
        {
            channel_kind = Some(c.kind);
            enabled = c.enabled;
        }
        let mut role = if kind == ManageKind::Member || kind == ManageKind::Invite {
            Some(Role::Member)
        } else {
            None
        };
        if kind == ManageKind::Member
            && let Some(id) = &target
            && let Some(m) = self.members.iter().find(|m| m.id.to_string() == *id)
        {
            role = Some(m.role);
        }
        if kind == ManageKind::Invite
            && let Some(id) = &target
            && let Some(i) = self.invitations.iter().find(|i| i.id.to_string() == *id)
        {
            role = Some(i.role);
        }
        if kind == ManageKind::Autopilot
            && let Some(id) = &target
            && let Ok(auto_id) = id.parse::<teamai_core::ids::AutopilotId>()
            && let Some(a) = self.autopilots.iter().find(|a| a.id == auto_id)
        {
            agent = a.agent_id;
            squad = a.squad_id;
            webhook = a.trigger == TriggerKind::Webhook;
        }
        let mut access_level = if kind == ManageKind::ProjectAccess {
            Some(AccessLevel::Read)
        } else {
            None
        };
        if kind == ManageKind::ProjectAccess
            && let Some(id) = &target
            && let Some((pid, mid)) = id.split_once('|')
            && let Some(p) = self.projects.iter().find(|p| p.id.to_string() == pid)
            && let Some(m) = self.members.iter().find(|m| m.id.to_string() == mid)
            && let Ok(access) = self.team.project_access(p.id)
            && let Some(a) = access.into_iter().find(|a| a.member_id == m.id)
        {
            access_level = Some(a.level);
        }
        let mut priority = None;
        if kind == ManageKind::Issue
            && let Some(id) = &target
            && let Some(i) = self.issues.iter().find(|i| i.id.to_string() == *id)
        {
            priority = Some(i.priority);
        }
        self.doc_edit_base = if kind == ManageKind::Doc {
            target.as_deref().and_then(|id| {
                self.project_docs
                    .iter()
                    .find(|doc| doc.id.to_string() == id)
                    .map(|doc| doc.revision)
            })
        } else {
            None
        };
        self.manage = Some(ManageForm {
            kind,
            target,
            name: None,
            sub: None,
            text: None,
            extra_a: None,
            extra_b: None,
            extra_c: None,
            extra_d: None,
            agent,
            squad,
            webhook,
            role,
            integration_kind,
            channel_kind,
            enabled,
            agent_runtime,
            access_level,
            priority,
            leader,
            members,
            prefill,
            filled: false,
        });
        cx.notify();
    }

    fn close_manage(&mut self, cx: &mut Context<Self>) {
        self.manage = None;
        cx.notify();
    }

    /// 提交管理模态：按类别分别新建或更新。
    fn submit_manage(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.manage.clone() else {
            return;
        };
        let name = Self::read_input(&form.name, cx, |s| s.value().to_string());
        let name = name.trim().to_string();
        let sub = Self::read_input(&form.sub, cx, |s| s.value().to_string());
        let sub = sub.trim().to_string();
        let text = Self::read_input(&form.text, cx, |s| s.value().to_string());
        let text = text.trim().to_string();
        let extra_a = Self::read_input(&form.extra_a, cx, |s| s.value().to_string());
        let extra_a = extra_a.trim().to_string();
        let extra_b = Self::read_input(&form.extra_b, cx, |s| s.value().to_string());
        let extra_b = extra_b.trim().to_string();
        let extra_c = Self::read_input(&form.extra_c, cx, |s| s.value().to_string());
        let extra_c = extra_c.trim().to_string();
        let extra_d = Self::read_input(&form.extra_d, cx, |s| s.value().to_string());
        let extra_d = extra_d.trim().to_string();

        if name.is_empty() && form.kind != ManageKind::BatchIssue {
            self.say(if form.kind == ManageKind::PropertyValue {
                "属性值不能为空（要清空请用属性行的清除按钮）"
            } else {
                "名字不能为空"
            });
            cx.notify();
            return;
        }

        let result: Result<String, String> = match form.kind {
            ManageKind::Issue => {
                self.save_issue(&form, &name, &text, &extra_a, &extra_b, &extra_c)
            }
            ManageKind::Comment => self.save_comment(&form, &name),
            ManageKind::Relation => self.save_relation(&form, &name, &sub),
            ManageKind::Parent => self.save_parent(&form, &name),
            ManageKind::PullRequest => self.save_pull_request(&form, &name, &sub, &text),
            ManageKind::Agent => {
                self.save_agent(
                    &form, &name, &sub, &extra_a, &extra_c, &extra_d, &extra_b, &text,
                )
            }
            ManageKind::Member => self.save_member(&form, &name, &sub),
            ManageKind::Invite => self.save_invite(&form, &name),
            ManageKind::Integration => self.save_integration(&form, &name, &sub, &text),
            ManageKind::Channel => self.save_channel(&form, &name, &sub, &text),
            ManageKind::Project => {
                self.save_project(&form, &name, &sub, &text, &extra_a, &extra_b, &extra_c)
            }
            ManageKind::Doc => self.save_project_doc(&form, &name, &sub, &text),
            ManageKind::State => self.save_state(&form, &name, &sub, &extra_a),
            ManageKind::Label => self.save_label(&form, &name, &sub),
            ManageKind::Property => {
                self.save_property(&form, &name, &sub, &text, &extra_a, &extra_b)
            }
            ManageKind::PropertyValue => self.save_property_value(&form, &name),
            ManageKind::View => {
                self.save_view(&form, &name, &sub, &text, &extra_a, &extra_b, &extra_c, &extra_d)
            }
            ManageKind::BatchIssue => self.save_batch_issue(
                &name, &sub, &text, &extra_a, &extra_b, &extra_c, &extra_d,
            ),
            ManageKind::Skill => self.save_skill(&form, &name, &text),
            ManageKind::Squad => self.save_squad(&form, &name, &sub),
            ManageKind::Autopilot => {
                self.save_autopilot(&form, &name, &text, &extra_a, &extra_b)
            }
            ManageKind::AgentAccess => self.save_agent_access(&form, &name, &sub),
            ManageKind::Token => self.save_member_token(&name, &sub),
            ManageKind::ProjectAccess => self.save_project_access(&form, &name, &sub),
            ManageKind::Workspace => self.save_workspace(&form, &name, &sub),
        };

        match result {
            Ok(msg) => {
                self.manage = None;
                self.say(msg);
            }
            Err(e) => self.say(e),
        }
        self.reload();
        cx.notify();
    }

    fn save_issue(
        &self,
        form: &ManageForm,
        title: &str,
        body: &str,
        due: &str,
        estimate: &str,
        stage: &str,
    ) -> Result<String, String> {
        let id = form
            .target
            .as_ref()
            .ok_or("缺少任务编号")?
            .parse::<teamai_core::ids::IssueId>()
            .map_err(|_| "任务编号无效")?;
        let due_at = if due.is_empty() {
            None
        } else {
            Some(
                teamai_core::time::parse_date_ms(due)
                    .ok_or("截止日期格式应为 YYYY-MM-DD")?,
            )
        };
        let estimate = if estimate.is_empty() {
            None
        } else {
            Some(
                estimate
                    .parse::<i32>()
                    .map_err(|_| "预估点数必须是整数")?,
            )
        };
        let priority = form.priority.unwrap_or(IssuePriority::None);
        let stage = parse_stage_input(stage)?;
        self.team
            .set_title(id, title)
            .map_err(|e| format!("保存失败：{e}"))?;
        self.team
            .set_body(id, body)
            .map_err(|e| format!("保存失败：{e}"))?;
        self.team
            .set_priority(id, priority)
            .map_err(|e| format!("保存失败：{e}"))?;
        self.team
            .set_due(id, due_at)
            .map_err(|e| format!("保存失败：{e}"))?;
        self.team
            .set_estimate(id, estimate)
            .map_err(|e| format!("保存失败：{e}"))?;
        self.team
            .set_stage(id, stage)
            .map_err(|e| format!("保存失败：{e}"))?;
        Ok("任务已更新".into())
    }

    fn save_comment(&self, form: &ManageForm, body: &str) -> Result<String, String> {
        let target = form.target.as_ref().ok_or("缺少评论编号")?;
        let (issue_raw, comment_raw) = target.split_once('|').ok_or("评论目标无效")?;
        let issue_id: teamai_core::ids::IssueId = issue_raw
            .parse()
            .map_err(|_| "任务编号无效".to_string())?;
        let comment_id: teamai_core::ids::CommentId = comment_raw
            .parse()
            .map_err(|_| "评论编号无效".to_string())?;
        self.team
            .update_comment(issue_id, comment_id, body)
            .map_err(|e| format!("保存失败：{e}"))?;
        Ok("评论已更新".into())
    }

    fn save_relation(
        &self,
        form: &ManageForm,
        target_key: &str,
        kind_raw: &str,
    ) -> Result<String, String> {
        let current_id = form
            .target
            .as_deref()
            .ok_or("缺少当前任务")?
            .parse::<IssueId>()
            .map_err(|_| "当前任务编号无效".to_string())?;
        let current = self
            .team
            .issue(current_id)
            .map_err(|e| e.to_string())?;
        let target = self
            .team
            .issue_by_key(target_key.trim())
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("找不到任务：{target_key}"))?;
        let kind = match kind_raw.trim().to_ascii_lowercase().as_str() {
            "" | "relates" | "related" | "相关" => teamai_core::issue::RelationKind::Relates,
            "blocks" | "阻塞" => teamai_core::issue::RelationKind::Blocks,
            "blocked_by" | "blocked-by" | "被阻塞" => {
                teamai_core::issue::RelationKind::BlockedBy
            }
            "duplicates" | "duplicate" | "重复" => {
                teamai_core::issue::RelationKind::Duplicates
            }
            other => {
                return Err(format!(
                    "未知关系类型：{other}（blocks/blocked_by/relates/duplicates）"
                ));
            }
        };
        self.team
            .add_issue_relation(current.id, target.id, kind)
            .map_err(|e| e.to_string())?;
        let key = self.issue_key(&target);
        Ok(format!("已关联 {}（{}）", key, kind.label()))
    }

    fn save_parent(&self, form: &ManageForm, raw: &str) -> Result<String, String> {
        let issue_id = form
            .target
            .as_deref()
            .ok_or("缺少当前任务")?
            .parse::<IssueId>()
            .map_err(|_| "当前任务编号无效".to_string())?;
        let raw = raw.trim();
        let parent = if raw.is_empty() || raw == "none" || raw == "-" || raw == "0" {
            None
        } else {
            let target = self
                .team
                .issue_by_key(raw)
                .map_err(|e| e.to_string())?
                .ok_or_else(|| format!("找不到父任务：{raw}"))?;
            Some(target.id)
        };
        self.team
            .set_parent(issue_id, parent)
            .map_err(|e| e.to_string())?;
        Ok(if parent.is_some() {
            format!("父任务已设为 {raw}")
        } else {
            "已清除父任务".into()
        })
    }

    fn save_pull_request(
        &self,
        form: &ManageForm,
        provider: &str,
        number: &str,
        url: &str,
    ) -> Result<String, String> {
        let issue_id = form
            .target
            .as_deref()
            .ok_or("缺少当前任务")?
            .parse::<IssueId>()
            .map_err(|_| "当前任务编号无效".to_string())?;
        let number: i64 = number
            .trim()
            .parse()
            .map_err(|_| "PR 编号必须是正整数".to_string())?;
        let pr = teamai_core::integration::PullRequest::new(issue_id, provider.trim(), number, url.trim());
        let saved = self
            .team
            .link_pull_request(pr)
            .map_err(|e| e.to_string())?;
        Ok(format!("已关联 {} #{}", saved.provider, saved.number))
    }

    fn save_agent(
        &self,
        form: &ManageForm,
        name: &str,
        provider: &str,
        model: &str,
        thinking_level: &str,
        mcp_config: &str,
        concurrency: &str,
        prompt: &str,
    ) -> Result<String, String> {
        let max_concurrency: u32 = match concurrency.trim() {
            "" => 1,
            v => v.parse().map_err(|_| "并发数要填正整数".to_string())?,
        };
        let provider = if provider.is_empty() {
            "mcode".to_string()
        } else {
            provider.to_string()
        };
        let thinking_level = if thinking_level.is_empty() {
            None
        } else {
            Some(thinking_level.to_string())
        };
        let mcp_config = if mcp_config.is_empty() {
            None
        } else {
            let parsed: serde_json::Value = serde_json::from_str(mcp_config)
                .map_err(|e| format!("MCP 配置不是合法 JSON：{e}"))?;
            if parsed.is_null() {
                None
            } else {
                Some(parsed)
            }
        };
        let agent = match &form.target {
            Some(id) => {
                let id: teamai_core::ids::AgentId = id
                    .parse()
                    .map_err(|_| "智能体 id 无效".to_string())?;
                let mut a = self
                    .team
                    .agents()
                    .map_err(|e| e.to_string())?
                    .into_iter()
                    .find(|a| a.id == id)
                    .ok_or_else(|| "找不到这个智能体".to_string())?;
                a.name = name.to_string();
                a.provider = provider;
                a.model = if model.is_empty() { None } else { Some(model.to_string()) };
                a.thinking_level = thinking_level;
                a.mcp_config = mcp_config;
                a.system_prompt = prompt.to_string();
                a.max_concurrency = max_concurrency;
                a.runtime_id = form.agent_runtime;
                self.team.update_agent(a).map_err(|e| e.to_string())?
            }
            None => {
                // 新建走 create：它会顺带建一个同名成员
                let mut a = Agent::new(self.team.workspace().id, name, provider);
                a.model = if model.is_empty() { None } else { Some(model.to_string()) };
                a.thinking_level = thinking_level;
                a.mcp_config = mcp_config;
                a.system_prompt = prompt.to_string();
                a.max_concurrency = max_concurrency;
                a.runtime_id = form.agent_runtime;
                self.team.create_agent(a).map_err(|e| e.to_string())?
            }
        };
        Ok(format!(
            "{} {} 已保存",
            if form.target.is_none() { "已新建" } else { "已更新" },
            agent.name
        ))
    }

    fn save_member(
        &self,
        form: &ManageForm,
        name: &str,
        email: &str,
    ) -> Result<String, String> {
        let role = form.role.unwrap_or(Role::Member);
        match &form.target {
            Some(id) => {
                let id: teamai_core::ids::MemberId =
                    id.parse().map_err(|_| "成员 id 无效".to_string())?;
                let mut member = self.team.member(id).map_err(|e| e.to_string())?;
                member.name = name.to_string();
                member.email = if email.trim().is_empty() {
                    None
                } else {
                    Some(email.to_string())
                };
                member.role = role;
                let saved = self
                    .team
                    .update_member(member)
                    .map_err(|e| format!("保存失败：{e}"))?;
                Ok(format!("成员 {} 已更新", saved.name))
            }
            None => {
                let email = if email.trim().is_empty() {
                    None
                } else {
                    Some(email.to_string())
                };
                let saved = self
                    .team
                    .create_member(name, email, role)
                    .map_err(|e| format!("保存失败：{e}"))?;
                Ok(format!("成员 {} 已添加", saved.name))
            }
        }
    }

    fn save_integration(
        &self,
        form: &ManageForm,
        name: &str,
        base_url: &str,
        config_text: &str,
    ) -> Result<String, String> {
        let kind = form.integration_kind.unwrap_or(IntegrationKind::GitHub);
        let base_url = if base_url.trim().is_empty() {
            None
        } else {
            Some(base_url.trim().to_string())
        };
        let config: serde_json::Value = if config_text.trim().is_empty() {
            serde_json::json!({})
        } else {
            serde_json::from_str(config_text)
                .map_err(|e| format!("配置 JSON 解析失败：{e}"))?
        };
        if !config.is_object() {
            return Err("集成配置必须是 JSON 对象".into());
        }
        let integration = match &form.target {
            Some(id) => {
                let id: teamai_core::ids::IntegrationId =
                    id.parse().map_err(|_| "集成 id 无效".to_string())?;
                let mut i = self.team.integration(id).map_err(|e| e.to_string())?;
                i.name = name.to_string();
                i.kind = kind;
                i.base_url = base_url;
                i.config = config;
                i.enabled = form.enabled;
                self.team
                    .update_integration(i)
                    .map_err(|e| format!("保存失败：{e}"))?
            }
            None => {
                let mut i = Integration::new(self.team.workspace().id, kind, name);
                i.base_url = base_url;
                i.config = config;
                i.enabled = form.enabled;
                self.team
                    .create_integration(i)
                    .map_err(|e| format!("保存失败：{e}"))?
            }
        };
        Ok(format!(
            "集成 {} 已{}",
            integration.name,
            if form.target.is_none() { "新建" } else { "更新" }
        ))
    }

    fn save_invite(&self, form: &ManageForm, email: &str) -> Result<String, String> {
        if form.target.is_some() {
            return Err("邀请发出后不能修改，只能撤销".into());
        }
        let role = form.role.unwrap_or(Role::Member);
        let invitation = self
            .team
            .invite(email, role)
            .map_err(|e| format!("发邀请失败：{e}"))?;
        Ok(format!(
            "已邀请 {}（{}）",
            invitation.email,
            invitation.role.label()
        ))
    }

    fn save_agent_access(
        &self,
        _form: &ManageForm,
        member_text: &str,
        agent_text: &str,
    ) -> Result<String, String> {
        if agent_text.trim().is_empty() {
            return Err("请填写智能体名字或编号".into());
        }
        let members = self.team.members().map_err(|e| e.to_string())?;
        let member = members
            .into_iter()
            .find(|m| {
                !m.is_agent()
                    && (m.id.to_string() == member_text
                        || m.name == member_text
                        || m.email.as_deref() == Some(member_text))
            })
            .ok_or_else(|| format!("找不到成员 {member_text}"))?;
        let agents = self.team.agents().map_err(|e| e.to_string())?;
        let agent = agents
            .into_iter()
            .find(|a| a.id.to_string() == agent_text || a.name == agent_text)
            .ok_or_else(|| format!("找不到智能体 {agent_text}"))?;
        self.team
            .set_agent_access(member.id, agent.id)
            .map_err(|e| format!("授权失败：{e}"))?;
        Ok(format!("已允许 {} 运行 {}", member.name, agent.name))
    }

    fn save_member_token(&self, member_text: &str, name: &str) -> Result<String, String> {
        let members = self.team.members().map_err(|e| e.to_string())?;
        let member = members
            .into_iter()
            .find(|m| {
                !m.is_agent()
                    && (m.id.to_string() == member_text
                        || m.name == member_text
                        || m.email.as_deref() == Some(member_text))
            })
            .ok_or_else(|| format!("找不到成员 {member_text}"))?;
        let token_name = if name.trim().is_empty() {
            "界面签发"
        } else {
            name.trim()
        };
        let (info, raw) = self
            .team
            .create_member_token(member.id, token_name)
            .map_err(|e| format!("签发失败：{e}"))?;
        Ok(format!(
            "已签发令牌 {}（{}）给 {}，明文：{}（只显示这一次）",
            info.id, info.name, member.name, raw
        ))
    }

    fn save_project_access(
        &self,
        form: &ManageForm,
        member_text: &str,
        project_text: &str,
    ) -> Result<String, String> {
        let members = self.team.members().map_err(|e| e.to_string())?;
        let member = members
            .into_iter()
            .find(|m| {
                !m.is_agent()
                    && (m.id.to_string() == member_text
                        || m.name == member_text
                        || m.email.as_deref() == Some(member_text))
            })
            .ok_or_else(|| format!("找不到成员 {member_text}"))?;
        let projects = self.team.projects().map_err(|e| e.to_string())?;
        let project = projects
            .into_iter()
            .find(|p| {
                p.id.to_string() == project_text
                    || p.key.eq_ignore_ascii_case(project_text)
                    || p.name == project_text
            })
            .ok_or_else(|| format!("找不到项目 {project_text}"))?;
        let level = form.access_level.unwrap_or(AccessLevel::Read);
        self.team
            .set_project_access(project.id, member.id, level)
            .map_err(|e| format!("授权失败：{e}"))?;
        Ok(format!(
            "已设置 {} 对项目 {} 的访问级别：{}",
            member.name,
            project.key,
            level.label()
        ))
    }

    fn save_workspace(&self, form: &ManageForm, name: &str, slug: &str) -> Result<String, String> {
        if slug.trim().is_empty() {
            return Err("短名（slug）不能为空".into());
        }
        if form.target.is_some() {
            let current = self.team.workspace().id.to_string();
            let ws = self
                .team
                .update_workspace(&current, Some(name), Some(slug))
                .map_err(|e| format!("保存失败：{e}"))?;
            Ok(format!("工作区已更新：{}（{}）", ws.name, ws.slug))
        } else {
            let ws = self
                .team
                .create_workspace(name, Some(slug))
                .map_err(|e| format!("保存失败：{e}"))?;
            Ok(format!("工作区已新建：{}（{}），可在下方切换", ws.name, ws.slug))
        }
    }

    /// 接受一条待处理邀请：单令牌本地模式没有受邀人登录，直接用邮箱前缀当成员名；
    /// 后续可以在成员列表里改名。
    fn accept_invite(&mut self, id: teamai_core::ids::InvitationId) {
        let Some(inv) = self.invitations.iter().find(|i| i.id == id).cloned() else {
            self.say("找不到这条邀请");
            return;
        };
        let name = inv
            .email
            .split('@')
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or("新成员")
            .to_string();
        match self.team.accept_invitation(id, name) {
            Ok(m) => self.say(format!("{} 已接受邀请，成为 {}", m.name, m.role.label())),
            Err(e) => self.say(format!("接受邀请失败：{e}")),
        }
        self.reload();
    }

    fn save_channel(
        &self,
        form: &ManageForm,
        name: &str,
        room: &str,
        config_text: &str,
    ) -> Result<String, String> {
        let kind = form.channel_kind.unwrap_or(ChannelKind::Slack);
        let room = if room.trim().is_empty() {
            None
        } else {
            Some(room.trim().to_string())
        };
        let config: serde_json::Value = if config_text.trim().is_empty() {
            serde_json::json!({})
        } else {
            serde_json::from_str(config_text)
                .map_err(|e| format!("配置 JSON 解析失败：{e}"))?
        };
        if !config.is_object() {
            return Err("渠道配置必须是 JSON 对象".into());
        }
        let channel = match &form.target {
            Some(id) => {
                let id: teamai_core::ids::ChannelId =
                    id.parse().map_err(|_| "渠道 id 无效".to_string())?;
                let mut c = self.team.channel(id).map_err(|e| e.to_string())?;
                c.name = name.to_string();
                c.kind = kind;
                c.room = room;
                c.config = config;
                c.enabled = form.enabled;
                self.team
                    .update_channel(c)
                    .map_err(|e| format!("保存失败：{e}"))?
            }
            None => {
                let mut c = Channel::new(self.team.workspace().id, kind, name);
                c.room = room;
                c.config = config;
                c.enabled = form.enabled;
                self.team
                    .create_channel(c)
                    .map_err(|e| format!("保存失败：{e}"))?
            }
        };
        Ok(format!(
            "渠道 {} 已{}",
            channel.name,
            if form.target.is_none() { "新建" } else { "更新" }
        ))
    }

    /// 用已验证保存的渠道配置发一条测试消息。
    fn test_channel(&mut self, id: teamai_core::ids::ChannelId) {
        let team = Arc::clone(&self.team);
        let result = self.rt.block_on(async move {
            team.notify_channel(id, "teamai 渠道测试消息").await
        });
        match result {
            Ok(()) => self.say("测试消息已发送"),
            Err(e) => self.say(format!("发送失败：{e}")),
        }
    }

    fn save_project(
        &self,
        form: &ManageForm,
        name: &str,
        key: &str,
        description: &str,
        repo_url: &str,
        default_branch: &str,
        workflow: &str,
    ) -> Result<String, String> {
        let mut project = match &form.target {
            Some(id) => {
                let id: teamai_core::ids::ProjectId = id
                    .parse()
                    .map_err(|_| "项目 id 无效".to_string())?;
                self.team
                    .project(id)
                    .map_err(|e| e.to_string())?
            }
            None => {
                let key = if key.is_empty() { name } else { key };
                Project::new(self.team.workspace().id, name, key)
            }
        };
        if !key.is_empty() {
            project.key = key.to_string();
        }
        project.name = name.to_string();
        project.description = description.to_string();
        project.repo_url = if repo_url.trim().is_empty() {
            None
        } else {
            Some(repo_url.trim().to_string())
        };
        project.default_branch = if default_branch.trim().is_empty() {
            "main".to_string()
        } else {
            default_branch.trim().to_string()
        };
        let saved = if form.target.is_none() {
            self.team.create_project(project).map_err(|e| e.to_string())
        } else {
            self.team.update_project(project).map_err(|e| e.to_string())
        }?;
        let raw = workflow.trim();
        if raw.is_empty() {
            self.team
                .reset_project_workflow(saved.id)
                .map_err(|e| format!("保存项目工作流失败：{e}"))?;
        } else {
            let states = self.team.states().map_err(|e| e.to_string())?;
            let mut ids = Vec::new();
            for token in raw.split(',').map(str::trim).filter(|t| !t.is_empty()) {
                let resolved = token
                    .parse::<teamai_core::ids::StateId>()
                    .ok()
                    .and_then(|id| states.iter().find(|state| state.id == id))
                    .or_else(|| {
                        teamai_core::workflow::StateCategory::parse(token).and_then(|category| {
                            states.iter().find(|state| state.category == category)
                        })
                    })
                    .or_else(|| {
                        states
                            .iter()
                            .find(|state| state.name.eq_ignore_ascii_case(token))
                    })
                    .map(|state| state.id)
                    .ok_or_else(|| format!("找不到工作流状态：{token}"))?;
                ids.push(resolved);
            }
            self.team
                .set_project_workflow(saved.id, &ids)
                .map_err(|e| format!("保存项目工作流失败：{e}"))?;
        }
        Ok(format!("项目 {} 已保存", saved.key))
    }

    fn save_project_doc(
        &self,
        form: &ManageForm,
        title: &str,
        project_key: &str,
        body: &str,
    ) -> Result<String, String> {
        match &form.target {
            Some(id) => {
                let id: teamai_core::ids::DocId =
                    id.parse().map_err(|_| "文档 id 无效".to_string())?;
                let mut doc = self
                    .team
                    .projects()
                    .map_err(|e| e.to_string())?
                    .into_iter()
                    .filter_map(|p| self.team.project_docs(p.id).ok())
                    .flatten()
                    .find(|d| d.id == id)
                    .ok_or_else(|| "找不到这个文档".to_string())?;
                doc.title = title.to_string();
                doc.body = body.to_string();
                let saved = self
                    .team
                    .update_project_doc_checked(doc, self.doc_edit_base, None)
                    .map_err(|e| format!("保存失败：{e}"))?;
                Ok(format!("文档 {} 已更新", saved.title))
            }
            None => {
                let key = project_key.trim();
                let projects = self.team.projects().map_err(|e| e.to_string())?;
                let project = if key.is_empty() {
                    projects.first().cloned().ok_or("还没有项目，先建一个项目")?
                } else {
                    projects
                        .into_iter()
                        .find(|p| p.key.eq_ignore_ascii_case(key) || p.name == key)
                        .ok_or_else(|| format!("找不到项目「{key}」"))?
                };
                let saved = self
                    .team
                    .create_project_doc(ProjectDoc::new(project.id, title, body))
                    .map_err(|e| format!("保存失败：{e}"))?;
                Ok(format!("文档 {} 已新建", saved.title))
            }
        }
    }

    fn save_state(
        &self,
        form: &ManageForm,
        name: &str,
        color: &str,
        category: &str,
    ) -> Result<String, String> {
        let color = if color.trim().is_empty() {
            None
        } else {
            Some(color.trim())
        };
        if let Some(target) = form.target.as_deref() {
            let id: teamai_core::ids::StateId = target
                .parse()
                .map_err(|_| "状态列编号无效".to_string())?;
            let saved = self
                .team
                .update_workflow_state(id, Some(name), color)
                .map_err(|e| format!("保存失败：{e}"))?;
            Ok(format!("状态列已更新：{}", saved.name))
        } else {
            let category = teamai_core::workflow::StateCategory::parse(category)
                .ok_or("新建状态列必须填写类别：backlog/todo/in_progress/in_review/done/cancelled")?;
            let saved = self
                .team
                .create_workflow_state(name, category, color)
                .map_err(|e| format!("保存失败：{e}"))?;
            Ok(format!("状态列已新建：{}", saved.name))
        }
    }

    /// 删除状态列；仍被任务或项目工作流引用时后端会拒绝并给出原因。
    pub(crate) fn delete_state(&mut self, id: teamai_core::ids::StateId) {
        match self.team.delete_workflow_state(id) {
            Ok(state) => self.say(format!("已删除状态列：{}", state.name)),
            Err(e) => self.say(format!("删除状态列失败：{e}")),
        }
        self.reload();
    }

    pub(crate) fn move_state(&mut self, id: teamai_core::ids::StateId, direction: &str) {
        match self.team.move_workflow_state(id, direction) {
            Ok(states) => self.say(format!(
                "状态列顺序：{}",
                states
                    .iter()
                    .map(|s| s.name.clone())
                    .collect::<Vec<_>>()
                    .join(" · ")
            )),
            Err(e) => self.say(format!("调整状态列失败：{e}")),
        }
        self.reload();
    }

    fn save_label(&self, form: &ManageForm, name: &str, color: &str) -> Result<String, String> {
        let color = if color.is_empty() { "#8b8f96" } else { color };
        match &form.target {
            Some(id) => {
                let id: teamai_core::ids::LabelId =
                    id.parse().map_err(|_| "标签 id 无效".to_string())?;
                let mut label = self
                    .team
                    .labels()
                    .map_err(|e| e.to_string())?
                    .into_iter()
                    .find(|l| l.id == id)
                    .ok_or_else(|| "找不到这个标签".to_string())?;
                label.name = name.to_string();
                label.color = color.to_string();
                self.team
                    .update_label(label)
                    .map(|_| "标签已更新".to_string())
                    .map_err(|e| format!("保存失败：{e}"))
            }
            None => self
                .team
                .create_label(name, color)
                .map(|_| "标签已新建".to_string())
                .map_err(|e| format!("保存失败：{e}")),
        }
    }

    fn save_property(
        &self,
        form: &ManageForm,
        name: &str,
        type_raw: &str,
        description: &str,
        options_raw: &str,
        icon: &str,
    ) -> Result<String, String> {
        let existing = form
            .target
            .as_deref()
            .map(|raw| {
                raw.parse::<teamai_core::ids::IssuePropertyId>()
                    .map_err(|_| "属性编号无效".to_string())
            })
            .transpose()?
            .map(|id| {
                self.properties
                    .iter()
                    .find(|prop| prop.id == id)
                    .cloned()
                    .ok_or_else(|| "找不到这个自定义属性".to_string())
            })
            .transpose()?;
        let ty = if type_raw.trim().is_empty() {
            existing
                .as_ref()
                .map(|prop| prop.property_type)
                .ok_or_else(|| "属性类型不能为空".to_string())?
        } else {
            type_raw.parse::<PropertyType>().map_err(|e| e.to_string())?
        };
        let mut prop = match existing {
            Some(prop) => {
                if prop.property_type != ty {
                    return Err("自定义属性的类型不可修改".to_string());
                }
                prop
            }
            None => IssueProperty::new(self.team.workspace().id, name, ty),
        };
        prop.name = name.to_string();
        prop.description = description.to_string();
        prop.icon = icon.to_string();
        if !options_raw.trim().is_empty() {
            let options = parse_property_options_input(options_raw)?;
            prop.config = PropertyConfig { options };
        } else if form.target.is_none() && !prop.property_type.has_options() {
            prop.config = PropertyConfig::default();
        }
        let saved = if form.target.is_some() {
            self.team.update_property(prop)
        } else {
            self.team.create_property(prop)
        }
        .map_err(|e| format!("保存失败：{e}"))?;
        Ok(format!(
            "自定义属性已保存：{}（{}）",
            saved.name,
            saved.property_type.label()
        ))
    }

    fn save_property_value(
        &self,
        form: &ManageForm,
        value_raw: &str,
    ) -> Result<String, String> {
        let target = form
            .target
            .as_deref()
            .and_then(|raw| raw.split_once('|'))
            .ok_or_else(|| "缺少任务或属性编号".to_string())?;
        let issue_id: IssueId = target
            .0
            .parse()
            .map_err(|_| "任务编号无效".to_string())?;
        let property_id: teamai_core::ids::IssuePropertyId = target
            .1
            .parse()
            .map_err(|_| "属性编号无效".to_string())?;
        let prop = self
            .properties
            .iter()
            .find(|prop| prop.id == property_id)
            .ok_or_else(|| "找不到这个自定义属性".to_string())?;
        let value = parse_property_value_input(prop, value_raw, &self.members)?;
        let issue = self
            .team
            .set_issue_property(issue_id, property_id, value)
            .map_err(|e| format!("保存属性值失败：{e}"))?;
        Ok(format!(
            "{} 已设置属性「{}」",
            self.issue_key(&issue),
            prop.name
        ))
    }

    fn save_view(
        &self,
        form: &ManageForm,
        name: &str,
        visibility_raw: &str,
        query_raw: &str,
        scope_raw: &str,
        project_raw: &str,
        variant_raw: &str,
        display_raw: &str,
    ) -> Result<String, String> {
        let existing = form
            .target
            .as_deref()
            .map(|raw| {
                raw.parse::<teamai_core::ids::IssueViewId>()
                    .map_err(|_| "视图编号无效".to_string())
            })
            .transpose()?
            .map(|id| {
                self.saved_views
                    .iter()
                    .find(|view| view.id == id)
                    .cloned()
                    .ok_or_else(|| "找不到这个保存视图".to_string())
            })
            .transpose()?;
        let scope_type = if scope_raw.trim().is_empty() {
            existing
                .as_ref()
                .map(|view| view.scope_type)
                .unwrap_or(IssueViewScopeType::Workspace)
        } else {
            scope_raw
                .parse::<IssueViewScopeType>()
                .map_err(|e| e)?
        };
        if let Some(view) = &existing
            && view.scope_type != scope_type
        {
            return Err("视图范围（workspace/my/project）不可修改".into());
        }
        let project_id = if scope_type == IssueViewScopeType::Project {
            let candidate = if project_raw.trim().is_empty() {
                None
            } else {
                let projects = self.team.projects().map_err(|e| e.to_string())?;
                Some(
                    projects
                        .into_iter()
                        .find(|p| {
                            p.id.to_string() == project_raw
                                || p.key.eq_ignore_ascii_case(project_raw)
                                || p.name.eq_ignore_ascii_case(project_raw)
                        })
                        .ok_or_else(|| format!("找不到项目：{project_raw}"))?
                        .id,
                )
            };
            Some(match (&existing, candidate) {
                (Some(view), Some(pid)) if view.scope_id != Some(pid) => {
                    return Err("项目视图不能修改所属项目".into());
                }
                (Some(view), _) => view
                    .scope_id
                    .ok_or_else(|| "项目视图缺少所属项目".to_string())?,
                (None, Some(pid)) => pid,
                (None, None) => return Err("项目视图必须指定项目".into()),
            })
        } else {
            None
        };
        let visibility = if visibility_raw.trim().is_empty() {
            IssueViewVisibility::Private
        } else {
            visibility_raw
                .parse::<IssueViewVisibility>()
                .map_err(|e| e)?
        };
        let scope_variant = if variant_raw.trim().is_empty()
            || matches!(variant_raw.trim().to_ascii_lowercase().as_str(), "none" | "null")
        {
            None
        } else {
            Some(
                variant_raw
                    .parse::<IssueViewScopeVariant>()
                    .map_err(|e| e)?,
            )
        };
        let query = if query_raw.trim().is_empty() {
            existing
                .as_ref()
                .map(|view| view.query.clone())
                .unwrap_or_else(|| serde_json::json!({}))
        } else {
            serde_json::from_str::<serde_json::Value>(query_raw)
                .map_err(|e| format!("筛选 query 不是合法 JSON：{e}"))?
        };
        if !query.is_object() {
            return Err("筛选 query 必须是 JSON 对象".into());
        }
        let display = if display_raw.trim().is_empty() {
            existing
                .as_ref()
                .map(|view| view.display.clone())
                .unwrap_or_else(|| serde_json::json!({}))
        } else {
            serde_json::from_str::<serde_json::Value>(display_raw)
                .map_err(|e| format!("展示 display 不是合法 JSON：{e}"))?
        };
        if !display.is_object() {
            return Err("展示 display 必须是 JSON 对象".into());
        }

        if let Some(mut view) = existing {
            view.name = name.to_string();
            view.visibility = visibility;
            view.scope_variant = scope_variant;
            view.query = query;
            view.display = display;
            let updated = self
                .team
                .update_view(
                    &self.team.me(),
                    view.id,
                    teamai_service::ViewPatch {
                        name: Some(view.name.clone()),
                        scope_variant: Some(view.scope_variant),
                        visibility: Some(view.visibility),
                        query: Some(view.query.clone()),
                        display: Some(view.display.clone()),
                        expected_revision: Some(view.revision),
                        ..Default::default()
                    },
                )
                .map_err(|e| format!("保存视图失败：{e}"))?;
            Ok(format!("视图已更新：{}", updated.name))
        } else {
            let mut view = IssueView::new(
                self.team.workspace().id,
                self.team.me().id,
                name,
                scope_type,
                project_id,
            );
            view.visibility = visibility;
            view.scope_variant = scope_variant;
            view.query = query;
            view.display = display;
            let created = self
                .team
                .create_view(&self.team.me(), view)
                .map_err(|e| format!("保存视图失败：{e}"))?;
            Ok(format!("视图已保存：{}", created.name))
        }
    }

    /// 把当前侧栏筛选/搜索/排序/布局收集成保存视图的 query。
    pub(crate) fn current_view_query(&self, cx: &Context<Self>) -> IssueViewQuery {
        // 套用视图后用户只改了搜索/布局时，沿用原视图的 query，避免
        // 桌面筛选表达不了的字段（运行中、日期、复杂属性）被悄悄丢掉。
        let active = self.active_view_id.as_deref().and_then(|id| {
            self.team
                .resolve_view(&self.team.me(), id)
                .ok()
                .and_then(|handle| match handle {
                    teamai_service::ViewHandle::Saved(view) => view.query_struct().ok(),
                    teamai_service::ViewHandle::Builtin(view) => view.query_struct().ok(),
                })
        });
        let mut query = active.unwrap_or_default();
        if self.active_view_id.is_none() {
            for filter in &self.filters {
                if let Some(sid) = filter.strip_prefix("st:") {
                    query.status_filters.push(sid.to_string());
                } else if filter == "mine" {
                    query.assignee_filters.push("me".into());
                } else if let Some(mid) = filter.strip_prefix("as:") {
                    query.assignee_filters.push(mid.to_string());
                } else if let Some(mid) = filter.strip_prefix("cr:") {
                    query.creator_filters.push(mid.to_string());
                } else if let Some(aid) = filter.strip_prefix("ag:") {
                    if let Ok(agent_id) = aid.parse::<teamai_core::ids::AgentId>()
                        && let Some(member) =
                            self.members.iter().find(|m| m.agent_id == Some(agent_id))
                    {
                        query.assignee_filters.push(member.id.to_string());
                    }
                } else if let Some(sid) = filter.strip_prefix("sq:") {
                    query.squad_filters.push(sid.to_string());
                } else if let Some(lid) = filter.strip_prefix("lb:") {
                    query.label_filters.push(lid.to_string());
                } else if let Some(priority) = filter.strip_prefix("pr:") {
                    query.priority_filters.push(priority.to_string());
                } else if let Some(pid) = filter.strip_prefix("pj:") {
                    query.project_filters.push(pid.to_string());
                } else if let Some(rest) = filter.strip_prefix("prop:") {
                    if let Some((pid, token)) = rest.split_once(':') {
                        let values = query
                            .property_filters
                            .entry(pid.to_string())
                            .or_insert_with(|| serde_json::Value::Array(Vec::new()));
                        if let Some(items) = values.as_array_mut() {
                            items.push(serde_json::Value::String(token.to_string()));
                        }
                    }
                } else {
                    match filter.as_str() {
                        "overdue" => query.overdue = true,
                        "blocked" => query.blocked = true,
                        "unassigned" => query.unassigned = true,
                        "unlabeled" => query.unlabeled = true,
                        "unparented" => query.unparented = true,
                        "unsquaded" => query.unsquaded = true,
                        "unprojected" => query.unprojected = true,
                        "no_due" => query.no_due = true,
                        "no_estimate" => query.no_estimate = true,
                        _ => {}
                    }
                }
            }
            for list in [
                &mut query.status_filters,
                &mut query.priority_filters,
                &mut query.assignee_filters,
                &mut query.creator_filters,
                &mut query.project_filters,
                &mut query.label_filters,
                &mut query.squad_filters,
            ] {
                list.sort();
                list.dedup();
            }
        }
        let search = Self::read_input(&self.search_box, cx, |s| s.value().to_string());
        let search = search.trim();
        query.search = (!search.is_empty()).then(|| search.to_string());
        query
    }

    pub(crate) fn current_view_display(&self) -> IssueViewDisplay {
        let direction = if self.issue_sort_desc { "desc" } else { "asc" };
        let (sort_by, sort_direction) = match self.issue_sort {
            teamai_store::IssueSort::Board => ("position".to_string(), direction),
            teamai_store::IssueSort::Priority => ("priority".to_string(), direction),
            teamai_store::IssueSort::Due => ("due_date".to_string(), direction),
            teamai_store::IssueSort::Created => (
                "created_at".to_string(),
                if self.issue_sort_desc { "asc" } else { "desc" },
            ),
            teamai_store::IssueSort::Updated => (
                "updated_at".to_string(),
                if self.issue_sort_desc { "asc" } else { "desc" },
            ),
            teamai_store::IssueSort::Property(id) => {
                (format!("property:{id}"), direction)
            }
        };
        IssueViewDisplay {
            view_mode: Some(self.issue_layout.as_str().to_string()),
            sort_by: Some(sort_by),
            sort_direction: Some(sort_direction.to_string()),
            grouping: self.view_grouping.clone(),
            ..Default::default()
        }
    }

    /// 顶栏「保存视图」：把当前筛选/搜索/排序/布局带进新建视图表单。
    pub(crate) fn open_save_view(&mut self, cx: &mut Context<Self>) {
        let query = self.current_view_query(cx);
        let display = self.current_view_display();
        let query_json = serde_json::to_string_pretty(
            &serde_json::to_value(&query).unwrap_or_default(),
        )
        .unwrap_or_default();
        let display_json = serde_json::to_string_pretty(
            &serde_json::to_value(&display).unwrap_or_default(),
        )
        .unwrap_or_default();
        self.view_manage_prefill = Some(ManagePrefill {
            name: String::new(),
            sub: "private".into(),
            text: query_json,
            extra_a: "workspace".into(),
            extra_b: String::new(),
            extra_c: String::new(),
            extra_d: display_json,
        });
        self.open_manage(ManageKind::View, None, cx);
    }

    /// 套用保存视图或内置视图：同步筛选、搜索、排序、布局，并记录后端
    /// 精确匹配的任务 id，保证桌面筛选表达不了的字段也生效。
    pub(crate) fn apply_view(&mut self, raw: &str, cx: &mut Context<Self>) {
        let me = self.team.me();
        let handle = match self.team.resolve_view(&me, raw) {
            Ok(handle) => handle,
            Err(e) => {
                self.say(format!("应用视图失败：{e}"));
                cx.notify();
                return;
            }
        };
        let id = handle.id();
        let name = handle.name().to_string();
        let display_value = match &handle {
            teamai_service::ViewHandle::Saved(view) => view.display.clone(),
            teamai_service::ViewHandle::Builtin(view) => view.display.clone(),
        };
        let filter = match self.team.view_filter(&me, &id) {
            Ok(filter) => filter,
            Err(e) => {
                self.say(format!("应用视图失败：{e}"));
                cx.notify();
                return;
            }
        };
        let ids = self
            .team
            .issues(&filter)
            .ok()
            .map(|issues| issues.into_iter().map(|issue| issue.id).collect());
        self.filters = self.desktop_filters_from_filter(&filter);
        self.batch_selected.clear();
        self.view_issue_ids = ids;
        self.active_view_id = Some(id);
        self.issue_sort = filter.sort;
        self.issue_sort_desc = filter.sort_desc;
        self.pending_search = Some(filter.search.clone().unwrap_or_default());
        let display: IssueViewDisplay =
            serde_json::from_value(display_value).unwrap_or_default();
        self.issue_layout =
            IssueLayout::parse(display.mode_or_default()).unwrap_or(IssueLayout::Board);
        self.view_grouping = display
            .grouping
            .clone()
            .or_else(|| display.swimlane_grouping.clone());
        self.say(format!("已应用视图：{name}"));
        cx.notify();
    }

    pub(crate) fn toggle_batch_select(&mut self, id: IssueId) {
        if !self.batch_selected.insert(id) {
            self.batch_selected.remove(&id);
        }
    }

    pub(crate) fn open_batch_edit(&mut self, cx: &mut Context<Self>) {
        if self.batch_selected.is_empty() {
            self.say("先勾选要批量编辑的任务");
            cx.notify();
            return;
        }
        self.open_manage(ManageKind::BatchIssue, None, cx);
    }

    pub(crate) fn undo_last_batch(&mut self) {
        let Some(batch) = self.last_batch.clone() else {
            self.say("没有可撤销的批量编辑");
            return;
        };
        match self.team.undo_issue_batch(&self.team.me(), batch.id) {
            Ok(batch) => self.say(format!(
                "已撤销批量编辑（{} 个任务）",
                batch.issue_count
            )),
            Err(e) => self.say(format!("撤销失败：{e}")),
        }
        self.reload();
    }

    fn save_batch_issue(
        &mut self,
        state_raw: &str,
        assignee_raw: &str,
        priority_raw: &str,
        project_raw: &str,
        squad_raw: &str,
        stage_raw: &str,
        labels_raw: &str,
    ) -> Result<String, String> {
        if self.batch_selected.is_empty() {
            return Err("先勾选要批量编辑的任务".into());
        }
        let ids: Vec<IssueId> = self.batch_selected.iter().copied().collect();
        let mut patch = teamai_service::BatchIssuePatch::default();

        let state_raw = state_raw.trim();
        if !state_raw.is_empty() {
            let category = match state_raw.to_ascii_lowercase().as_str() {
                "backlog" | "待办" => Some(StateCategory::Backlog),
                "todo" | "排队" => Some(StateCategory::Todo),
                "inprogress" | "in_progress" | "执行中" | "doing" => {
                    Some(StateCategory::InProgress)
                }
                "inreview" | "in_review" | "待评审" | "review" => {
                    Some(StateCategory::InReview)
                }
                "done" | "已完成" => Some(StateCategory::Done),
                "cancelled" | "canceled" | "已取消" => Some(StateCategory::Cancelled),
                _ => None,
            };
            let state = self
                .states
                .iter()
                .find(|state| {
                    state.id.to_string() == state_raw
                        || state.name.eq_ignore_ascii_case(state_raw)
                        || category == Some(state.category)
                })
                .ok_or_else(|| format!("找不到状态列：{state_raw}"))?;
            patch.state_id = Some(state.id);
        }

        let assignee_raw = assignee_raw.trim();
        if !assignee_raw.is_empty() {
            let lower = assignee_raw.to_ascii_lowercase();
            if matches!(lower.as_str(), "none" | "-" | "unassigned") {
                patch.assignee = Some(None);
            } else if assignee_raw == "我" || lower == "me" {
                patch.assignee = Some(Some(self.team.me().id));
            } else {
                let members = self.team.members().map_err(|e| e.to_string())?;
                let member = members
                    .into_iter()
                    .find(|member| {
                        member.id.to_string() == assignee_raw
                            || member.name.eq_ignore_ascii_case(assignee_raw)
                    })
                    .ok_or_else(|| format!("找不到成员：{assignee_raw}"))?;
                patch.assignee = Some(Some(member.id));
            }
        }

        let priority_raw = priority_raw.trim();
        if !priority_raw.is_empty() {
            patch.priority = Some(
                priority_raw
                    .parse::<IssuePriority>()
                    .map_err(|e: String| e)?,
            );
        }

        let project_raw = project_raw.trim();
        if !project_raw.is_empty() {
            let lower = project_raw.to_ascii_lowercase();
            patch.project_id = Some(
                if matches!(lower.as_str(), "none" | "-" | "0" | "null") {
                    None
                } else {
                    let projects = self.team.projects().map_err(|e| e.to_string())?;
                    Some(
                        projects
                            .into_iter()
                            .find(|project| {
                                project.id.to_string() == project_raw
                                    || project.key.eq_ignore_ascii_case(project_raw)
                                    || project.name.eq_ignore_ascii_case(project_raw)
                            })
                            .ok_or_else(|| format!("找不到项目：{project_raw}"))?
                            .id,
                    )
                },
            );
        }

        let squad_raw = squad_raw.trim();
        if !squad_raw.is_empty() {
            let lower = squad_raw.to_ascii_lowercase();
            patch.squad_id = Some(
                if matches!(lower.as_str(), "none" | "-" | "0" | "null") {
                    None
                } else {
                    let squads = self.team.squads().map_err(|e| e.to_string())?;
                    Some(
                        squads
                            .into_iter()
                            .find(|squad| {
                                squad.id.to_string() == squad_raw
                                    || squad.name.eq_ignore_ascii_case(squad_raw)
                            })
                            .ok_or_else(|| format!("找不到小队：{squad_raw}"))?
                            .id,
                    )
                },
            );
        }

        let stage_raw = stage_raw.trim();
        if !stage_raw.is_empty() {
            patch.stage = Some(parse_stage_input(stage_raw)?);
        }

        let labels_raw = labels_raw.trim();
        if !labels_raw.is_empty() {
            let labels = self.team.labels().map_err(|e| e.to_string())?;
            for part in labels_raw
                .split(',')
                .map(str::trim)
                .filter(|part| !part.is_empty())
            {
                let (remove, name) = if let Some(rest) = part.strip_prefix('+') {
                    (false, rest.trim())
                } else if let Some(rest) = part.strip_prefix('-') {
                    (true, rest.trim())
                } else {
                    (false, part)
                };
                let label = labels
                    .iter()
                    .find(|label| {
                        label.id.to_string() == name || label.name.eq_ignore_ascii_case(name)
                    })
                    .ok_or_else(|| format!("找不到标签：{name}"))?;
                if remove {
                    patch.remove_labels.push(label.id);
                } else {
                    patch.add_labels.push(label.id);
                }
            }
        }

        if patch.is_empty() {
            return Err("至少填写一项要批量修改的字段".into());
        }
        let batch = self
            .team
            .batch_update_issues(&self.team.me(), &ids, &patch)
            .map_err(|e| format!("批量编辑失败：{e}"))?;
        self.batch_selected.clear();
        self.last_batch = Some(batch.clone());
        Ok(format!(
            "已批量更新 {} 个任务（可撤销）",
            batch.issue_count
        ))
    }

    fn desktop_filters_from_filter(
        &self,
        filter: &teamai_store::IssueFilter,
    ) -> std::collections::HashSet<String> {
        let mut out = std::collections::HashSet::new();
        for state in &filter.state_ids {
            out.insert(format!("st:{state}"));
        }
        if let Some(priority) = filter.priority {
            out.insert(format!("pr:{}", priority.as_str()));
        }
        for priority in &filter.priorities {
            out.insert(format!("pr:{}", priority.as_str()));
        }
        if filter.unassigned {
            out.insert("unassigned".into());
        }
        if let Some(assignee) = filter.assignee {
            out.insert(format!("as:{assignee}"));
        }
        for assignee in &filter.assignees {
            out.insert(format!("as:{assignee}"));
        }
        if let Some(creator) = filter.creator {
            out.insert(format!("cr:{creator}"));
        }
        for creator in &filter.creators {
            out.insert(format!("cr:{creator}"));
        }
        if let Some(parent) = filter.parent {
            out.insert(format!("parent:{parent}"));
        }
        if filter.unparented {
            out.insert("unparented".into());
        }
        if let Some(project) = filter.project_id {
            out.insert(format!("pj:{project}"));
        }
        for project in &filter.projects {
            out.insert(format!("pj:{project}"));
        }
        if filter.unprojected {
            out.insert("unprojected".into());
        }
        if let Some(squad) = filter.squad_id {
            out.insert(format!("sq:{squad}"));
        }
        for squad in &filter.squads {
            out.insert(format!("sq:{squad}"));
        }
        if filter.unsquaded {
            out.insert("unsquaded".into());
        }
        for label in &filter.label_ids {
            out.insert(format!("lb:{label}"));
        }
        if filter.unlabeled {
            out.insert("unlabeled".into());
        }
        if filter.overdue {
            out.insert("overdue".into());
        }
        if filter.blocked {
            out.insert("blocked".into());
        }
        if filter.no_due {
            out.insert("no_due".into());
        }
        if filter.no_estimate {
            out.insert("no_estimate".into());
        }
        for prop_filter in &filter.property_filters {
            let Some(prop) = self
                .properties
                .iter()
                .find(|prop| prop.id == prop_filter.property_id)
            else {
                continue;
            };
            if !matches!(
                prop.property_type,
                PropertyType::Select | PropertyType::MultiSelect | PropertyType::Checkbox
            ) {
                continue;
            }
            for alt in &prop_filter.alternatives {
                if let teamai_core::property::PropertyFilterValue::Equals(value) = alt {
                    out.insert(format!("prop:{}:{}", prop.id, value));
                }
            }
        }
        out
    }

    fn save_skill(&self, form: &ManageForm, name: &str, body: &str) -> Result<String, String> {
        match &form.target {
            Some(id) => {
                let id: teamai_core::ids::SkillId =
                    id.parse().map_err(|_| "技能 id 无效".to_string())?;
                let mut skill = self
                    .team
                    .skills()
                    .map_err(|e| e.to_string())?
                    .into_iter()
                    .find(|s| s.id == id)
                    .ok_or_else(|| "找不到这个技能".to_string())?;
                skill.name = name.to_string();
                skill.body = body.to_string();
                self.team
                    .update_skill(skill)
                    .map(|_| "技能已更新".to_string())
                    .map_err(|e| format!("保存失败：{e}"))
            }
            None => self
                .team
                .create_skill(Skill::new(self.team.workspace().id, name, body))
                .map(|_| "技能已新建".to_string())
                .map_err(|e| format!("保存失败：{e}")),
        }
    }

    fn save_squad(&self, form: &ManageForm, name: &str, desc: &str) -> Result<String, String> {
        let is_new = form.target.is_none();
        let mut squad = match &form.target {
            Some(id) => {
                let id: teamai_core::ids::SquadId =
                    id.parse().map_err(|_| "小队 id 无效".to_string())?;
                self.team.squad(id).map_err(|e| e.to_string())?
            }
            None => Squad::new(self.team.workspace().id, name),
        };
        squad.name = name.to_string();
        squad.description = desc.to_string();
        squad.leader_id = form.leader;
        let saved = if is_new {
            self.team.create_squad(squad)
        } else {
            self.team.update_squad(squad)
        }
        .map_err(|e| format!("保存失败：{e}"))?;

        // 成员按表单勾选做增删；队长自动算成员
        let mut wanted = form.members.clone();
        if let Some(leader) = form.leader
            && !wanted.contains(&leader)
        {
            wanted.push(leader);
        }
        let current = self
            .team
            .squad_members(saved.id)
            .map_err(|e| format!("读取小队成员失败：{e}"))?;
        for member in wanted.iter().filter(|m| !current.contains(m)) {
            self.team
                .add_squad_member(saved.id, *member)
                .map_err(|e| format!("加成员失败：{e}"))?;
        }
        for member in current.iter().filter(|m| !wanted.contains(m)) {
            self.team
                .remove_squad_member(saved.id, *member)
                .map_err(|e| format!("移出成员失败：{e}"))?;
        }
        Ok(if is_new { "小队已新建" } else { "小队已更新" }.to_string())
    }

    fn save_autopilot(
        &self,
        form: &ManageForm,
        name: &str,
        prompt: &str,
        cron: &str,
        webhook_secret: &str,
    ) -> Result<String, String> {
        let mut auto = match &form.target {
            Some(id) => {
                let id: teamai_core::ids::AutopilotId =
                    id.parse().map_err(|_| "Autopilot id 无效".to_string())?;
                self.team
                    .autopilots()
                    .map_err(|e| e.to_string())?
                    .into_iter()
                    .find(|a| a.id == id)
                    .ok_or_else(|| "找不到这个 Autopilot".to_string())?
            }
            None => Autopilot::new(self.team.workspace().id, name, prompt),
        };
        auto.name = name.to_string();
        auto.prompt = prompt.to_string();
        if !cron.trim().is_empty() {
            auto.trigger = TriggerKind::Cron;
            auto.cron_expr = Some(cron.trim().to_string());
        } else if form.webhook {
            auto.trigger = TriggerKind::Webhook;
            auto.cron_expr = None;
        } else {
            auto.trigger = TriggerKind::Manual;
            auto.cron_expr = None;
        }
        auto.webhook_secret = match webhook_secret.trim() {
            "" => None,
            s => Some(s.to_string()),
        };
        auto.agent_id = form.agent;
        auto.squad_id = form.squad;
        let saved = if form.target.is_none() {
            self.team.create_autopilot(auto).map_err(|e| e.to_string())
        } else {
            self.team.update_autopilot(auto).map_err(|e| e.to_string())
        };
        saved.map(|a| {
            if a.trigger == TriggerKind::Webhook {
                format!(
                    "Autopilot {} 已保存 · webhook 密钥 {}",
                    a.name,
                    a.webhook_secret.as_deref().unwrap_or("")
                )
            } else {
                format!("Autopilot {} 已保存", a.name)
            }
        })
    }

    /// 启停智能体。
    fn toggle_agent(&mut self, id: AgentId) {
        let Some(agent) = self.agents.iter().find(|a| a.id == id).cloned() else {
            return;
        };
        let next = if agent.status == AgentStatus::Disabled {
            AgentStatus::Idle
        } else {
            AgentStatus::Disabled
        };
        match self.team.set_agent_status(id, next) {
            Ok(_) => self.say(format!("{} 已{}", agent.name, next.label())),
            Err(e) => self.say(format!("操作失败：{e}")),
        }
        self.reload();
    }

    /// 启停技能。
    fn toggle_skill(&mut self, id: teamai_core::ids::SkillId) {
        let Some(skill) = self.skills.iter().find(|s| s.id == id).cloned() else {
            return;
        };
        match self.team.set_skill_enabled(id, !skill.enabled) {
            Ok(s) => self.say(format!("{} 已{}", s.name, if s.enabled { "启用" } else { "停用" })),
            Err(e) => self.say(format!("操作失败：{e}")),
        }
        self.reload();
    }

    /// 启停 Autopilot。
    fn toggle_autopilot(&mut self, id: teamai_core::ids::AutopilotId) {
        let Some(auto) = self.autopilots.iter().find(|a| a.id == id).cloned() else {
            return;
        };
        match self.team.set_autopilot_enabled(id, !auto.enabled) {
            Ok(a) => self.say(format!(
                "{} 已{}",
                a.name,
                if a.enabled { "启用" } else { "停用" }
            )),
            Err(e) => self.say(format!("操作失败：{e}")),
        }
        self.reload();
    }

    /// 立刻触发一次 Autopilot。
    fn fire_autopilot(&mut self, id: teamai_core::ids::AutopilotId) {
        let team = Arc::clone(&self.team);
        let result = self
            .rt
            .block_on(async move { team.fire_autopilot(id) });
        match result {
            Ok(Some(issue)) => {
                self.reset_detail_drafts();
                self.selected = Some(issue);
                self.say("已触发，任务已建");
            }
            Ok(None) => self.say("已触发"),
            Err(e) => self.say(format!("触发失败：{e}")),
        }
        self.reload();
    }

    /// 轮换 webhook 触发的 Autopilot 密钥。
    pub(crate) fn rotate_autopilot_secret(&mut self, id: teamai_core::ids::AutopilotId) {
        match self.team.rotate_autopilot_secret(id) {
            Ok(auto) => self.say(format!(
                "{} 的 webhook 密钥已轮换：{}",
                auto.name,
                auto.webhook_secret.unwrap_or_default()
            )),
            Err(e) => self.say(format!("轮换密钥失败：{e}")),
        }
        self.reload();
    }

    /// 删掉一个配置对象。
    fn delete_manage(&mut self, kind: ManageKind, id: &str) {
        let result: Result<(), String> = match kind {
            ManageKind::Issue => Err("任务不能在这里删除".into()),
            ManageKind::Comment => Err("评论请在评论页删除".into()),
            ManageKind::Relation => Err("任务关联请在详情页解除".into()),
            ManageKind::Parent => Err("父任务请在详情页设置".into()),
            ManageKind::PullRequest => Err("PR 关联请在详情页解除".into()),
            ManageKind::Agent => match id.parse::<teamai_core::ids::AgentId>() {
                Ok(id) => self.team.delete_agent(id).map_err(|e| e.to_string()),
                Err(_) => Err("id 无效".into()),
            },
            ManageKind::Member => match id.parse::<teamai_core::ids::MemberId>() {
                Ok(id) => self.team.delete_member(id).map_err(|e| e.to_string()),
                Err(_) => Err("id 无效".into()),
            },
            ManageKind::Invite => match id.parse::<teamai_core::ids::InvitationId>() {
                Ok(id) => self
                    .team
                    .revoke_invitation(id)
                    .map(|_| ())
                    .map_err(|e| e.to_string()),
                Err(_) => Err("id 无效".into()),
            },
            ManageKind::Integration => match id.parse::<teamai_core::ids::IntegrationId>() {
                Ok(id) => self.team.delete_integration(id).map_err(|e| e.to_string()),
                Err(_) => Err("id 无效".into()),
            },
            ManageKind::Channel => match id.parse::<teamai_core::ids::ChannelId>() {
                Ok(id) => self.team.delete_channel(id).map_err(|e| e.to_string()),
                Err(_) => Err("id 无效".into()),
            },
            ManageKind::Project => match id.parse::<teamai_core::ids::ProjectId>() {
                Ok(id) => self.team.delete_project(id).map_err(|e| e.to_string()),
                Err(_) => Err("id 无效".into()),
            },
            ManageKind::Doc => match id.parse::<teamai_core::ids::DocId>() {
                Ok(id) => match self.project_docs.iter().find(|d| d.id == id) {
                    Some(d) => self
                        .team
                        .delete_project_doc(d.project_id, d.id)
                        .map_err(|e| e.to_string()),
                    None => Err("找不到这个文档".into()),
                },
                Err(_) => Err("id 无效".into()),
            },
            ManageKind::State => match id.parse::<teamai_core::ids::StateId>() {
                Ok(id) => self
                    .team
                    .delete_workflow_state(id)
                    .map(|_| ())
                    .map_err(|e| e.to_string()),
                Err(_) => Err("id 无效".into()),
            },
            ManageKind::Label => match id.parse::<teamai_core::ids::LabelId>() {
                Ok(id) => self.team.delete_label(id).map_err(|e| e.to_string()),
                Err(_) => Err("id 无效".into()),
            },
            ManageKind::Property => Err("自定义属性只能在设置页归档或取消归档".into()),
            ManageKind::PropertyValue => Err("属性值请在任务详情中清除".into()),
            ManageKind::View => match id.parse::<teamai_core::ids::IssueViewId>() {
                Ok(id) => self
                    .team
                    .delete_view(&self.team.me(), id)
                    .map_err(|e| e.to_string()),
                Err(_) => Err("id 无效".into()),
            },
            ManageKind::Skill => match id.parse::<teamai_core::ids::SkillId>() {
                Ok(id) => self.team.delete_skill(id).map_err(|e| e.to_string()),
                Err(_) => Err("id 无效".into()),
            },
            ManageKind::Squad => match id.parse::<teamai_core::ids::SquadId>() {
                Ok(id) => self.team.delete_squad(id).map_err(|e| e.to_string()),
                Err(_) => Err("id 无效".into()),
            },
            ManageKind::Autopilot => match id.parse::<teamai_core::ids::AutopilotId>() {
                Ok(id) => self.team.delete_autopilot(id).map_err(|e| e.to_string()),
                Err(_) => Err("id 无效".into()),
            },
            ManageKind::AgentAccess => match id.split_once('|') {
                Some((m, a)) => match (
                    m.parse::<teamai_core::ids::MemberId>(),
                    a.parse::<teamai_core::ids::AgentId>(),
                ) {
                    (Ok(member_id), Ok(agent_id)) => self
                        .team
                        .remove_agent_access(member_id, agent_id)
                        .map_err(|e| e.to_string()),
                    _ => Err("id 无效".into()),
                },
                None => Err("id 无效".into()),
            },
            ManageKind::Token => match id.parse::<teamai_core::ids::TokenId>() {
                Ok(id) => self
                    .team
                    .revoke_member_token(id)
                    .map_err(|e| e.to_string()),
                Err(_) => Err("id 无效".into()),
            },
            ManageKind::ProjectAccess => match id.split_once('|') {
                Some((p, m)) => match (
                    p.parse::<teamai_core::ids::ProjectId>(),
                    m.parse::<teamai_core::ids::MemberId>(),
                ) {
                    (Ok(project_id), Ok(member_id)) => self
                        .team
                        .remove_project_access(project_id, member_id)
                        .map_err(|e| e.to_string()),
                    _ => Err("id 无效".into()),
                },
                None => Err("id 无效".into()),
            },
            ManageKind::Workspace => Err("工作区不能在这里删除".into()),
            ManageKind::BatchIssue => Err("批量编辑请在任务页撤销".into()),
        };
        match result {
            Ok(()) => self.say(format!("{} 已删除", kind.label())),
            Err(e) => self.say(format!("删除失败：{e}")),
        }
        self.reload();
    }
}

impl Render for Workbench {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_inputs(window, cx);
        self.ensure_compose_property_inputs(window, cx);
        self.ensure_manage_inputs(window, cx);
        if window.focused(cx).is_none() {
            window.focus(&self.root_focus, cx);
        }
        if let Some(text) = self.pending_search.take()
            && let Some(input) = self.search_box.clone()
        {
            input.update(cx, |state, cx| {
                state.set_value(&text, &mut *window, cx);
            });
        }
        if let Some(key) = self.pending_parent_key.take()
            && let Some(input) = self.new_parent.clone()
        {
            input.update(cx, |state, cx| {
                state.set_value(&key, &mut *window, cx);
            });
        }
        self.render_shell(cx)
    }
}

impl Workbench {
    // ------------------------------------------------------------ 视图层要用的小工具

    /// 成员显示名。
    pub(crate) fn member_name(&self, id: teamai_core::ids::MemberId) -> Option<String> {
        self.team
            .members()
            .ok()?
            .into_iter()
            .find(|m| m.id == id)
            .map(|m| m.name)
    }

    /// 自定义属性值的可读展示。
    pub(crate) fn property_value_label(
        &self,
        prop: &IssueProperty,
        value: &serde_json::Value,
    ) -> String {
        property_value_label(prop, value, &self.members)
    }

    /// 智能体显示名。
    pub(crate) fn agent_name(&self, id: teamai_core::ids::AgentId) -> Option<String> {
        self.agents
            .iter()
            .find(|a| a.id == id)
            .map(|a| a.name.clone())
    }

    /// 成员对应的智能体。人没有智能体，返回 `None`。
    pub(crate) fn agent_of_member(&self, id: teamai_core::ids::MemberId) -> Option<teamai_core::ids::AgentId> {
        self.team
            .members()
            .ok()?
            .into_iter()
            .find(|m| m.id == id)
            .and_then(|m| m.agent_id)
    }

    /// 任务的负责人显示名。是智能体就返回智能体名，否则返回成员名。
    pub(crate) fn assignee_name(&self, issue: &Issue) -> Option<String> {
        let mid = issue.assignee?;
        match self.agent_of_member(mid) {
            Some(aid) => self.agent_name(aid),
            None => self.member_name(mid),
        }
    }

    /// 任务负责人是不是智能体。
    pub(crate) fn assignee_is_agent(&self, issue: &Issue) -> bool {
        issue
            .assignee
            .and_then(|m| self.agent_of_member(m))
            .is_some()
    }

    /// 某个智能体当前在跑几个任务。
    pub(crate) fn agent_active(&self, id: teamai_core::ids::AgentId) -> i64 {
        self.team.store().active_run_count(id).unwrap_or(0)
    }

    /// 会话里的消息条数。
    pub(crate) fn thread_count(&self, id: ChatThreadId) -> usize {
        self.thread_counts.get(&id).copied().unwrap_or(0)
    }

    /// 指派给我的任务数。
    pub(crate) fn mine_count(&self) -> i64 {
        let me = self.team.me().id;
        self.issues
            .iter()
            .filter(|i| i.assignee == Some(me))
            .count() as i64
    }

    /// 卡片是否在当前筛选条件下可见。
    pub(crate) fn is_visible(&self, issue: &Issue, cx: &Context<Self>) -> bool {
        if let Some(ids) = &self.view_issue_ids
            && !ids.contains(&issue.id)
        {
            return false;
        }
        if let Some(box_) = &self.search_box {
            let q = box_.read(cx).value().trim().to_lowercase();
            if !q.is_empty() {
                let label_names: String = issue
                    .labels
                    .iter()
                    .filter_map(|id| self.labels.iter().find(|l| l.id == *id))
                    .map(|l| l.name.as_str())
                    .collect::<Vec<_>>()
                    .join(" ");
                let project_name = issue
                    .project_id
                    .and_then(|pid| self.projects.iter().find(|p| p.id == pid))
                    .map(|p| p.name.clone())
                    .unwrap_or_default();
                let assignee_name = issue
                    .assignee
                    .and_then(|mid| self.members.iter().find(|m| m.id == mid))
                    .map(|m| m.name.clone())
                    .unwrap_or_default();
                let squad_name = issue
                    .squad_id
                    .and_then(|sid| self.squads.iter().find(|s| s.id == sid))
                    .map(|s| s.name.clone())
                    .unwrap_or_default();
                let hay = format!(
                    "{} {} {} {} {} {} {}",
                    issue.title,
                    self.issue_key(issue),
                    issue.body,
                    label_names,
                    project_name,
                    assignee_name,
                    squad_name
                )
                .to_lowercase();
                if !hay.contains(&q) {
                    return false;
                }
            }
        }
        let want_states: Vec<&str> = self
            .filters
            .iter()
            .filter_map(|f| f.strip_prefix("st:"))
            .collect();
        if !want_states.is_empty()
            && !want_states
                .iter()
                .any(|sid| issue.state_id.to_string() == *sid)
        {
            return false;
        }
        let assignee = issue.assignee.map(|id| id.to_string());
        let want_assignees: Vec<&str> = self
            .filters
            .iter()
            .filter_map(|f| f.strip_prefix("as:"))
            .collect();
        if !want_assignees.is_empty()
            && !want_assignees
                .iter()
                .any(|want| assignee.as_deref() == Some(*want))
        {
            return false;
        }
        let creator = issue.creator.map(|id| id.to_string());
        let want_creators: Vec<&str> = self
            .filters
            .iter()
            .filter_map(|f| f.strip_prefix("cr:"))
            .collect();
        if !want_creators.is_empty()
            && !want_creators
                .iter()
                .any(|want| creator.as_deref() == Some(*want))
        {
            return false;
        }
        let agent = issue
            .assignee
            .and_then(|member| self.agent_of_member(member))
            .map(|agent| agent.to_string());
        let want_agents: Vec<&str> = self
            .filters
            .iter()
            .filter_map(|f| f.strip_prefix("ag:"))
            .collect();
        if !want_agents.is_empty()
            && !want_agents
                .iter()
                .any(|want| agent.as_deref() == Some(*want))
        {
            return false;
        }
        let squad = issue.squad_id.map(|id| id.to_string());
        let want_squads: Vec<&str> = self
            .filters
            .iter()
            .filter_map(|f| f.strip_prefix("sq:"))
            .collect();
        if !want_squads.is_empty()
            && !want_squads
                .iter()
                .any(|want| squad.as_deref() == Some(*want))
        {
            return false;
        }
        let want_priorities: Vec<&str> = self
            .filters
            .iter()
            .filter_map(|f| f.strip_prefix("pr:"))
            .collect();
        if !want_priorities.is_empty()
            && !want_priorities
                .iter()
                .any(|want| issue.priority.as_str() == *want)
        {
            return false;
        }
        let project = issue.project_id.map(|id| id.to_string());
        let want_projects: Vec<&str> = self
            .filters
            .iter()
            .filter_map(|f| f.strip_prefix("pj:"))
            .collect();
        if !want_projects.is_empty()
            && !want_projects
                .iter()
                .any(|want| project.as_deref() == Some(*want))
        {
            return false;
        }
        for f in &self.filters {
            if f == "mine" {
                if issue.assignee != Some(self.team.me().id) {
                    return false;
                }
            } else if f == "pending" {
                if !self.pending.iter().any(|p| p.issue_id == issue.id) {
                    return false;
                }
            } else if f.starts_with("as:")
                || f.starts_with("cr:")
                || f.starts_with("ag:")
                || f.starts_with("sq:")
                || f.starts_with("pr:")
                || f.starts_with("pj:")
            {
                // 这些维度按同维度 OR 处理，已在上面统一检查。
            } else if let Some(lid) = f.strip_prefix("lb:") {
                if !issue.labels.iter().any(|l| l.to_string() == lid) {
                    return false;
                }
            } else if f == "overdue" {
                if !self.is_overdue(issue) {
                    return false;
                }
            } else if f == "unassigned" {
                if issue.assignee.is_some() {
                    return false;
                }
            } else if f == "unlabeled" {
                if !issue.labels.is_empty() {
                    return false;
                }
            } else if f == "unparented" {
                if issue.parent.is_some() {
                    return false;
                }
            } else if let Some(pid) = f.strip_prefix("parent:") {
                if issue.parent.map(|id| id.to_string()).as_deref() != Some(pid) {
                    return false;
                }
            } else if f == "unsquaded" {
                if issue.squad_id.is_some() {
                    return false;
                }
            } else if f == "unprojected" {
                if issue.project_id.is_some() {
                    return false;
                }
            } else if f == "blocked" {
                if self.team.open_blockers(issue.id).unwrap_or_default().is_empty() {
                    return false;
                }
            } else if f == "no_due" {
                if issue.due_at.is_some() {
                    return false;
                }
            } else if f == "no_estimate" {
                if issue.estimate.is_some() {
                    return false;
                }
            }
        }
        let mut prop_filters: std::collections::HashMap<&str, Vec<&str>> =
            std::collections::HashMap::new();
        for filter in &self.filters {
            if let Some(rest) = filter.strip_prefix("prop:")
                && let Some((property, token)) = rest.split_once(':')
            {
                prop_filters.entry(property).or_default().push(token);
            }
        }
        for (property, tokens) in prop_filters {
            let Some(prop) = self
                .properties
                .iter()
                .find(|prop| prop.id.to_string() == property)
            else {
                continue;
            };
            if !tokens
                .iter()
                .any(|token| property_filter_matches(prop, issue, token))
            {
                return false;
            }
        }
        true
    }

    /// 有截止日期且已过期，并且任务还没关闭（Done / Cancelled）。
    pub(crate) fn is_overdue(&self, issue: &Issue) -> bool {
        let Some(due) = issue.due_at else {
            return false;
        };
        let closed = self
            .states
            .iter()
            .find(|s| s.id == issue.state_id)
            .is_some_and(|s| {
                matches!(
                    s.category,
                    teamai_core::workflow::StateCategory::Done
                        | teamai_core::workflow::StateCategory::Cancelled
                )
            });
        !closed && due < teamai_core::time::now_ms()
    }

    /// 收件箱侧栏筛选：未读 / 逾期。
    pub(crate) fn inbox_visible(&self, item: &teamai_core::collab::InboxItem) -> bool {
        if self.filters.contains("unread") && !item.is_unread() {
            return false;
        }
        if self.filters.contains("inbox-overdue")
            && item.kind != teamai_core::collab::InboxKind::Overdue
        {
            return false;
        }
        let selected_kinds: Vec<teamai_core::collab::InboxKind> = self
            .filters
            .iter()
            .filter_map(|f| f.strip_prefix("inbox-kind:"))
            .filter_map(teamai_core::collab::InboxKind::parse)
            .collect();
        if !selected_kinds.is_empty() && !selected_kinds.contains(&item.kind) {
            return false;
        }
        true
    }

    /// 收件箱类型筛选可多选：再点已选中的类型则取消。
    pub(crate) fn toggle_inbox_kind_filter(
        &mut self,
        kind: teamai_core::collab::InboxKind,
        cx: &mut Context<Self>,
    ) {
        let key = format!("inbox-kind:{}", kind.as_str());
        self.toggle_filter(&key);
        cx.notify();
    }

    /// 卡片右下角的相对时间。
    pub(crate) fn issue_time(&self, issue: &Issue) -> String {
        teamai_core::time::humanize(issue.updated_at, teamai_core::time::now_ms())
    }

    /// 最近一次运行的一句话摘要。
    pub(crate) fn visible_project_docs(&self) -> Vec<ProjectDoc> {
        self.project_docs
            .iter()
            .filter(|d| match self.docs_source.as_deref() {
                Some("local") => d.source == DocSource::Local,
                Some("repo") => d.source == DocSource::Repo,
                _ => true,
            })
            .cloned()
            .collect()
    }

    pub(crate) fn visible_skills(&self) -> Vec<Skill> {
        self.skills
            .iter()
            .filter(|s| match self.skills_source.as_deref() {
                Some("local") => s.source == SkillSource::Local,
                Some("repo") => s.source == SkillSource::Repo,
                _ => true,
            })
            .filter(|s| self.skills_enabled.is_none_or(|want| s.enabled == want))
            .cloned()
            .collect()
    }

    pub(crate) fn visible_agents(&self) -> Vec<Agent> {
        self.agents
            .iter()
            .filter(|a| {
                self.agents_enabled.is_none_or(|want| {
                    (a.status != teamai_core::agent::AgentStatus::Disabled) == want
                })
            })
            .cloned()
            .collect()
    }

    pub(crate) fn visible_autopilots(&self) -> Vec<teamai_core::automation::Autopilot> {
        self.autopilots
            .iter()
            .filter(|a| self.autopilots_enabled.is_none_or(|want| a.enabled == want))
            .filter(|a| {
                self.autopilots_trigger.as_ref().is_none_or(|trigger| {
                    trigger == "all"
                        || match trigger.as_str() {
                            "manual" => a.trigger == teamai_core::automation::TriggerKind::Manual,
                            "cron" => a.trigger == teamai_core::automation::TriggerKind::Cron,
                            "webhook" => a.trigger == teamai_core::automation::TriggerKind::Webhook,
                            _ => true,
                        }
                })
            })
            .cloned()
            .collect()
    }

    pub(crate) fn visible_logs(&self) -> Vec<RunLogEntry> {
        use teamai_core::exec::RunLogKind;
        self.logs
            .iter()
            .filter(|entry| match self.log_kind.as_deref() {
                None | Some("all") => true,
                Some("text") => entry.kind == RunLogKind::Text,
                Some("thought") => entry.kind == RunLogKind::Thought,
                Some("tool") => matches!(
                    entry.kind,
                    RunLogKind::ToolCall | RunLogKind::ToolResult
                ),
                Some("permission") => entry.kind == RunLogKind::Permission,
                Some("usage") => entry.kind == RunLogKind::Usage,
                Some("system") => entry.kind == RunLogKind::System,
                Some("error") => entry.kind == RunLogKind::Error,
                _ => true,
            })
            .cloned()
            .collect()
    }

    pub(crate) fn visible_integrations(&self) -> Vec<teamai_core::integration::Integration> {
        self.integrations
            .iter()
            .filter(|i| self.integrations_enabled.is_none_or(|want| i.enabled == want))
            .filter(|i| {
                self.integrations_kind.as_deref().is_none_or(|kind| {
                    kind == "all" || i.kind.as_str() == kind
                })
            })
            .cloned()
            .collect()
    }

    pub(crate) fn visible_channels(&self) -> Vec<teamai_core::integration::Channel> {
        self.channels
            .iter()
            .filter(|c| self.channels_enabled.is_none_or(|want| c.enabled == want))
            .filter(|c| {
                self.channels_kind
                    .as_deref()
                    .is_none_or(|kind| kind == "all" || c.kind.as_str() == kind)
            })
            .cloned()
            .collect()
    }

    pub(crate) fn run_summary(&self) -> String {
        let Some(run) = &self.latest_run else {
            return "还没有运行".to_string();
        };
        let attempt = if run.attempt > 1 {
            format!(" · 第 {} 次", run.attempt)
        } else {
            String::new()
        };
        format!(
            "{} {} · {}s · {} tok · ${:.4}{attempt}",
            run.status.dot(),
            run.status.label(),
            run.elapsed_ms() / 1000,
            run.usage.total_tokens(),
            run.usage.cost_usd()
        )
    }

    /// 动态流：谁在什么时候做了什么。
    pub(crate) fn activity_items(&self) -> Vec<(String, i64)> {
        let Some(id) = self.selected else {
            return Vec::new();
        };
        self.team
            .store()
            .list_activities(id, 30)
            .unwrap_or_default()
            .into_iter()
            .map(|a| {
                let summary = a.kind.summary(|sid| {
                    self.state_of(sid)
                        .map(|s| s.name.clone())
                        .unwrap_or_else(|| "-".into())
                });
                (summary, a.at)
            })
            .collect()
    }
}

fn format_property_options_input(options: &[PropertyOption]) -> String {
    options
        .iter()
        .map(|option| format!("{}:{}", option.name, option.color))
        .collect::<Vec<_>>()
        .join(", ")
}

/// 解析桌面表单里的阶段输入：空 / none / - 表示清空，其余必须是 1..=i32::MAX。
pub(crate) fn parse_stage_input(raw: &str) -> Result<Option<i32>, String> {
    let raw = raw.trim();
    if raw.is_empty() || raw == "none" || raw == "-" {
        return Ok(None);
    }
    let value: i64 = raw
        .parse()
        .map_err(|_| format!("阶段必须是正整数或 none：{raw}"))?;
    if !(1..=i32::MAX as i64).contains(&value) {
        return Err("阶段必须是 1..2147483647 的整数".into());
    }
    Ok(Some(value as i32))
}

fn parse_property_options_input(raw: &str) -> Result<Vec<PropertyOption>, String> {
    let mut options = Vec::new();
    for part in raw.split(',').map(str::trim).filter(|part| !part.is_empty()) {
        let (name, color) = if let Some((name, color)) = part.rsplit_once(':') {
            (
                name.trim().to_string(),
                Some(color.trim().to_string()),
            )
        } else if let Some((name, color)) = part.rsplit_once('#') {
            (
                name.trim().to_string(),
                Some(format!("#{}", color.trim())),
            )
        } else {
            (part.to_string(), None)
        };
        if name.is_empty() {
            return Err("选项名不能为空".into());
        }
        options.push(PropertyOption {
            id: String::new(),
            name,
            color: color
                .filter(|color| !color.is_empty())
                .unwrap_or_else(|| DEFAULT_OPTION_COLOR.to_string()),
        });
    }
    Ok(options)
}

/// 桌面端一次可填多个附件路径，用逗号、分号或换行分隔。
fn split_attachment_paths(raw: &str) -> Vec<String> {
    raw.split(|ch: char| matches!(ch, ',' | ';' | '\n' | '\r'))
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(str::to_string)
        .collect()
}

fn property_actor_name(members: &[Member], raw: &str) -> String {
    let raw = raw.strip_prefix("member:").unwrap_or(raw);
    if let Ok(id) = raw.parse::<teamai_core::ids::MemberId>()
        && let Some(member) = members.iter().find(|member| member.id == id)
    {
        return member.name.clone();
    }
    raw.to_string()
}

fn property_option_name(prop: &IssueProperty, raw: &str) -> String {
    prop.config
        .option(raw)
        .map(|option| option.name.clone())
        .unwrap_or_else(|| raw.to_string())
}

fn property_value_to_input(
    prop: &IssueProperty,
    value: &serde_json::Value,
    members: &[Member],
) -> String {
    match prop.property_type {
        PropertyType::Select => value
            .as_str()
            .map(|raw| property_option_name(prop, raw))
            .unwrap_or_else(|| value.to_string()),
        PropertyType::MultiSelect => value
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .map(|raw| property_option_name(prop, raw))
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_else(|| value.to_string()),
        PropertyType::Actor => value
            .as_str()
            .map(|raw| property_actor_name(members, raw))
            .unwrap_or_else(|| value.to_string()),
        PropertyType::MultiActor => value
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .map(|raw| property_actor_name(members, raw))
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_else(|| value.to_string()),
        PropertyType::MultiText | PropertyType::MultiUrl => value
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_else(|| value.to_string()),
        PropertyType::Checkbox => match value.as_bool() {
            Some(value) => value.to_string(),
            None => value.to_string(),
        },
        PropertyType::Text
        | PropertyType::Number
        | PropertyType::Date
        | PropertyType::Url => value
            .as_str()
            .map(str::to_string)
            .unwrap_or_else(|| value.to_string()),
    }
}

fn property_value_label(
    prop: &IssueProperty,
    value: &serde_json::Value,
    members: &[Member],
) -> String {
    match prop.property_type {
        PropertyType::MultiSelect => value
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .map(|raw| property_option_name(prop, raw))
                    .collect::<Vec<_>>()
                    .join("、")
            })
            .unwrap_or_else(|| value.to_string()),
        PropertyType::MultiActor => value
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .map(|raw| property_actor_name(members, raw))
                    .collect::<Vec<_>>()
                    .join("、")
            })
            .unwrap_or_else(|| value.to_string()),
        PropertyType::MultiText | PropertyType::MultiUrl => value
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .collect::<Vec<_>>()
                    .join("、")
            })
            .unwrap_or_else(|| value.to_string()),
        PropertyType::Checkbox => match value.as_bool() {
            Some(true) => "是".into(),
            Some(false) => "否".into(),
            None => value.to_string(),
        },
        _ => property_value_to_input(prop, value, members),
    }
}

fn parse_property_value_input(
    prop: &IssueProperty,
    raw: &str,
    _members: &[Member],
) -> Result<serde_json::Value, String> {
    let raw = raw.trim();
    match prop.property_type {
        PropertyType::Number => {
            let number: f64 = raw
                .parse()
                .map_err(|_| format!("属性「{}」需要数字：{raw}", prop.name))?;
            if !number.is_finite() {
                return Err(format!("属性「{}」需要有限数字：{raw}", prop.name));
            }
            Ok(serde_json::json!(number))
        }
        PropertyType::Checkbox => {
            let value = match raw.to_ascii_lowercase().as_str() {
                "true" | "1" | "yes" | "on" | "是" => true,
                "false" | "0" | "no" | "off" | "否" => false,
                _ => {
                    return Err(format!(
                        "属性「{}」需要 true 或 false：{raw}",
                        prop.name
                    ));
                }
            };
            Ok(serde_json::Value::Bool(value))
        }
        PropertyType::MultiSelect
        | PropertyType::MultiActor
        | PropertyType::MultiText
        | PropertyType::MultiUrl => {
            if raw.starts_with('[') {
                let value: serde_json::Value = serde_json::from_str(raw)
                    .map_err(|e| format!("属性「{}」的数组格式无效：{e}", prop.name))?;
                Ok(value)
            } else {
                Ok(serde_json::Value::Array(
                    raw.split(',')
                        .map(str::trim)
                        .filter(|part| !part.is_empty())
                        .map(|part| serde_json::Value::String(part.to_string()))
                        .collect(),
                ))
            }
        }
        _ => Ok(serde_json::Value::String(raw.to_string())),
    }
}

/// 桌面侧栏的属性筛选匹配：目前为单选、多选和复选框提供选项级开关。
pub(crate) fn property_filter_matches(prop: &IssueProperty, issue: &Issue, token: &str) -> bool {
    let Some(value) = issue.properties.get(&prop.id) else {
        return false;
    };
    match prop.property_type {
        PropertyType::Select => value.as_str() == Some(token),
        PropertyType::MultiSelect => value.as_array().is_some_and(|items| {
            items.iter().any(|item| item.as_str() == Some(token))
        }),
        PropertyType::Checkbox => token
            .parse::<bool>()
            .ok()
            .zip(value.as_bool())
            .is_some_and(|(expected, actual)| expected == actual),
        _ => false,
    }
}

/// 切换明暗主题。
///
/// 主题是全局的，所以换一次整个应用都跟着换。
pub fn toggle_theme(cx: &mut gpui_kit::App) {
    let next = if gpui_kit::component::Theme::global(cx).is_dark() {
        gpui_kit::component::ThemeMode::Light
    } else {
        gpui_kit::component::ThemeMode::Dark
    };
    gpui_kit::component::Theme::change(next, None, cx);
    ui::apply_theme(cx);
}

/// 启动 GUI。
pub fn run(team: Arc<Team>, rt: tokio::runtime::Handle) -> Result<(), Box<dyn std::error::Error>> {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            // 设计定稿是深色优先，启动就用深色；用户可以在左下角切回浅色。
            gpui_kit::component::Theme::change(
                gpui_kit::component::ThemeMode::Dark,
                None,
                cx,
            );
            ui::apply_theme(cx);
            let team = team.clone();
            let rt = rt.clone();
            gpui_kit::open_window(WindowOptions::default(), cx, move |_window, cx| {
                cx.new(|cx| Workbench::new(team.clone(), rt.clone(), cx))
            })
            .detach_and_log_err(cx);
        });
    Ok(())
}
