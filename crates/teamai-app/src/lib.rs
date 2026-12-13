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
use gpui_kit::component::label::Label;
use gpui_kit::prelude::*;
use gpui_kit::{Context, Render, ScrollHandle, Window, WindowOptions, div, px};
use std::sync::Arc;
use std::time::Duration;
use teamai_core::agent::Agent;
use teamai_core::automation::{ChatMessage, ChatThread};
use teamai_core::ids::ChatThreadId;
use teamai_core::collab::InboxItem;
use teamai_core::exec::{Run, RunLogEntry};
use teamai_core::ids::IssueId;
use teamai_core::issue::{Comment, Issue, IssuePriority};
use teamai_core::project::Project;
use teamai_core::workflow::{StateCategory, WorkflowState};
use teamai_service::{NewIssue, PendingPermission, Team};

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
    Agents,
    Settings,
}

impl View {
    pub(crate) fn label(&self) -> &'static str {
        match self {
            Self::Board => "看板",
            Self::Inbox => "收件箱",
            Self::Chat => "聊天",
            Self::Agents => "智能体",
            Self::Settings => "设置",
        }
    }
}

/// 详情面板的四个标签页。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetailTab {
    Detail,
    Log,
    Comment,
    Activity,
}

impl DetailTab {
    pub(crate) fn label(&self) -> &'static str {
        match self {
            Self::Detail => "详情",
            Self::Log => "日志",
            Self::Comment => "评论",
            Self::Activity => "动态",
        }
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
            .child(Label::new(self.text.clone()))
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
    pub(crate) latest_run: Option<Run>,
    pub(crate) logs: Vec<RunLogEntry>,
    pub(crate) last_log_seq: i64,
    pub(crate) follow_tail: bool,
    pub(crate) log_scroll: ScrollHandle,
    pub(crate) notice: Option<String>,
    /// 详情面板当前标签页。
    pub(crate) detail_tab: DetailTab,
    /// 侧边栏里勾选的筛选项（负责人 / 智能体）。
    pub(crate) filters: std::collections::HashSet<String>,

    // ---- 写操作输入
    //
    // 输入状态需要 `Window` 才能创建，因此惰性初始化：第一次渲染用到时才建。
    pub(crate) composing: bool,
    pub(crate) new_title: Option<Entity<InputState>>,
    pub(crate) new_body: Option<Entity<TextareaState>>,
    pub(crate) new_priority: IssuePriority,
    pub(crate) comment_box: Option<Entity<TextareaState>>,
    pub(crate) comments: Vec<Comment>,
    /// 顶栏搜索框。
    pub(crate) search_box: Option<Entity<InputState>>,
    /// 每个会话的消息条数（侧边栏要显示）。
    pub(crate) thread_counts: std::collections::HashMap<ChatThreadId, usize>,

    // ---- 聊天
    pub(crate) threads: Vec<ChatThread>,
    pub(crate) active_thread: Option<ChatThreadId>,
    pub(crate) chat_messages: Vec<ChatMessage>,
    pub(crate) chat_input: Option<Entity<TextareaState>>,
    pub(crate) new_thread_title: Option<Entity<InputState>>,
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
            latest_run: None,
            logs: Vec::new(),
            last_log_seq: 0,
            follow_tail: true,
            log_scroll: ScrollHandle::new(),
            notice: None,
            composing: false,
            new_title: None,
            new_body: None,
            new_priority: IssuePriority::None,
            comment_box: None,
            comments: Vec::new(),
            threads: Vec::new(),
            active_thread: None,
            chat_messages: Vec::new(),
            chat_input: None,
            new_thread_title: None,
            detail_tab: DetailTab::Detail,
            filters: std::collections::HashSet::new(),
            search_box: None,
            thread_counts: std::collections::HashMap::new(),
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
        self.agents = self.team.agents().unwrap_or_default();
        self.inbox = self.team.inbox(false, 100).unwrap_or_default();
        self.unread = self.team.unread_count().unwrap_or(0);
        self.pending = self.team.perms().pending();
        self.threads = self.team.threads().unwrap_or_default();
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
    }

    fn reload_detail(&mut self) {
        let Some(id) = self.selected else {
            self.latest_run = None;
            self.logs.clear();
            self.comments.clear();
            return;
        };
        self.latest_run = self.team.runs(id, 1).unwrap_or_default().into_iter().next();
        self.comments = self.team.comments(id, COMMENT_LIMIT).unwrap_or_default();
        let (logs, grew) = match &self.latest_run {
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
        self.selected = Some(id);
        self.logs.clear();
        self.last_log_seq = 0;
        self.follow_tail = true;
        self.reload_detail();
    }

    // ------------------------------------------------------------ 动作

    fn say(&mut self, msg: impl Into<String>) {
        self.notice = Some(msg.into());
    }

    // ------------------------------------------------------------ 输入状态

    /// 惰性创建输入状态。输入框需要 `Window`，所以只能在渲染路径里建。
    fn ensure_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.new_title.is_none() {
            self.new_title = Some(cx.new(|cx| {
                InputState::new(window, cx).placeholder("一句话说清要做什么")
            }));
        }
        if self.new_body.is_none() {
            self.new_body = Some(cx.new(|cx| {
                let mut state = TextareaState::new(window, cx).placeholder("补充背景、验收标准（可留空）");
                state.set_auto_grow(ui::BODY_MIN_ROWS, ui::BODY_MAX_ROWS, cx);
                state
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
        if self.comment_box.is_none() {
            self.comment_box = Some(cx.new(|cx| {
                let mut state = TextareaState::new(window, cx)
                    .placeholder("写评论；写 @名字 会通知到人");
                state.set_auto_grow(ui::COMMENT_MIN_ROWS, ui::COMMENT_MAX_ROWS, cx);
                state
            }));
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

    // ------------------------------------------------------------ 写操作

    fn open_compose(&mut self, cx: &mut Context<Self>) {
        self.view = View::Board;
        self.composing = true;
        self.notice = None;
        cx.notify();
    }

    fn close_compose(&mut self, cx: &mut Context<Self>) {
        self.composing = false;
        cx.notify();
    }

    fn submit_new(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = Self::read_input(&self.new_title, cx, |s| s.value().to_string());
        let title = title.trim().to_string();
        if title.is_empty() {
            self.say("标题不能为空");
            cx.notify();
            return;
        }
        let body = Self::read_input(&self.new_body, cx, |s| s.value().to_string());
        let mut new = NewIssue::new(title).body(body.trim().to_string());
        new.priority = self.new_priority;
        if let Some(project) = self.projects.first() {
            new.project_id = Some(project.id);
        }
        match self.team.create_issue(new) {
            Ok(issue) => {
                self.selected = Some(issue.id);
                self.composing = false;
                self.say(format!("已创建 #{}", issue.number));
            }
            Err(e) => self.say(format!("创建失败：{e}")),
        }
        Self::clear_input(&self.new_title, window, cx, |s, w, cx| s.set_value("", w, cx));
        Self::clear_input(&self.new_body, window, cx, |s, w, cx| s.set_value("", w, cx));
        self.new_priority = IssuePriority::None;
        self.reload();
        cx.notify();
    }

    fn open_thread(&mut self, id: ChatThreadId, cx: &mut Context<Self>) {
        self.active_thread = Some(id);
        self.chat_messages = self.team.messages(id, CHAT_LIMIT).unwrap_or_default();
        cx.notify();
    }

    fn create_thread(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = Self::read_input(&self.new_thread_title, cx, |s| s.value().to_string());
        let title = title.trim().to_string();
        if title.is_empty() {
            // 空白就别拦人：按当前时间起个能认出来的名字
            let now = teamai_core::time::now_ms();
            let title = format!("会话 {}", teamai_core::time::humanize(now, now));
            match self.team.create_thread(title) {
                Ok(t) => {
                    self.active_thread = Some(t.id);
                    self.say("已建会话");
                }
                Err(e) => self.say(format!("建会话失败：{e}")),
            }
        } else {
            match self.team.create_thread(title) {
                Ok(t) => {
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
        let team = Arc::clone(&self.team);
        match team.send_message(thread, body) {
            Ok(_) => self.say("已发送"),
            Err(e) => self.say(format!("发送失败：{e}")),
        }
        Self::clear_input(&self.chat_input, window, cx, |s, w, cx| s.set_value("", w, cx));
        self.reload();
        cx.notify();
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
        match self.team.comment(id, body) {
            Ok(comment) => {
                let team = Arc::clone(&self.team);
                let relayed = self
                    .rt
                    .block_on(async move { team.relay_mentions(id, &comment) })
                    .unwrap_or_default();
                if relayed.is_empty() {
                    self.say("评论已发送");
                } else {
                    self.say(format!("评论已发送；@ 接力给 {}", relayed.join("、")));
                }
            }
            Err(e) => self.say(format!("发送失败：{e}")),
        }
        Self::clear_input(&self.comment_box, window, cx, |s, w, cx| s.set_value("", w, cx));
        self.reload();
        cx.notify();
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

    fn decide_permission(&mut self, entry_id: i64, option_id: &str) {
        if self.team.perms().decide(entry_id, option_id) {
            self.say("已回复权限请求");
        } else {
            self.say("这条请求已经不在了");
        }
        self.reload();
    }

    fn review(&mut self, issue_id: IssueId, verdict: teamai_core::exec::ReviewVerdict) {
        match self.team.submit_review(issue_id, verdict, "") {
            Ok(_) => self.say(format!("评审已提交：{}", verdict.label())),
            Err(e) => self.say(format!("评审失败：{e}")),
        }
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

    fn mark_all_read(&mut self) {
        match self.team.mark_all_inbox_read() {
            Ok(n) => self.say(format!("已读 {n} 条")),
            Err(e) => self.say(format!("操作失败：{e}")),
        }
        self.reload();
    }
}

impl Render for Workbench {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_inputs(window, cx);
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
        if let Some(box_) = &self.search_box {
            let q = box_.read(cx).value().trim().to_lowercase();
            if !q.is_empty() {
                let hay = format!(
                    "{} {} {}",
                    issue.title,
                    self.issue_key(issue),
                    issue.body
                )
                .to_lowercase();
                if !hay.contains(&q) {
                    return false;
                }
            }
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
            } else if let Some(mid) = f.strip_prefix("as:") {
                match issue.assignee {
                    Some(a) if a.to_string() == mid => {}
                    _ => return false,
                }
            } else if let Some(aid) = f.strip_prefix("ag:") {
                match issue.assignee.and_then(|m| self.agent_of_member(m)) {
                    Some(a) if a.to_string() == aid => {}
                    _ => return false,
                }
            }
        }
        true
    }

    /// 卡片右下角的相对时间。
    pub(crate) fn issue_time(&self, issue: &Issue) -> String {
        teamai_core::time::humanize(issue.updated_at, teamai_core::time::now_ms())
    }

    /// 最近一次运行的一句话摘要。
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
