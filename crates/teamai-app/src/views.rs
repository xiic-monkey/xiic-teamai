//! 视图层：把数据画成界面。
//!
//! 布局自左向右分四块：
//!
//! | 区域 | 宽度 | 作用 |
//! |---|---|---|
//! | 导航栏 | 56px | 图标切换视图，带未读角标 |
//! | 侧边栏 | 268px | 随视图切换的上下文（筛选、会话、运行时） |
//! | 主区 | 剩余 | 顶栏 + 当前视图 |
//! | 详情面板 | 480px | 选中任务的详情、日志、评论、动态 |
//!
//! 配色与尺寸全部来自 [`crate::ui`]，这里只管摆布。

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input as TextInput, Textarea};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme as _, Icon};
use gpui_kit::prelude::*;
use gpui_kit::{Context, ElementId, Hsla, div, px, rgb};

use teamai_core::collab::InboxItem;
use teamai_core::exec::{RunLogEntry, RunLogKind};
use teamai_core::ids::IssueId;
use teamai_core::integration::{ChannelKind, IntegrationKind, PullRequestStatus};
use teamai_core::issue::{Comment, Issue, IssuePriority};
use teamai_core::org::{Member, Role};
use teamai_core::project::{AccessLevel, DocSource};
use teamai_core::property::PropertyType;
use teamai_core::workflow::StateCategory;
use teamai_service::PendingPermission;

use crate::ui::{self, Palette};
use crate::{
    CardDrag, DetailTab, DragGhost, IssueLayout, ManageKind, SettingsTab, View, ViewPreview,
    Workbench,
    property_filter_matches,
};

// ---------------------------------------------------------------- 小工具

/// 图标元素。统一尺寸与颜色，避免每个地方各画各的。
fn icon(name: IconName, color: Hsla, size: f32) -> gpui_kit::AnyElement {
    Icon::default()
        .path(name.path())
        .size(px(size))
        .text_color(color)
        .into_any_element()
}

/// 头像：人用圆形，智能体用圆角方块，一眼能分清是人还是 Agent。
fn avatar(name: &str, bot: bool, p: &Palette) -> gpui_kit::AnyElement {
    let (text, bg) = if bot {
        (name.chars().next().unwrap_or('?').to_string(), p.accent)
    } else if name == "我" {
        ("我".to_string(), p.accent)
    } else if name.is_empty() {
        ("–".to_string(), p.neutral)
    } else {
        (name.chars().next().unwrap_or('?').to_string(), p.neutral)
    };
    div()
        .flex_shrink_0()
        .size(px(ui::AVATAR))
        .flex()
        .items_center()
        .justify_center()
        .rounded(if bot { px(6.) } else { px(ui::AVATAR / 2.) })
        .bg(bg)
        .text_xs()
        .text_color(Hsla::from(rgb(0xffffff)))
        .child(text)
        .into_any_element()
}

/// 小标签：状态、优先级、运行提示都用它。
fn chip(text: &str, color: Hsla, bg: Option<Hsla>, p: &Palette) -> gpui_kit::AnyElement {
    div()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(ui::SP_1))
        .px(px(7.))
        .py(px(1.))
        .rounded_full()
        .border_1()
        .border_color(color.alpha(0.38))
        .bg(bg.unwrap_or(p.panel))
        .text_xs()
        .text_color(color)
        .child(text.to_string())
        .into_any_element()
}

/// 区块小标题。
fn section_label(text: &str, p: &Palette) -> gpui_kit::AnyElement {
    div()
        .mt(px(ui::SP_5))
        .mb(px(ui::SP_3))
        .text_xs()
        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
        .text_color(p.text_3)
        .child(text.to_string())
        .into_any_element()
}

/// 表单里的小字段名。
fn field_label(text: &str, p: &Palette) -> gpui_kit::AnyElement {
    div()
        .text_xs()
        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
        .text_color(p.text_3)
        .child(text.to_string())
        .into_any_element()
}

/// 把 `#rrggbb` 解析成颜色。解析不了就退回中性色。
fn parse_hex(hex: &str) -> u32 {
    let s = hex.trim().trim_start_matches('#');
    let expanded = if s.len() == 3 {
        s.chars().flat_map(|c| [c, c]).collect::<String>()
    } else {
        s.to_string()
    };
    u32::from_str_radix(&expanded, 16).unwrap_or(0x8b8f96)
}

/// 管理对象的稳定标识，用来做界面元素 id。
fn kind_key(kind: ManageKind) -> &'static str {
    match kind {
        ManageKind::Issue => "issue",
        ManageKind::Comment => "comment",
        ManageKind::Relation => "relation",
        ManageKind::Parent => "parent",
        ManageKind::PullRequest => "pull-request",
        ManageKind::Agent => "agent",
        ManageKind::Member => "member",
        ManageKind::Invite => "invite",
        ManageKind::Integration => "integration",
        ManageKind::Channel => "channel",
        ManageKind::Project => "project",
        ManageKind::Doc => "doc",
        ManageKind::State => "state",
        ManageKind::Label => "label",
        ManageKind::Property => "property",
        ManageKind::PropertyValue => "property-value",
        ManageKind::View => "view",
        ManageKind::BatchIssue => "batch-issue",
        ManageKind::Skill => "skill",
        ManageKind::Squad => "squad",
        ManageKind::Autopilot => "autopilot",
        ManageKind::AgentAccess => "agent-access",
        ManageKind::Token => "token",
        ManageKind::ProjectAccess => "project-access",
        ManageKind::Workspace => "workspace",
    }
}

/// 状态类别对应的颜色。
fn cat_color(cat: StateCategory, p: &Palette) -> Hsla {
    match cat {
        StateCategory::InProgress => p.accent,
        StateCategory::InReview => p.warn,
        StateCategory::Done => p.ok,
        StateCategory::Backlog | StateCategory::Cancelled => p.neutral,
        StateCategory::Todo => p.text_2,
    }
}

/// 状态列自定义颜色；格式非法时回落到类别默认色。
pub(crate) fn state_color(
    state: &teamai_core::workflow::WorkflowState,
    p: &Palette,
) -> Hsla {
    let raw = state.color.trim();
    let hex = raw.strip_prefix('#').unwrap_or("");
    if (hex.len() == 3 || hex.len() == 6)
        && hex.chars().all(|c| c.is_ascii_hexdigit())
    {
        Hsla::from(rgb(parse_hex(raw)))
    } else {
        cat_color(state.category, p)
    }
}

/// 优先级对应的颜色与标记。
fn prio_color(prio: IssuePriority, p: &Palette) -> (Hsla, &'static str) {
    match prio {
        IssuePriority::Urgent => (p.danger, "紧急"),
        IssuePriority::High => (p.warn, "高"),
        IssuePriority::Medium => (p.accent, "中"),
        IssuePriority::Low => (p.text_3, "低"),
        IssuePriority::None => (p.text_3, "普通"),
    }
}

/// 任务卡片上的截止徽标：返回（文案, 是否逾期）。已关闭（Done / Cancelled）不算逾期。
fn due_badge_text(
    issue: &Issue,
    states: &[teamai_core::workflow::WorkflowState],
    now: i64,
) -> Option<(String, bool)> {
    let due = issue.due_at?;
    let closed = states
        .iter()
        .find(|s| s.id == issue.state_id)
        .is_some_and(|s| matches!(s.category, StateCategory::Done | StateCategory::Cancelled));
    let overdue = !closed && due < now;
    let date = teamai_core::time::format_date(due);
    Some((
        if overdue {
            format!("逾期 {date}")
        } else {
            format!("截止 {date}")
        },
        overdue,
    ))
}

impl Workbench {
    // ------------------------------------------------------------ 外壳

    /// 整个窗口：导航栏 · 侧边栏 · 主区 ·（看板时）详情面板。
    pub fn render_shell(&mut self, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        let p = Palette::from_theme(&cx.theme().clone());

        let rail = self.render_rail(&p, cx);
        let sidebar = self.render_sidebar(&p, cx);
        let topbar = self.render_topbar(&p, cx);

        let content = match self.view {
            View::Board => self.render_issue_layout(&p, cx),
            View::Inbox => self.render_inbox(&p, cx),
            View::Chat => self.render_chat(&p, cx),
            View::Search => self.render_search(&p, cx),
            View::Agents => self.render_agents(&p, cx),
            View::Settings => self.render_settings(&p, cx),
        };

        let main = div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(p.bg)
            .child(topbar)
            .child(content);

        let mut shell = div()
            .size_full()
            .flex()
            .bg(p.bg)
            .text_color(p.text)
            .id("workbench-shell")
            .track_focus(&self.root_focus)
            .on_key_down(cx.listener(|this, event, window, cx| {
                this.handle_shortcut(event, window, cx);
            }))
            .child(rail)
            .child(sidebar)
            .child(main);

        if self.view == View::Board {
            shell = shell.child(self.render_detail(&p, cx));
        }
        if self.composing {
            shell = shell.child(self.render_compose(&p, cx));
        }
        if self.manage.is_some() {
            shell = shell.child(self.render_manage(&p, cx));
        }
        if let Some(notice) = self.notice.clone() {
            shell = shell.child(self.render_toast(&notice, &p, cx));
        }
        if self.shortcuts_open {
            shell = shell.child(self.render_shortcuts(&p, cx));
        }
        shell.into_any_element()
    }

    // ------------------------------------------------------------ 新建任务模态

    /// 新建任务。标题必填，描述可后补，优先级随时能改。
    fn render_compose(&mut self, p: &Palette, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(ui::SP_4))
            .child(
                div()
                    .text_lg()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .child("新建任务"),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(p.text_3)
                    .child("写清要做什么即可；标题可留空，由描述自动生成。"),
            );

        if let Some(state) = self.new_title.clone() {
            body = body.child(
                div()
                    .h(px(ui::INPUT_H))
                    .flex()
                    .items_center()
                    .px(px(ui::SP_3))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(p.line)
                    .bg(p.panel_2)
                    .child(TextInput::new(&state).w_full()),
            );
        }
        if let Some(state) = self.new_body.clone() {
            body = body.child(Textarea::new(&state));
        }
        if let Some(state) = self.new_due.clone() {
            body = body.child(field_label("截止日期（可选，YYYY-MM-DD）", p)).child(
                div()
                    .h(px(ui::INPUT_H))
                    .flex()
                    .items_center()
                    .px(px(ui::SP_3))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(p.line)
                    .bg(p.panel_2)
                    .child(TextInput::new(&state).w_full()),
            );
        }
        if let Some(state) = self.new_estimate.clone() {
            body = body.child(field_label("预估点数（可选）", p)).child(
                div()
                    .h(px(ui::INPUT_H))
                    .flex()
                    .items_center()
                    .px(px(ui::SP_3))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(p.line)
                    .bg(p.panel_2)
                    .child(TextInput::new(&state).w_full()),
            );
        }
        if let Some(state) = self.new_parent.clone() {
            body = body.child(field_label("父任务 KEY（可选）", p)).child(
                div()
                    .h(px(ui::INPUT_H))
                    .flex()
                    .items_center()
                    .px(px(ui::SP_3))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(p.line)
                    .bg(p.panel_2)
                    .child(TextInput::new(&state).w_full()),
            );
        }
        if let Some(state) = self.new_stage.clone() {
            body = body.child(field_label("子任务阶段（可选，正整数；同父任务下低阶段先完成）", p)).child(
                div()
                    .h(px(ui::INPUT_H))
                    .flex()
                    .items_center()
                    .px(px(ui::SP_3))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(p.line)
                    .bg(p.panel_2)
                    .child(TextInput::new(&state).w_full()),
            );
        }

        let mut prio_row = div().flex().flex_wrap().items_center().gap(px(ui::SP_2));
        for prio in [
            IssuePriority::Urgent,
            IssuePriority::High,
            IssuePriority::Medium,
            IssuePriority::Low,
            IssuePriority::None,
        ] {
            let (c, label) = prio_color(prio, p);
            let on = self.new_priority == prio;
            prio_row = prio_row.child(
                div()
                    .id(ElementId::from(format!("prio-{}", prio.mark())))
                    .px(px(ui::SP_3))
                    .py(px(3.))
                    .rounded_full()
                    .border_1()
                    .border_color(if on { c } else { p.line })
                    .bg(if on { c.alpha(0.14) } else { p.panel_2 })
                    .text_xs()
                    .text_color(if on { c } else { p.text_2 })
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _e, _w, cx| {
                        this.new_priority = prio;
                        cx.notify();
                    }))
                    .child(label),
            );
        }
        body = body.child(prio_row);

        // ---- 项目
        if !self.projects.is_empty() {
            let mut row = div().flex().flex_wrap().items_center().gap(px(ui::SP_2));
            for project in self.projects.clone() {
                let on = self.new_project == Some(project.id);
                let id = project.id;
                row = row.child(
                    div()
                        .id(ElementId::from(format!("new-project-{}", id)))
                        .px(px(ui::SP_3))
                        .py(px(3.))
                        .rounded_full()
                        .border_1()
                        .border_color(if on { p.accent } else { p.line })
                        .bg(if on { p.accent_soft } else { p.panel_2 })
                        .text_xs()
                        .text_color(if on { p.accent } else { p.text_2 })
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _e, _w, cx| {
                            let next = if this.new_project == Some(id) {
                                None
                            } else {
                                Some(id)
                            };
                            this.select_new_project(next);
                            cx.notify();
                        }))
                        .child(project.key.clone()),
                );
            }
            body = body.child(field_label("项目", p)).child(row);
        }

        // ---- 状态列（随项目工作流变化）
        let compose_states = self.compose_states();
        let mut state_row = div().flex().flex_wrap().items_center().gap(px(ui::SP_2));
        {
            let on = self.new_state.is_none();
            state_row = state_row.child(
                div()
                    .id(ElementId::from("new-state-default"))
                    .px(px(ui::SP_3))
                    .py(px(3.))
                    .rounded_full()
                    .border_1()
                    .border_color(if on { p.accent } else { p.line })
                    .bg(if on { p.accent_soft } else { p.panel_2 })
                    .text_xs()
                    .text_color(if on { p.accent } else { p.text_2 })
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _e, _w, cx| {
                        this.new_state = None;
                        cx.notify();
                    }))
                    .child("默认"),
            );
        }
        for state in compose_states {
            let id = state.id;
            let on = self.new_state == Some(id);
            let color = state_color(&state, p);
            state_row = state_row.child(
                div()
                    .id(ElementId::from(format!("new-state-{}", id)))
                    .px(px(ui::SP_3))
                    .py(px(3.))
                    .rounded_full()
                    .border_1()
                    .border_color(if on { color } else { p.line })
                    .bg(if on { color.alpha(0.14) } else { p.panel_2 })
                    .text_xs()
                    .text_color(if on { color } else { p.text_2 })
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _e, _w, cx| {
                        this.new_state = if this.new_state == Some(id) {
                            None
                        } else {
                            Some(id)
                        };
                        cx.notify();
                    }))
                    .child(state.name.clone()),
            );
        }
        body = body.child(field_label("状态列", p)).child(state_row);

        // ---- 自定义属性（按属性定义惰性创建输入框）
        for prop in self.properties.clone() {
            if prop.archived {
                continue;
            }
            let Some(input) = self.new_properties.get(&prop.id).cloned() else {
                continue;
            };
            body = body.child(field_label(&prop.name, p)).child(
                div()
                    .h(px(ui::INPUT_H))
                    .flex()
                    .items_center()
                    .px(px(ui::SP_3))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(p.line)
                    .bg(p.panel_2)
                    .child(TextInput::new(&input).w_full()),
            );
        }

        // ---- 负责人（人）
        let humans: Vec<Member> = self
            .members
            .iter()
            .filter(|m| !m.is_agent())
            .cloned()
            .collect();
        if !humans.is_empty() {
            let mut row = div().flex().flex_wrap().items_center().gap(px(ui::SP_2));
            for m in humans {
                let on = self.new_assignee == Some(m.id) && self.new_agent.is_none();
                let id = m.id;
                row = row.child(
                    div()
                        .id(ElementId::from(format!("new-assignee-{}", id)))
                        .flex()
                        .items_center()
                        .gap(px(ui::SP_2))
                        .px(px(ui::SP_3))
                        .py(px(3.))
                        .rounded_full()
                        .border_1()
                        .border_color(if on { p.accent } else { p.line })
                        .bg(if on { p.accent_soft } else { p.panel_2 })
                        .text_xs()
                        .text_color(if on { p.accent } else { p.text_2 })
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _e, _w, cx| {
                            let on = this.new_assignee == Some(id) && this.new_agent.is_none();
                            this.new_assignee = if on { None } else { Some(id) };
                            this.new_agent = None;
                            cx.notify();
                        }))
                        .child(avatar(&m.name, false, p))
                        .child(m.name.clone()),
                );
            }
            body = body.child(field_label("负责人", p)).child(row);
        }

        // ---- 智能体
        if !self.agents.is_empty() {
            let mut row = div().flex().flex_wrap().items_center().gap(px(ui::SP_2));
            for a in self.agents.clone() {
                let on = self.new_agent == Some(a.id);
                let id = a.id;
                row = row.child(
                    div()
                        .id(ElementId::from(format!("new-agent-{}", id)))
                        .flex()
                        .items_center()
                        .gap(px(ui::SP_2))
                        .px(px(ui::SP_3))
                        .py(px(3.))
                        .rounded_full()
                        .border_1()
                        .border_color(if on { p.accent } else { p.line })
                        .bg(if on { p.accent_soft } else { p.panel_2 })
                        .text_xs()
                        .text_color(if on { p.accent } else { p.text_2 })
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _e, _w, cx| {
                            let on = this.new_agent == Some(id);
                            this.new_agent = if on { None } else { Some(id) };
                            this.new_assignee = None;
                            cx.notify();
                        }))
                        .child(avatar(&a.name, true, p))
                        .child(a.name.clone()),
                );
            }
            body = body.child(field_label("交给智能体", p)).child(row);
        }

        // ---- 小队
        if !self.squads.is_empty() {
            let mut row = div().flex().flex_wrap().items_center().gap(px(ui::SP_2));
            for s in self.squads.clone() {
                let on = self.new_squad == Some(s.id);
                let id = s.id;
                row = row.child(
                    div()
                        .id(ElementId::from(format!("new-squad-{}", id)))
                        .px(px(ui::SP_3))
                        .py(px(3.))
                        .rounded_full()
                        .border_1()
                        .border_color(if on { p.accent } else { p.line })
                        .bg(if on { p.accent_soft } else { p.panel_2 })
                        .text_xs()
                        .text_color(if on { p.accent } else { p.text_2 })
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _e, _w, cx| {
                            this.new_squad = if this.new_squad == Some(id) {
                                None
                            } else {
                                Some(id)
                            };
                            cx.notify();
                        }))
                        .child(s.name.clone()),
                );
            }
            body = body.child(field_label("小队", p)).child(row);
        }

        // ---- 标签
        if !self.labels.is_empty() {
            let mut row = div().flex().flex_wrap().items_center().gap(px(ui::SP_2));
            for l in self.labels.clone() {
                let on = self.new_labels.contains(&l.id);
                let id = l.id;
                let color = Hsla::from(rgb(parse_hex(&l.color)));
                row = row.child(
                    div()
                        .id(ElementId::from(format!("new-label-{}", id)))
                        .px(px(ui::SP_3))
                        .py(px(3.))
                        .rounded_full()
                        .border_1()
                        .border_color(if on { color } else { p.line })
                        .bg(if on { color.alpha(0.14) } else { p.panel_2 })
                        .text_xs()
                        .text_color(if on { color } else { p.text_2 })
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _e, _w, cx| {
                            if this.new_labels.contains(&id) {
                                this.new_labels.remove(&id);
                            } else {
                                this.new_labels.insert(id);
                            }
                            cx.notify();
                        }))
                        .child(l.name.clone()),
                );
            }
            body = body.child(field_label("标签", p)).child(row);
        }

        let form = div()
            .w(px(620.))
            .max_h(px(720.))
            .flex()
            .flex_col()
            .gap(px(ui::SP_4))
            .p(px(ui::SP_5))
            .rounded(px(ui::RADIUS_LG))
            .border_1()
            .border_color(p.line)
            .bg(p.panel)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .gap(px(ui::SP_4))
                    .overflow_y_scrollbar()
                    .child(body),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .justify_end()
                    .gap(px(ui::SP_2))
                    .child(
                        Button::new("compose-cancel")
                            .label("取消")
                            .on_click(cx.listener(|this, _e, _w, cx| this.close_compose(cx))),
                    )
                    .child(
                        Button::new("compose-submit-continue")
                            .label("创建并继续")
                            .on_click(cx.listener(|this, _e, _w, cx| this.submit_new_continue(cx))),
                    )
                    .child(
                        Button::new("compose-submit")
                            .primary()
                            .label("创建任务")
                            .on_click(cx.listener(|this, _e, _w, cx| this.submit_new(cx))),
                    ),
            );

        div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(Hsla::from(rgb(0x000000)).alpha(0.55))
            .child(form)
            .into_any_element()
    }

    // ------------------------------------------------------------ 导航栏

    fn render_rail(&self, p: &Palette, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        let items: [(IconName, View, &str); 6] = [
            (IconName::LayoutDashboard, View::Board, "看板"),
            (IconName::Inbox, View::Inbox, "收件箱"),
            (IconName::MessageSquare, View::Chat, "聊天"),
            (IconName::Search, View::Search, "搜索"),
            (IconName::Bot, View::Agents, "智能体"),
            (IconName::SlidersHorizontal, View::Settings, "设置"),
        ];

        let mut nav: Vec<gpui_kit::AnyElement> = Vec::new();
        for (ic, view, label) in items {
            let active = self.view == view;
            let unread = if view == View::Inbox {
                self.unread
            } else {
                0
            };
            let icon_color = if active { p.accent } else { p.text_3 };
            let bg = if active { p.accent_soft } else { p.panel };

            let mut btn = div()
                .id(ElementId::from(format!("rail-{}", label)))
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px(2.))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _e, _w, cx| {
                    this.view = view;
                    cx.notify();
                }));
            let mut box_ = div()
                .size(px(ui::ICON_BTN))
                .flex()
                .items_center()
                .justify_center()
                .rounded_md()
                .bg(bg);
            if active {
                box_ = box_.border_1().border_color(p.accent_line);
            }
            btn = btn.child(box_.child(icon(ic, icon_color, 17.)));

            if unread > 0 {
                btn = btn.child(
                    div()
                        .min_w(px(16.))
                        .h(px(16.))
                        .px(px(3.))
                        .rounded_full()
                        .bg(p.danger)
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_xs()
                        .text_color(Hsla::from(rgb(0xffffff)))
                        .child(unread.to_string()),
                );
            }
            nav.push(btn.into_any_element());
        }

        // 底部：主题切换 + 运行时在线情况
        let theme_icon = if cx.theme().is_dark() {
            IconName::Sun
        } else {
            IconName::Moon
        };
        let theme_btn = div()
            .id("rail-theme")
            .flex_shrink_0()
            .size(px(ui::ICON_BTN))
            .flex()
            .items_center()
            .justify_center()
            .rounded_md()
            .cursor_pointer()
            .hover(|s| s.bg(p.hover))
            .on_click(cx.listener(|this, _e, _w, cx| {
                crate::toggle_theme(cx);
                this.reload();
                cx.notify();
            }))
            .child(icon(theme_icon, p.text_3, 16.));

        let running = self.team.active_runs().map(|r| r.len()).unwrap_or(0);
        let status = div()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(4.))
            .pt(px(ui::SP_3))
            .child(
                div()
                    .size(px(7.))
                    .rounded_full()
                    .bg(if running > 0 { p.accent } else { p.ok }),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(p.text_3)
                    .child(running.to_string()),
            );

        div()
            .w(px(ui::RAIL_W))
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(ui::SP_2))
            .py(px(ui::SP_4))
            .bg(p.panel)
            .border_r_1()
            .border_color(p.line)
            .child(
                div()
                    .size(px(32.))
                    .rounded(px(9.))
                    .bg(p.accent)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_sm()
                    .font_weight(gpui_kit::FontWeight::BOLD)
                    .text_color(Hsla::from(rgb(0xffffff)))
                    .child("T"),
            )
            .child(div().h(px(ui::SP_2)))
            .children(nav)
            .child(div().flex_1())
            .child(theme_btn)
            .child(status)
            .into_any_element()
    }

    // ------------------------------------------------------------ 侧边栏

    fn render_sidebar(&self, p: &Palette, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        let title = self.view.label();

        let mut groups: Vec<gpui_kit::AnyElement> = Vec::new();
        match self.view {
            View::Board => {
                let mut saved_rows: Vec<gpui_kit::AnyElement> = Vec::new();
                for view in &self.builtin_views {
                    let preview = self.view_previews.get(view.id);
                    saved_rows.push(self.view_row(p, view.name, view.id, preview, cx));
                }
                for view in &self.saved_views {
                    let id = view.id.to_string();
                    let preview = self.view_previews.get(&id);
                    saved_rows.push(self.view_row(p, &view.name, &id, preview, cx));
                }
                saved_rows.push(
                    div()
                        .px(px(ui::SP_2))
                        .pt(px(ui::SP_1))
                        .child(
                            Button::new("btn-save-view-sidebar")
                                .compact()
                                .label("保存当前为视图")
                                .on_click(cx.listener(|this, _e, _w, cx| {
                                    this.open_save_view(cx);
                                })),
                        )
                        .into_any_element(),
                );
                groups.push(self.side_group(p, "视图", saved_rows, cx));

                let mut view_rows: Vec<gpui_kit::AnyElement> = Vec::new();
                view_rows.push(self.side_filter_row(p, "全部任务", false, "all", self.issues.len() as i64, cx));
                view_rows.push(self.side_filter_row(p, "待我确认", false, "pending", self.pending.len() as i64, cx));
                view_rows.push(self.side_filter_row(p, "指派给我", false, "mine", self.mine_count(), cx));
                let overdue = self
                    .issues
                    .iter()
                    .filter(|i| self.is_overdue(i))
                    .count() as i64;
                view_rows.push(self.side_filter_row(p, "逾期", false, "overdue", overdue, cx));
                let unassigned = self
                    .issues
                    .iter()
                    .filter(|i| i.assignee.is_none())
                    .count() as i64;
                view_rows.push(self.side_filter_row(
                    p,
                    "未指派",
                    false,
                    "unassigned",
                    unassigned,
                    cx,
                ));
                let unlabeled = self
                    .issues
                    .iter()
                    .filter(|i| i.labels.is_empty())
                    .count() as i64;
                view_rows.push(self.side_filter_row(
                    p,
                    "未加标签",
                    false,
                    "unlabeled",
                    unlabeled,
                    cx,
                ));
                let top_level = self
                    .issues
                    .iter()
                    .filter(|i| i.parent.is_none())
                    .count() as i64;
                view_rows.push(self.side_filter_row(
                    p,
                    "顶层任务",
                    false,
                    "unparented",
                    top_level,
                    cx,
                ));
                let unsquaded = self
                    .issues
                    .iter()
                    .filter(|i| i.squad_id.is_none())
                    .count() as i64;
                view_rows.push(self.side_filter_row(
                    p,
                    "未挂小队",
                    false,
                    "unsquaded",
                    unsquaded,
                    cx,
                ));
                let unprojected = self
                    .issues
                    .iter()
                    .filter(|i| i.project_id.is_none())
                    .count() as i64;
                view_rows.push(self.side_filter_row(
                    p,
                    "未归属项目",
                    false,
                    "unprojected",
                    unprojected,
                    cx,
                ));
                let blocked = self
                    .issues
                    .iter()
                    .filter(|i| !self.team.open_blockers(i.id).unwrap_or_default().is_empty())
                    .count() as i64;
                view_rows.push(self.side_filter_row(
                    p,
                    "被阻塞",
                    false,
                    "blocked",
                    blocked,
                    cx,
                ));
                let no_due = self.issues.iter().filter(|i| i.due_at.is_none()).count() as i64;
                view_rows.push(self.side_filter_row(
                    p,
                    "无截止日期",
                    false,
                    "no_due",
                    no_due,
                    cx,
                ));
                let no_estimate = self
                    .issues
                    .iter()
                    .filter(|i| i.estimate.is_none())
                    .count() as i64;
                view_rows.push(self.side_filter_row(
                    p,
                    "无预估点数",
                    false,
                    "no_estimate",
                    no_estimate,
                    cx,
                ));
                groups.push(self.side_group(p, "筛选", view_rows, cx));

                let mut sort_rows: Vec<gpui_kit::AnyElement> = Vec::new();
                let mut sort_choices: Vec<(String, teamai_store::IssueSort)> = vec![
                    ("看板顺序".into(), teamai_store::IssueSort::Board),
                    ("优先级".into(), teamai_store::IssueSort::Priority),
                    ("截止日期".into(), teamai_store::IssueSort::Due),
                    ("最近创建".into(), teamai_store::IssueSort::Created),
                    ("最近更新".into(), teamai_store::IssueSort::Updated),
                ];
                for prop in self
                    .properties
                    .iter()
                    .filter(|prop| !prop.archived && prop.property_type.is_sortable())
                {
                    sort_choices.push((
                        format!("属性：{}", prop.name),
                        teamai_store::IssueSort::Property(prop.id),
                    ));
                }
                for (label, sort) in sort_choices {
                    sort_rows.push(self.sort_row(p, &label, sort, cx));
                }
                groups.push(self.side_group(p, "排序", sort_rows, cx));

                let mut property_rows: Vec<gpui_kit::AnyElement> = Vec::new();
                for prop in self.properties.iter().filter(|prop| !prop.archived) {
                    match prop.property_type {
                        PropertyType::Select | PropertyType::MultiSelect => {
                            for option in &prop.config.options {
                                let count = self
                                    .issues
                                    .iter()
                                    .filter(|issue| {
                                        property_filter_matches(prop, issue, &option.id)
                                    })
                                    .count() as i64;
                                let key =
                                    format!("prop:{}:{}", prop.id, option.id);
                                let label = format!("{} · {}", prop.name, option.name);
                                property_rows.push(self.property_filter_row(
                                    p, &label, &key, count, cx,
                                ));
                            }
                        }
                        PropertyType::Checkbox => {
                            for (token, suffix) in [("true", "是"), ("false", "否")] {
                                let count = self
                                    .issues
                                    .iter()
                                    .filter(|issue| {
                                        property_filter_matches(prop, issue, token)
                                    })
                                    .count() as i64;
                                let key = format!("prop:{}:{}", prop.id, token);
                                let label = format!("{} · {}", prop.name, suffix);
                                property_rows.push(self.property_filter_row(
                                    p, &label, &key, count, cx,
                                ));
                            }
                        }
                        _ => {}
                    }
                }
                if !property_rows.is_empty() {
                    groups.push(self.side_group(p, "属性筛选", property_rows, cx));
                }

                let mut priority_rows: Vec<gpui_kit::AnyElement> = Vec::new();
                for priority in [
                    IssuePriority::Urgent,
                    IssuePriority::High,
                    IssuePriority::Medium,
                    IssuePriority::Low,
                    IssuePriority::None,
                ] {
                    let n = self
                        .issues
                        .iter()
                        .filter(|i| i.priority == priority)
                        .count() as i64;
                    priority_rows.push(self.side_filter_row(
                        p,
                        priority.label(),
                        false,
                        &format!("pr:{}", priority.as_str()),
                        n,
                        cx,
                    ));
                }
                groups.push(self.side_group(p, "优先级", priority_rows, cx));

                let mut state_rows: Vec<gpui_kit::AnyElement> = Vec::new();
                for state in &self.states {
                    let n = self
                        .issues
                        .iter()
                        .filter(|i| i.state_id == state.id)
                        .count() as i64;
                    state_rows.push(self.side_filter_row(
                        p,
                        &state.name,
                        false,
                        &format!("st:{}", state.id),
                        n,
                        cx,
                    ));
                }
                groups.push(self.side_group(p, "状态列", state_rows, cx));

                if !self.projects.is_empty() {
                    let mut project_rows: Vec<gpui_kit::AnyElement> = Vec::new();
                    for project in &self.projects {
                        let n = self
                            .issues
                            .iter()
                            .filter(|i| i.project_id == Some(project.id))
                            .count() as i64;
                        project_rows.push(self.side_filter_row(
                            p,
                            &format!("{} {}", project.key, project.name),
                            false,
                            &format!("pj:{}", project.id),
                            n,
                            cx,
                        ));
                    }
                    groups.push(self.side_group(p, "项目", project_rows, cx));
                }

                if !self.squads.is_empty() {
                    let mut squad_rows: Vec<gpui_kit::AnyElement> = Vec::new();
                    for s in &self.squads {
                        let n = self
                            .issues
                            .iter()
                            .filter(|i| i.squad_id == Some(s.id))
                            .count() as i64;
                        squad_rows.push(self.side_filter_row(
                            p,
                            &s.name,
                            false,
                            &format!("sq:{}", s.id),
                            n,
                            cx,
                        ));
                    }
                    groups.push(self.side_group(p, "小队", squad_rows, cx));
                }

                if !self.labels.is_empty() {
                    let mut label_rows: Vec<gpui_kit::AnyElement> = Vec::new();
                    for l in &self.labels {
                        let n = self
                            .issues
                            .iter()
                            .filter(|i| i.labels.contains(&l.id))
                            .count() as i64;
                        label_rows.push(self.side_filter_row(
                            p,
                            &l.name,
                            false,
                            &format!("lb:{}", l.id),
                            n,
                            cx,
                        ));
                    }
                    groups.push(self.side_group(p, "标签", label_rows, cx));
                }

                let members = self.team.members().unwrap_or_default();
                let mut rows: Vec<gpui_kit::AnyElement> = Vec::new();
                for m in &members {
                    let n = self.issues.iter().filter(|i| i.assignee == Some(m.id)).count() as i64;
                    let in_squads: Vec<String> = self
                        .squads
                        .iter()
                        .filter(|s| {
                            self.squad_members
                                .get(&s.id)
                                .map(|ids| ids.contains(&m.id))
                                .unwrap_or(false)
                        })
                        .map(|s| s.name.clone())
                        .collect();
                    let label = if in_squads.is_empty() {
                        m.name.clone()
                    } else {
                        format!("{}（{}）", m.name, in_squads.join("、"))
                    };
                    rows.push(self.side_filter_row(p, &label, false, &format!("as:{}", m.id), n, cx));
                }
                groups.push(self.side_group(p, "负责人", rows, cx));

                let mut creator_rows: Vec<gpui_kit::AnyElement> = Vec::new();
                for m in &members {
                    let n = self.issues.iter().filter(|i| i.creator == Some(m.id)).count() as i64;
                    creator_rows.push(self.side_filter_row(
                        p,
                        &m.name,
                        false,
                        &format!("cr:{}", m.id),
                        n,
                        cx,
                    ));
                }
                groups.push(self.side_group(p, "创建人", creator_rows, cx));

                let mut agent_rows: Vec<gpui_kit::AnyElement> = Vec::new();
                for a in &self.agents {
                    let n = self
                        .issues
                        .iter()
                        .filter(|i| {
                            i.assignee
                                .and_then(|m| self.agent_of_member(m))
                                .map(|aid| aid == a.id)
                                .unwrap_or(false)
                        })
                        .count() as i64;
                    agent_rows.push(self.side_filter_row(p, &a.name, true, &format!("ag:{}", a.id), n, cx));
                }
                groups.push(self.side_group(p, "智能体", agent_rows, cx));
            }
            View::Inbox => {
                let mut rows: Vec<gpui_kit::AnyElement> = Vec::new();
                rows.push(self.side_filter_row(p, "全部", false, "all", self.inbox.len() as i64, cx));
                let unread = self.inbox.iter().filter(|i| i.is_unread()).count() as i64;
                rows.push(self.side_filter_row(p, "未读", false, "unread", unread, cx));
                let overdue = self
                    .inbox
                    .iter()
                    .filter(|i| i.kind == teamai_core::collab::InboxKind::Overdue)
                    .count() as i64;
                rows.push(self.side_filter_row(
                    p,
                    "逾期",
                    false,
                    "inbox-overdue",
                    overdue,
                    cx,
                ));
                groups.push(self.side_group(p, "收件箱", rows, cx));

                let mut type_rows: Vec<gpui_kit::AnyElement> = Vec::new();
                for kind in teamai_core::collab::InboxKind::all() {
                    let n = self.inbox.iter().filter(|i| i.kind == kind).count() as i64;
                    type_rows.push(self.inbox_kind_row(p, kind, n, cx));
                }
                groups.push(self.side_group(p, "类型", type_rows, cx));
            }
            View::Chat => {
                let mut rows: Vec<gpui_kit::AnyElement> = Vec::new();
                for t in &self.threads {
                    let active = self.active_thread == Some(t.id);
                    let id = t.id;
                    rows.push(
                        div()
                            .id(ElementId::from(format!("thread-{}", id)))
                            .w_full()
                            .flex()
                            .items_center()
                            .gap(px(ui::SP_3))
                            .px(px(ui::SP_2))
                            .py(px(7.))
                            .rounded(px(ui::RADIUS - 4.))
                            .cursor_pointer()
                            .bg(if active { p.accent_soft } else { p.panel })
                            .on_click(cx.listener(move |this, _e, _w, cx| this.open_thread(id, cx)))
                            .child(icon(IconName::MessageSquare, if active { p.accent } else { p.text_3 }, 14.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_sm()
                                    .text_color(p.text)
                                    .child(format!(
                                        "{}{}",
                                        if t.is_direct() { "私聊 · " } else { "" },
                                        t.title
                                    )),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(p.text_3)
                                    .child(self.thread_count(id).to_string()),
                            )
                            .into_any_element(),
                    );
                }
                groups.push(self.side_group(p, "会话", rows, cx));
            }
            View::Search => {
                groups.push(self.side_group(
                    p,
                    "全局搜索",
                    vec![div()
                        .text_xs()
                        .text_color(p.text_3)
                        .child("在顶部输入关键词，搜索任务、评论、项目文档与聊天消息")
                        .into_any_element()],
                    cx,
                ));
            }
            View::Agents => {
                let mut rows: Vec<gpui_kit::AnyElement> = Vec::new();
                for a in &self.agents {
                    rows.push(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .gap(px(ui::SP_3))
                            .px(px(ui::SP_2))
                            .py(px(7.))
                            .child(avatar(&a.name, true, p))
                            .child(div().flex_1().text_sm().text_color(p.text_2).child(a.name.clone()))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(p.text_3)
                                    .child(format!("{}/{}", self.agent_active(a.id), a.max_concurrency)),
                            )
                            .into_any_element(),
                    );
                }
                groups.push(self.side_group(p, "智能体", rows, cx));
            }
            View::Settings => {
                let mut rows: Vec<gpui_kit::AnyElement> = Vec::new();
                for tab in SettingsTab::all() {
                    let active = self.settings_tab == tab;
                    let tab = *&tab;
                    rows.push(
                        div()
                            .id(ElementId::from(format!("settings-tab-{}", tab.label())))
                            .w_full()
                            .flex()
                            .items_center()
                            .gap(px(ui::SP_2))
                            .px(px(ui::SP_2))
                            .py(px(7.))
                            .rounded(px(ui::RADIUS - 4.))
                            .cursor_pointer()
                            .bg(if active { p.accent_soft } else { p.panel })
                            .hover(|s| s.bg(if active { p.accent_soft } else { p.hover }))
                            .on_click(cx.listener(move |this, _e, _w, cx| {
                                this.settings_tab = tab;
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .flex_1()
                                    .text_sm()
                                    .text_color(if active { p.accent } else { p.text_2 })
                                    .child(tab.label()),
                            )
                            .into_any_element(),
                    );
                }
                groups.push(self.side_group(p, "分区", rows, cx));
            }
        }

        div()
            .w(px(ui::SIDEBAR_W))
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .bg(p.panel)
            .border_r_1()
            .border_color(p.line)
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .px(px(ui::SP_4))
                    .py(px(ui::SP_4))
                    .child(div().text_sm().font_weight(gpui_kit::FontWeight::SEMIBOLD).child(title)),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .flex()
                    .flex_col()
                    .px(px(ui::SP_3))
                    .pb(px(ui::SP_4))
                    .children(groups),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(ui::SP_2))
                    .px(px(ui::SP_4))
                    .py(px(ui::SP_3))
                    .border_t_1()
                    .border_color(p.line)
                    .child(icon(IconName::GitBranch, p.text_3, 13.))
                    .child(
                        div()
                            .text_xs()
                            .text_color(p.text_3)
                            .child(format!("{} · main", self.team.workspace().slug)),
                    ),
            )
            .into_any_element()
    }

    /// 侧边栏里的一组：标题 + 若干行。
    fn side_group(
        &self,
        p: &Palette,
        title: &str,
        rows: Vec<gpui_kit::AnyElement>,
        _cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        div()
            .flex()
            .flex_col()
            .mb(px(ui::SP_5))
            .child(
                div()
                    .flex()
                    .items_center()
                    .px(px(ui::SP_2))
                    .pb(px(ui::SP_2))
                    .text_xs()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .text_color(p.text_3)
                    .child(title.to_string()),
            )
            .children(rows)
            .into_any_element()
    }

    /// 可勾选的筛选行。
    fn view_row(
        &self,
        p: &Palette,
        name: &str,
        id: &str,
        preview: Option<&ViewPreview>,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let on = self.active_view_id.as_deref() == Some(id);
        let id_owned = id.to_string();
        let total = preview.map(|preview| preview.total).unwrap_or(0);
        let preview_text = preview
            .and_then(|preview| preview.titles.first())
            .cloned()
            .unwrap_or_else(|| "（没有匹配任务）".to_string());
        div()
            .id(ElementId::from(format!("view-{id}")))
            .w_full()
            .flex()
            .flex_col()
            .gap(px(2.))
            .px(px(ui::SP_2))
            .py(px(6.))
            .rounded(px(ui::RADIUS - 4.))
            .bg(if on { p.accent_soft } else { p.panel })
            .cursor_pointer()
            .hover(|s| s.bg(p.hover))
            .on_click(cx.listener(move |this, _e, _w, cx| {
                this.apply_view(&id_owned, cx);
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(ui::SP_2))
                    .child(icon(
                        IconName::LayoutDashboard,
                        if on { p.accent } else { p.text_3 },
                        13.,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .text_sm()
                            .text_color(if on { p.accent } else { p.text })
                            .child(name.to_string()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(p.text_3)
                            .child(total.to_string()),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(p.text_3)
                    .child(preview_text),
            )
            .into_any_element()
    }

    /// 可勾选的筛选行。
    fn side_filter_row(
        &self,
        p: &Palette,
        name: &str,
        bot: bool,
        key: &str,
        count: i64,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let on = self.filters.contains(key);
        let key = key.to_string();
        div()
            .id(ElementId::from(format!("filter-{key}")))
            .w_full()
            .flex()
            .items_center()
            .gap(px(ui::SP_2))
            .px(px(ui::SP_2))
            .py(px(7.))
            .rounded(px(ui::RADIUS - 4.))
            .cursor_pointer()
            .hover(|s| s.bg(p.hover))
            .on_click(cx.listener(move |this, _e, _w, cx| {
                this.toggle_filter(&key);
                cx.notify();
            }))
            .child(
                div()
                    .w(px(14.))
                    .flex()
                    .items_center()
                    .child(icon(IconName::Check, p.accent, 13.))
                    .opacity(if on { 1.0 } else { 0.0 }),
            )
            .child(avatar(name, bot, p))
            .child(div().flex_1().text_sm().text_color(p.text_2).child(name.to_string()))
            .child(
                div()
                    .text_xs()
                    .text_color(if on { p.accent } else { p.text_3 })
                    .child(count.to_string()),
            )
            .into_any_element()
    }

    fn sort_row(
        &self,
        p: &Palette,
        label: &str,
        sort: teamai_store::IssueSort,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let on = self.issue_sort == sort;
        let sort_key = match sort {
            teamai_store::IssueSort::Property(id) => format!("property-{}", id),
            other => other.as_str().to_string(),
        };
        div()
            .id(ElementId::from(format!("sort-{}", sort_key)))
            .w_full()
            .flex()
            .items_center()
            .gap(px(ui::SP_2))
            .px(px(ui::SP_2))
            .py(px(7.))
            .rounded(px(ui::RADIUS - 4.))
            .cursor_pointer()
            .hover(|s| s.bg(p.hover))
            .on_click(cx.listener(move |this, _e, _w, cx| {
                this.issue_sort = sort;
                cx.notify();
            }))
            .child(
                div()
                    .w(px(14.))
                    .flex()
                    .items_center()
                    .child(icon(IconName::Check, p.accent, 13.))
                    .opacity(if on { 1.0 } else { 0.0 }),
            )
            .child(
                div()
                    .flex_1()
                    .text_sm()
                    .text_color(if on { p.accent } else { p.text_2 })
                    .child(label.to_string()),
            )
            .into_any_element()
    }

    fn property_filter_row(
        &self,
        p: &Palette,
        label: &str,
        key: &str,
        count: i64,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let on = self.filters.contains(key);
        let key = key.to_string();
        div()
            .id(ElementId::from(format!("filter-{key}")))
            .w_full()
            .flex()
            .items_center()
            .gap(px(ui::SP_2))
            .px(px(ui::SP_2))
            .py(px(7.))
            .rounded(px(ui::RADIUS - 4.))
            .cursor_pointer()
            .hover(|s| s.bg(p.hover))
            .on_click(cx.listener(move |this, _e, _w, cx| {
                this.toggle_filter(&key);
                cx.notify();
            }))
            .child(
                div()
                    .w(px(14.))
                    .flex()
                    .items_center()
                    .child(icon(IconName::Check, p.accent, 13.))
                    .opacity(if on { 1.0 } else { 0.0 }),
            )
            .child(
                div()
                    .flex_1()
                    .text_sm()
                    .text_color(p.text_2)
                    .child(label.to_string()),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(if on { p.accent } else { p.text_3 })
                    .child(count.to_string()),
            )
            .into_any_element()
    }

    fn inbox_kind_row(
        &self,
        p: &Palette,
        kind: teamai_core::collab::InboxKind,
        count: i64,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let key = format!("inbox-kind:{}", kind.as_str());
        let on = self.filters.contains(&key);
        div()
            .id(ElementId::from(format!("filter-{}", key)))
            .w_full()
            .flex()
            .items_center()
            .gap(px(ui::SP_2))
            .px(px(ui::SP_2))
            .py(px(7.))
            .rounded(px(ui::RADIUS - 4.))
            .cursor_pointer()
            .hover(|s| s.bg(p.hover))
            .on_click(cx.listener(move |this, _e, _w, cx| {
                this.toggle_inbox_kind_filter(kind, cx);
            }))
            .child(
                div()
                    .w(px(14.))
                    .flex()
                    .items_center()
                    .child(icon(IconName::Check, p.accent, 13.))
                    .opacity(if on { 1.0 } else { 0.0 }),
            )
            .child(
                div()
                    .flex_1()
                    .text_sm()
                    .text_color(p.text_2)
                    .child(kind.label().to_string()),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(if on { p.accent } else { p.text_3 })
                    .child(count.to_string()),
            )
            .into_any_element()
    }

    // ------------------------------------------------------------ 顶栏

    fn render_topbar(&mut self, p: &Palette, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        let title = self.view.label();
        let sub = match self.view {
            View::Board => format!("{} 个任务", self.issues.len()),
            View::Inbox => format!("未读 {}", self.unread),
            View::Chat => "与团队和智能体的对话".to_string(),
            View::Search => "任务、评论、项目文档与聊天消息".to_string(),
            View::Agents => format!("{} 个智能体", self.agents.len()),
            View::Settings => "工作区、运行时与偏好".to_string(),
        };

        let mut left = div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(ui::SP_4))
            .child(
                div()
                    .text_sm()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .child(title.to_string()),
            )
            .child(div().text_xs().text_color(p.text_3).child(sub));

        if self.view == View::Board {
            if let Some(state) = self.search_box.clone() {
                left = left.child(
                    div()
                        .w(px(260.))
                        .h(px(ui::INPUT_H))
                        .flex()
                        .items_center()
                        .gap(px(ui::SP_2))
                        .px(px(ui::SP_3))
                        .rounded(px(6.))
                        .bg(p.panel)
                        .border_1()
                        .border_color(p.line)
                        .child(icon(IconName::Search, p.text_3, 14.))
                        .child(TextInput::new(&state).w_full()),
                );
            }
        }
        if self.view == View::Search {
            if let Some(state) = self.global_search_box.clone() {
                left = left.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(ui::SP_2))
                        .child(
                            div()
                                .w(px(360.))
                                .h(px(ui::INPUT_H))
                                .flex()
                                .items_center()
                                .gap(px(ui::SP_2))
                                .px(px(ui::SP_3))
                                .rounded(px(6.))
                                .bg(p.panel)
                                .border_1()
                                .border_color(p.line)
                                .child(icon(IconName::Search, p.text_3, 14.))
                                .child(TextInput::new(&state).w_full()),
                        )
                        .child(
                            Button::new("btn-global-search")
                                .primary()
                                .label("搜索")
                                .on_click(cx.listener(|this, _e, _w, cx| {
                                    this.run_global_search(cx);
                                })),
                ),
            );
        }
        }

        let mut right = div().flex_shrink_0().flex().items_center().gap(px(ui::SP_3));

        if self.view == View::Board {
            if !self.batch_selected.is_empty() {
                right = right
                    .child(
                        div()
                            .text_xs()
                            .text_color(p.accent)
                            .child(format!("已选 {} 个", self.batch_selected.len())),
                    )
                    .child(
                        Button::new("btn-batch-edit")
                            .compact()
                            .primary()
                            .label("批量编辑")
                            .on_click(cx.listener(|this, _e, _w, cx| {
                                this.open_batch_edit(cx);
                            })),
                    )
                    .child(
                        Button::new("btn-batch-clear")
                            .compact()
                            .label("清空选择")
                            .on_click(cx.listener(|this, _e, _w, cx| {
                                this.batch_selected.clear();
                                cx.notify();
                            })),
                    );
            }
            if let Some(batch) = self.last_batch.clone() {
                right = right.child(
                    Button::new("btn-batch-undo")
                        .compact()
                        .label(format!("撤销批量（{}）", batch.issue_count))
                        .on_click(cx.listener(|this, _e, _w, cx| {
                            this.undo_last_batch();
                            cx.notify();
                        })),
                );
            }
            let mut layouts = div().flex().items_center().gap(px(ui::SP_1));
            for layout in IssueLayout::all() {
                let mut button = Button::new(ElementId::from(format!(
                    "layout-{}",
                    layout.as_str()
                )))
                .compact()
                .label(layout.label());
                if self.issue_layout == layout {
                    button = button.primary();
                }
                layouts = layouts.child(button.on_click(cx.listener(
                    move |this, _e, _w, cx| {
                        this.issue_layout = layout;
                        cx.notify();
                    },
                )));
            }
            right = right
                .child(layouts)
                .child(
                    Button::new("btn-save-view")
                        .compact()
                        .label("保存视图")
                        .on_click(cx.listener(|this, _e, _w, cx| {
                            this.open_save_view(cx);
                        })),
                );
            right = right.child(
                Button::new("btn-filter")
                    .label("筛选")
                    .on_click(cx.listener(|this, _e, _w, cx| {
                        this.filters.clear();
                        this.view_issue_ids = None;
                        this.active_view_id = None;
                        this.batch_selected.clear();
                        cx.notify();
                    })),
            );
        }
        right = right
            .child(
                Button::new("btn-shortcuts")
                    .compact()
                    .label("快捷键")
                    .on_click(cx.listener(|this, _e, _w, cx| {
                        this.shortcuts_open = true;
                        cx.notify();
                    })),
            )
            .child(
                Button::new("btn-new-issue")
                    .primary()
                    .label("新建任务")
                    .on_click(cx.listener(|this, _e, _w, cx| this.open_compose(cx))),
            );

        div()
            .flex_shrink_0()
            .h(px(ui::TOPBAR_H))
            .flex()
            .items_center()
            .gap(px(ui::SP_4))
            .px(px(ui::SP_5))
            .border_b_1()
            .border_color(p.line)
            .bg(p.bg)
            .child(left)
            .child(div().flex_1())
            .child(right)
            .into_any_element()
    }

    // ------------------------------------------------------------ 看板

    pub(crate) fn board_items(
        &self,
        state_id: teamai_core::ids::StateId,
        cx: &mut Context<Self>,
    ) -> Vec<Issue> {
        let mut items: Vec<Issue> = self
            .issues
            .iter()
            .filter(|i| i.state_id == state_id)
            .filter(|i| self.is_visible(i, cx))
            .cloned()
            .collect();
        match self.issue_sort {
            teamai_store::IssueSort::Board => {}
            teamai_store::IssueSort::Priority => items.sort_by(|a, b| {
                let rank = |p: IssuePriority| match p {
                    IssuePriority::Urgent => 0,
                    IssuePriority::High => 1,
                    IssuePriority::Medium => 2,
                    IssuePriority::Low => 3,
                    IssuePriority::None => 4,
                };
                rank(a.priority)
                    .cmp(&rank(b.priority))
                    .then_with(|| {
                        a.position
                            .partial_cmp(&b.position)
                            .unwrap_or(std::cmp::Ordering::Equal)
                    })
                    .then_with(|| a.number.cmp(&b.number))
            }),
            teamai_store::IssueSort::Due => items.sort_by(|a, b| {
                (a.due_at.is_none(), a.due_at.unwrap_or(i64::MAX))
                    .cmp(&(b.due_at.is_none(), b.due_at.unwrap_or(i64::MAX)))
                    .then_with(|| {
                        a.position
                            .partial_cmp(&b.position)
                            .unwrap_or(std::cmp::Ordering::Equal)
                    })
                    .then_with(|| a.number.cmp(&b.number))
            }),
            teamai_store::IssueSort::Created => items.sort_by(|a, b| {
                b.created_at
                    .cmp(&a.created_at)
                    .then_with(|| b.number.cmp(&a.number))
            }),
            teamai_store::IssueSort::Updated => items.sort_by(|a, b| {
                b.updated_at
                    .cmp(&a.updated_at)
                    .then_with(|| b.number.cmp(&a.number))
            }),
            teamai_store::IssueSort::Property(prop_id) => {
                if let Some(prop) = self.properties.iter().find(|prop| prop.id == prop_id) {
                    match prop.property_type {
                        PropertyType::Number => items.sort_by(|a, b| {
                            let left = a
                                .properties
                                .get(&prop_id)
                                .and_then(serde_json::Value::as_f64);
                            let right = b
                                .properties
                                .get(&prop_id)
                                .and_then(serde_json::Value::as_f64);
                            match (left, right) {
                                (Some(x), Some(y)) => x
                                    .partial_cmp(&y)
                                    .unwrap_or(std::cmp::Ordering::Equal),
                                (Some(_), None) => std::cmp::Ordering::Less,
                                (None, Some(_)) => std::cmp::Ordering::Greater,
                                (None, None) => std::cmp::Ordering::Equal,
                            }
                        }),
                        PropertyType::Select => items.sort_by(|a, b| {
                            let rank = |issue: &Issue| {
                                issue
                                    .properties
                                    .get(&prop_id)
                                    .and_then(serde_json::Value::as_str)
                                    .and_then(|id| prop.config.option_index(id))
                            };
                            match (rank(a), rank(b)) {
                                (Some(x), Some(y)) => x.cmp(&y),
                                (Some(_), None) => std::cmp::Ordering::Less,
                                (None, Some(_)) => std::cmp::Ordering::Greater,
                                (None, None) => std::cmp::Ordering::Equal,
                            }
                        }),
                        PropertyType::Date | PropertyType::Text | PropertyType::Url => {
                            items.sort_by(|a, b| {
                                let left = a
                                    .properties
                                    .get(&prop_id)
                                    .and_then(serde_json::Value::as_str);
                                let right = b
                                    .properties
                                    .get(&prop_id)
                                    .and_then(serde_json::Value::as_str);
                                match (left, right) {
                                    (Some(x), Some(y)) => x.cmp(y),
                                    (Some(_), None) => std::cmp::Ordering::Less,
                                    (None, Some(_)) => std::cmp::Ordering::Greater,
                                    (None, None) => std::cmp::Ordering::Equal,
                                }
                            });
                        }
                        _ => {}
                    }
                }
            }
        }
        if self.issue_sort_desc {
            items.reverse();
        }
        items
    }

    fn render_issue_layout(&mut self, p: &Palette, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        match self.issue_layout {
            IssueLayout::Board => self.render_board(p, cx),
            IssueLayout::List => self.render_list(p, cx),
            IssueLayout::Table => self.render_table(p, cx),
            IssueLayout::Gantt => self.render_gantt(p, cx),
            IssueLayout::Swimlane => self.render_swimlane(p, cx),
        }
    }

    /// 非看板布局共用：过滤 + 排序。
    fn sorted_visible_issues(&self, cx: &mut Context<Self>) -> Vec<Issue> {
        let mut items: Vec<Issue> = self
            .issues
            .iter()
            .filter(|issue| self.is_visible(issue, cx))
            .cloned()
            .collect();
        self.sort_layout_items(&mut items);
        items
    }

    fn sort_layout_items(&self, items: &mut Vec<Issue>) {
        match self.issue_sort {
            teamai_store::IssueSort::Board => {}
            teamai_store::IssueSort::Priority => items.sort_by(|a, b| {
                let rank = |p: IssuePriority| match p {
                    IssuePriority::Urgent => 0,
                    IssuePriority::High => 1,
                    IssuePriority::Medium => 2,
                    IssuePriority::Low => 3,
                    IssuePriority::None => 4,
                };
                rank(a.priority)
                    .cmp(&rank(b.priority))
                    .then_with(|| {
                        a.position
                            .partial_cmp(&b.position)
                            .unwrap_or(std::cmp::Ordering::Equal)
                    })
                    .then_with(|| a.number.cmp(&b.number))
            }),
            teamai_store::IssueSort::Due => items.sort_by(|a, b| {
                (a.due_at.is_none(), a.due_at.unwrap_or(i64::MAX))
                    .cmp(&(b.due_at.is_none(), b.due_at.unwrap_or(i64::MAX)))
                    .then_with(|| {
                        a.position
                            .partial_cmp(&b.position)
                            .unwrap_or(std::cmp::Ordering::Equal)
                    })
                    .then_with(|| a.number.cmp(&b.number))
            }),
            teamai_store::IssueSort::Created => items.sort_by(|a, b| {
                b.created_at
                    .cmp(&a.created_at)
                    .then_with(|| b.number.cmp(&a.number))
            }),
            teamai_store::IssueSort::Updated => items.sort_by(|a, b| {
                b.updated_at
                    .cmp(&a.updated_at)
                    .then_with(|| b.number.cmp(&a.number))
            }),
            teamai_store::IssueSort::Property(prop_id) => {
                if let Some(prop) = self.properties.iter().find(|prop| prop.id == prop_id) {
                    match prop.property_type {
                        PropertyType::Number => items.sort_by(|a, b| {
                            let left = a
                                .properties
                                .get(&prop_id)
                                .and_then(serde_json::Value::as_f64);
                            let right = b
                                .properties
                                .get(&prop_id)
                                .and_then(serde_json::Value::as_f64);
                            match (left, right) {
                                (Some(x), Some(y)) => x
                                    .partial_cmp(&y)
                                    .unwrap_or(std::cmp::Ordering::Equal),
                                (Some(_), None) => std::cmp::Ordering::Less,
                                (None, Some(_)) => std::cmp::Ordering::Greater,
                                (None, None) => std::cmp::Ordering::Equal,
                            }
                        }),
                        PropertyType::Select => items.sort_by(|a, b| {
                            let rank = |issue: &Issue| {
                                issue
                                    .properties
                                    .get(&prop_id)
                                    .and_then(serde_json::Value::as_str)
                                    .and_then(|id| prop.config.option_index(id))
                            };
                            match (rank(a), rank(b)) {
                                (Some(x), Some(y)) => x.cmp(&y),
                                (Some(_), None) => std::cmp::Ordering::Less,
                                (None, Some(_)) => std::cmp::Ordering::Greater,
                                (None, None) => std::cmp::Ordering::Equal,
                            }
                        }),
                        PropertyType::Date | PropertyType::Text | PropertyType::Url => {
                            items.sort_by(|a, b| {
                                let left = a
                                    .properties
                                    .get(&prop_id)
                                    .and_then(serde_json::Value::as_str);
                                let right = b
                                    .properties
                                    .get(&prop_id)
                                    .and_then(serde_json::Value::as_str);
                                match (left, right) {
                                    (Some(x), Some(y)) => x.cmp(y),
                                    (Some(_), None) => std::cmp::Ordering::Less,
                                    (None, Some(_)) => std::cmp::Ordering::Greater,
                                    (None, None) => std::cmp::Ordering::Equal,
                                }
                            });
                        }
                        _ => {}
                    }
                }
            }
        }
        if self.issue_sort_desc {
            items.reverse();
        }
    }

    fn grouped_issues(&self, items: Vec<Issue>, grouping: &str) -> Vec<(String, Vec<Issue>)> {
        let grouping = grouping.trim().to_ascii_lowercase();
        let mut groups: Vec<(String, Vec<Issue>)> = Vec::new();
        if matches!(grouping.as_str(), "status" | "state" | "") {
            for state in &self.states {
                let group: Vec<Issue> = items
                    .iter()
                    .filter(|issue| issue.state_id == state.id)
                    .cloned()
                    .collect();
                if !group.is_empty() {
                    groups.push((state.name.clone(), group));
                }
            }
            let unknown: Vec<Issue> = items
                .iter()
                .filter(|issue| self.states.iter().all(|state| state.id != issue.state_id))
                .cloned()
                .collect();
            if !unknown.is_empty() {
                groups.push(("未知状态".to_string(), unknown));
            }
            return groups;
        }
        if grouping == "priority" {
            for priority in [
                IssuePriority::Urgent,
                IssuePriority::High,
                IssuePriority::Medium,
                IssuePriority::Low,
                IssuePriority::None,
            ] {
                let group: Vec<Issue> = items
                    .iter()
                    .filter(|issue| issue.priority == priority)
                    .cloned()
                    .collect();
                if !group.is_empty() {
                    groups.push((priority.label().to_string(), group));
                }
            }
            return groups;
        }
        for issue in items {
            let label = match grouping.as_str() {
                "assignee" => self
                    .assignee_name(&issue)
                    .unwrap_or_else(|| "未指派".to_string()),
                "project" => issue
                    .project_id
                    .and_then(|id| self.projects.iter().find(|project| project.id == id))
                    .map(|project| format!("{} {}", project.key, project.name))
                    .unwrap_or_else(|| "未归属项目".to_string()),
                _ => self
                    .state_of(issue.state_id)
                    .map(|state| state.name.clone())
                    .unwrap_or_else(|| "未知状态".to_string()),
            };
            if let Some((_, group)) = groups.iter_mut().find(|(name, _)| *name == label) {
                group.push(issue);
            } else {
                groups.push((label, vec![issue]));
            }
        }
        groups
    }

    fn layout_empty(&self, p: &Palette, text: &str) -> gpui_kit::AnyElement {
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .items_center()
            .justify_center()
            .text_sm()
            .text_color(p.text_3)
            .child(text.to_string())
            .into_any_element()
    }

    fn batch_checkbox(
        &self,
        p: &Palette,
        id: IssueId,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let checked = self.batch_selected.contains(&id);
        let mut box_ = div()
            .id(ElementId::from(format!("batch-check-{id}")))
            .size(px(16.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.))
            .border_1()
            .border_color(if checked { p.accent } else { p.line })
            .bg(if checked { p.accent } else { p.panel })
            .cursor_pointer()
            .on_click(cx.listener(move |this, _e, _w, cx| {
                this.toggle_batch_select(id);
                cx.notify();
            }));
        if checked {
            box_ = box_.child(icon(
                IconName::Check,
                Hsla::from(rgb(0xffffff)),
                12.,
            ));
        }
        box_.into_any_element()
    }

    fn issue_list_row(
        &self,
        p: &Palette,
        issue: &Issue,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let id = issue.id;
        let selected = self.selected == Some(id);
        let batch_checked = self.batch_selected.contains(&id);
        let key = self.issue_key(issue);
        let (prio_c, prio_t) = prio_color(issue.priority, p);
        let state = self.state_of(issue.state_id);
        let state_name = state.map(|s| s.name.clone()).unwrap_or_default();
        let state_c = state.map(|s| state_color(s, p)).unwrap_or(p.neutral);
        let assignee = self
            .assignee_name(issue)
            .unwrap_or_else(|| "未指派".to_string());
        let due = due_badge_text(issue, &self.states, teamai_core::time::now_ms())
            .map(|(text, _)| text)
            .unwrap_or_default();
        div()
            .id(ElementId::from(format!("row-{}", id)))
            .w_full()
            .flex()
            .items_center()
            .gap(px(ui::SP_3))
            .px(px(ui::PAD_ROW_X))
            .py(px(ui::SP_3))
            .rounded(px(ui::RADIUS))
            .border_1()
            .border_color(if selected || batch_checked { p.accent_line } else { p.line_soft })
            .bg(if selected || batch_checked { p.accent_soft } else { p.panel_2 })
            .cursor_pointer()
            .hover(|s| s.border_color(p.line))
            .on_click(cx.listener(move |this, _e, _w, cx| {
                this.select(id);
                cx.notify();
            }))
            .child(self.batch_checkbox(p, id, cx))
            .child(
                div()
                    .w(px(82.))
                    .text_xs()
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_color(p.text_3)
                    .child(key),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_sm()
                    .text_color(p.text)
                    .child(issue.title.clone()),
            )
            .child(chip(&state_name, state_c, None, p))
            .child(chip(prio_t, prio_c, None, p))
            .child(
                div()
                    .w(px(96.))
                    .text_xs()
                    .text_color(p.text_3)
                    .child(assignee),
            )
            .child(
                div()
                    .w(px(92.))
                    .text_xs()
                    .text_color(p.text_3)
                    .child(due),
            )
            .into_any_element()
    }

    fn render_list(&mut self, p: &Palette, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        let items = self.sorted_visible_issues(cx);
        if items.is_empty() {
            return self.layout_empty(p, "没有匹配的任务");
        }
        let grouping = self
            .view_grouping
            .clone()
            .unwrap_or_else(|| "status".to_string());
        let groups = self.grouped_issues(items, &grouping);
        let mut sections: Vec<gpui_kit::AnyElement> = Vec::new();
        for (label, group) in groups {
            let rows: Vec<gpui_kit::AnyElement> = group
                .iter()
                .map(|issue| self.issue_list_row(p, issue, cx))
                .collect();
            sections.push(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(ui::SP_2))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(ui::SP_2))
                            .px(px(ui::SP_2))
                            .text_xs()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .text_color(p.text_3)
                            .child(label)
                            .child(div().text_color(p.text_3).child(group.len().to_string())),
                    )
                    .children(rows)
                    .into_any_element(),
            );
        }
        div()
            .flex_1()
            .min_h_0()
            .overflow_y_scrollbar()
            .flex()
            .flex_col()
            .gap(px(ui::SP_5))
            .p(px(ui::SP_5))
            .children(sections)
            .into_any_element()
    }

    fn render_table(&mut self, p: &Palette, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        let items = self.sorted_visible_issues(cx);
        if items.is_empty() {
            return self.layout_empty(p, "没有匹配的任务");
        }
        let header = div()
            .flex()
            .items_center()
            .gap(px(ui::SP_3))
            .px(px(ui::PAD_ROW_X))
            .py(px(ui::SP_2))
            .border_b_1()
            .border_color(p.line)
            .text_xs()
            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
            .text_color(p.text_3)
            .child(div().w(px(16.)))
            .child(div().w(px(82.)).child("编号"))
            .child(div().flex_1().child("标题"))
            .child(div().w(px(90.)).child("状态"))
            .child(div().w(px(54.)).child("优先级"))
            .child(div().w(px(96.)).child("负责人"))
            .child(div().w(px(92.)).child("截止"));
        let rows: Vec<gpui_kit::AnyElement> = items
            .iter()
            .map(|issue| self.table_row(p, issue, cx))
            .collect();
        div()
            .flex_1()
            .min_h_0()
            .overflow_y_scrollbar()
            .flex()
            .flex_col()
            .child(header)
            .children(rows)
            .into_any_element()
    }

    fn table_row(
        &self,
        p: &Palette,
        issue: &Issue,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let id = issue.id;
        let selected = self.selected == Some(id);
        let batch_checked = self.batch_selected.contains(&id);
        let key = self.issue_key(issue);
        let state = self.state_of(issue.state_id);
        let state_name = state.map(|s| s.name.clone()).unwrap_or_default();
        let state_c = state.map(|s| state_color(s, p)).unwrap_or(p.neutral);
        let (prio_c, prio_t) = prio_color(issue.priority, p);
        let assignee = self
            .assignee_name(issue)
            .unwrap_or_else(|| "未指派".to_string());
        let due = due_badge_text(issue, &self.states, teamai_core::time::now_ms())
            .map(|(text, _)| text)
            .unwrap_or_default();
        div()
            .id(ElementId::from(format!("table-{}", id)))
            .w_full()
            .flex()
            .items_center()
            .gap(px(ui::SP_3))
            .px(px(ui::PAD_ROW_X))
            .py(px(ui::SP_2))
            .border_b_1()
            .border_color(p.line_soft)
            .bg(if selected || batch_checked { p.accent_soft } else { p.panel })
            .cursor_pointer()
            .hover(|s| s.bg(p.hover))
            .on_click(cx.listener(move |this, _e, _w, cx| {
                this.select(id);
                cx.notify();
            }))
            .child(self.batch_checkbox(p, id, cx))
            .child(
                div()
                    .w(px(82.))
                    .text_xs()
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_color(p.text_3)
                    .child(key),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_sm()
                    .text_color(p.text)
                    .child(issue.title.clone()),
            )
            .child(
                div()
                    .w(px(90.))
                    .child(chip(&state_name, state_c, None, p)),
            )
            .child(
                div()
                    .w(px(54.))
                    .text_xs()
                    .text_color(prio_c)
                    .child(prio_t.to_string()),
            )
            .child(
                div()
                    .w(px(96.))
                    .text_xs()
                    .text_color(p.text_3)
                    .child(assignee),
            )
            .child(
                div()
                    .w(px(92.))
                    .text_xs()
                    .text_color(p.text_3)
                    .child(due),
            )
            .into_any_element()
    }

    fn render_gantt(&mut self, p: &Palette, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        let mut items = self.sorted_visible_issues(cx);
        items.sort_by(|a, b| {
            (a.due_at.is_none(), a.due_at.unwrap_or(i64::MAX))
                .cmp(&(b.due_at.is_none(), b.due_at.unwrap_or(i64::MAX)))
                .then_with(|| a.created_at.cmp(&b.created_at))
        });
        if items.is_empty() {
            return self.layout_empty(p, "没有匹配的任务");
        }
        const DAY: i64 = 86_400_000;
        const TRACK: f32 = 620.0;
        let start_of = |issue: &Issue| issue.created_at.min(issue.due_at.unwrap_or(issue.created_at));
        let end_of = |issue: &Issue| {
            issue
                .due_at
                .unwrap_or(issue.created_at + DAY)
                .max(issue.created_at + DAY)
        };
        let min_start = items.iter().map(start_of).min().unwrap_or(0);
        let max_end = items.iter().map(end_of).max().unwrap_or(DAY);
        let span = (max_end - min_start).max(DAY);
        let build_row = |issue: &Issue| {
            let id = issue.id;
            let selected = self.selected == Some(id);
            let key = self.issue_key(issue);
            let state = self.state_of(issue.state_id);
            let color = state.map(|s| state_color(s, p)).unwrap_or(p.neutral);
            let left = (((start_of(issue) - min_start) as f64 / span as f64) * TRACK as f64)
                .clamp(0.0, TRACK as f64) as f32;
            let width = ((((end_of(issue) - start_of(issue)) as f64 / span as f64)
                * TRACK as f64)
                .clamp(8.0, TRACK as f64)) as f32;
            let due = issue
                .due_at
                .map(teamai_core::time::format_date)
                .unwrap_or_else(|| "无截止".to_string());
            div()
                .id(ElementId::from(format!("gantt-{}", id)))
                .w_full()
                .flex()
                .items_center()
                .gap(px(ui::SP_4))
                .px(px(ui::SP_3))
                .py(px(6.))
                .rounded(px(ui::RADIUS))
                .bg(if selected { p.accent_soft } else { p.panel })
                .cursor_pointer()
                .hover(|s| s.bg(p.hover))
                .on_click(cx.listener(move |this, _e, _w, cx| {
                    this.select(id);
                    cx.notify();
                }))
                .child(
                    div()
                        .w(px(230.))
                        .flex_shrink_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .text_xs()
                                .font_family(cx.theme().mono_font_family.clone())
                                .text_color(p.text_3)
                                .child(key),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(p.text)
                                .child(issue.title.clone()),
                        ),
                )
                .child(
                    div()
                        .w(px(TRACK))
                        .h(px(18.))
                        .flex()
                        .items_center()
                        .child(
                            div()
                                .ml(px(left))
                                .w(px(width))
                                .h(px(10.))
                                .rounded(px(3.))
                                .bg(color),
                        ),
                )
                .child(
                    div()
                        .w(px(84.))
                        .text_xs()
                        .text_color(p.text_3)
                        .child(due),
                )
                .into_any_element()
        };
        let rows: Vec<gpui_kit::AnyElement> = items.iter().map(build_row).collect();
        div()
            .flex_1()
            .min_h_0()
            .overflow_y_scrollbar()
            .flex()
            .flex_col()
            .gap(px(ui::SP_2))
            .p(px(ui::SP_4))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(ui::SP_2))
                    .px(px(ui::SP_3))
                    .text_xs()
                    .text_color(p.text_3)
                    .child(format!(
                        "甘特图 · {} → {}（条带按创建到截止日期）",
                        teamai_core::time::format_date(min_start),
                        teamai_core::time::format_date(max_end)
                    )),
            )
            .children(rows)
            .into_any_element()
    }

    fn render_swimlane(&mut self, p: &Palette, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        let items = self.sorted_visible_issues(cx);
        if items.is_empty() {
            return self.layout_empty(p, "没有匹配的任务");
        }
        let lane_grouping = match self.view_grouping.as_deref() {
            Some("priority") => "priority",
            Some("project") => "project",
            Some("assignee") => "assignee",
            _ => "assignee",
        };
        let groups = self.grouped_issues(items, lane_grouping);
        let states = self.board_states();
        let mut lanes: Vec<gpui_kit::AnyElement> = Vec::new();
        for (lane, issues) in groups {
            let mut columns: Vec<gpui_kit::AnyElement> = Vec::new();
            for state in &states {
                let state_issues: Vec<&Issue> = issues
                    .iter()
                    .filter(|issue| issue.state_id == state.id)
                    .collect();
                let mut cards: Vec<gpui_kit::AnyElement> = Vec::new();
                for issue in &state_issues {
                    cards.push(self.render_card(p, issue, cx));
                }
                let color = state_color(state, p);
                columns.push(
                    div()
                        .w(px(210.))
                        .flex_shrink_0()
                        .flex()
                        .flex_col()
                        .gap(px(ui::SP_2))
                        .rounded(px(ui::RADIUS))
                        .bg(p.panel)
                        .border_1()
                        .border_color(p.line_soft)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(ui::SP_2))
                                .px(px(ui::SP_3))
                                .py(px(ui::SP_2))
                                .child(div().size(px(ui::DOT)).rounded_full().bg(color))
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                        .child(state.name.clone()),
                                )
                                .child(div().flex_1())
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(p.text_3)
                                        .child(state_issues.len().to_string()),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(ui::SP_2))
                                .px(px(8.))
                                .pb(px(8.))
                                .children(cards),
                        )
                        .into_any_element(),
                );
            }
            lanes.push(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(ui::SP_2))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(ui::SP_2))
                            .px(px(ui::SP_2))
                            .text_xs()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .text_color(p.text_3)
                            .child(lane)
                            .child(issues.len().to_string()),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(ui::SP_3))
                            .overflow_x_scrollbar()
                            .children(columns),
                    )
                    .into_any_element(),
            );
        }
        div()
            .flex_1()
            .min_h_0()
            .overflow_y_scrollbar()
            .flex()
            .flex_col()
            .gap(px(ui::SP_5))
            .p(px(ui::SP_4))
            .children(lanes)
            .into_any_element()
    }

    fn render_board(&mut self, p: &Palette, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        let states = self.board_states();
        let mut columns: Vec<gpui_kit::AnyElement> = Vec::new();

        for state in &states {
            let items = self.board_items(state.id, cx);

            let mut cards: Vec<gpui_kit::AnyElement> = Vec::new();
            for issue in &items {
                cards.push(self.render_card(p, issue, cx));
            }
            if cards.is_empty() {
                cards.push(
                    div()
                        .px(px(ui::SP_4))
                        .py(px(ui::SP_5))
                        .rounded(px(ui::RADIUS))
                        .border_1()
                        .border_color(p.line_soft)
                        .text_xs()
                        .text_color(p.text_3)
                        .child("拖到这里")
                        .into_any_element(),
                );
            }

            let color = state_color(state, p);
            let weak = cx.entity().downgrade();
            let state_id = state.id;
            columns.push(
                div()
                    .id(ElementId::from(format!("col-{}", state_id)))
                    .can_drop(|payload, _window, _cx| payload.is::<CardDrag>())
                    .on_drop(move |drag: &CardDrag, _window, cx| {
                        if let Some(this) = weak.upgrade() {
                            let issue = drag.issue;
                            let target = state_id;
                            let _ = this.update(cx, |this, cx| {
                                this.drop_card(issue, target);
                                cx.notify();
                            });
                        }
                    })
                    .w(px(ui::COLUMN_W))
                    .h_full()
                    .min_h_0()
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .rounded(px(ui::RADIUS_LG))
                    .border_1()
                    .border_color(p.line)
                    .bg(p.panel)
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(ui::SP_2))
                            .px(px(ui::SP_4))
                            .py(px(ui::SP_3))
                            .child(div().size(px(ui::DOT)).rounded_full().bg(color))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .child(state.name.clone()),
                            )
                            .child(div().flex_1())
                            .child(
                                Button::new(ElementId::from(format!(
                                    "new-issue-in-{}",
                                    state_id
                                )))
                                .compact()
                                .label("＋")
                                .on_click(cx.listener(move |this, _e, _w, cx| {
                                    this.open_compose_in_state(state_id, cx);
                                })),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(p.text_3)
                                    .child(items.len().to_string()),
                            ),
                    )
                    .child(
                        div()
                            .id(ElementId::from(format!("col-scroll-{}", state_id)))
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scrollbar()
                            .flex()
                            .flex_col()
                            .gap(px(ui::SP_3))
                            .px(px(10.))
                            .pb(px(10.))
                            .children(cards),
                    )
                    .into_any_element(),
            );
        }

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .overflow_x_scrollbar()
            .gap(px(ui::SP_4))
            .p(px(ui::SP_5))
            .children(columns)
            .into_any_element()
    }

    fn render_card(&self, p: &Palette, issue: &Issue, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        let id = issue.id;
        let selected = self.selected == Some(id);
        let waiting = self.pending.iter().any(|x| x.issue_id == id);
        let running = self
            .latest_run
            .as_ref()
            .is_some_and(|r| r.issue_id == id && r.status.is_active());
        let (prio_c, prio_t) = prio_color(issue.priority, p);
        let assignee = self
            .assignee_name(&issue)
            .unwrap_or_else(|| "未指派".to_string());
        let is_agent = self.assignee_is_agent(&issue);
        let key = self.issue_key(issue);
        let title = issue.title.clone();

        let mut flags: Vec<gpui_kit::AnyElement> = Vec::new();
        if waiting {
            flags.push(chip("待确认", p.warn, Some(p.warn_soft), p));
        }
        if running {
            flags.push(chip("运行中", p.accent, Some(p.accent_soft), p));
        }
        // 标签：一眼看到这条任务归在哪些分类下
        if let Some((text, overdue)) = due_badge_text(issue, &self.states, teamai_core::time::now_ms())
        {
            if overdue {
                flags.push(chip(&text, p.danger, Some(p.danger_soft), p));
            } else {
                flags.push(chip(&text, p.text_3, Some(p.panel), p));
            }
        }
        for label_id in &issue.labels {
            if let Some(l) = self.labels.iter().find(|l| l.id == *label_id) {
                let color = Hsla::from(rgb(parse_hex(&l.color)));
                flags.push(chip(&l.name, color, Some(color.alpha(0.14)), p));
            }
        }

        div()
            .id(ElementId::from(format!("card-{}", id)))
            .w_full()
            .flex()
            .flex_col()
            .gap(px(ui::SP_2))
            .px(px(ui::PAD_ROW_X))
            .py(px(ui::SP_3))
            .rounded(px(ui::RADIUS))
            .border_1()
            .border_color(if selected { p.accent_line } else { p.line_soft })
            .bg(if selected { p.accent_soft } else { p.panel_2 })
            .cursor_pointer()
            .hover(|s| s.border_color(p.line))
            .on_click(cx.listener(move |this, _e, _w, cx| {
                this.select(id);
                cx.notify();
            }))
            .on_drag(
                CardDrag {
                    issue: id,
                    title: format!("{} {title}", issue.priority.mark()),
                },
                |drag: &CardDrag, _offset, _window, cx| {
                    let text = drag.title.clone();
                    cx.new(|_| DragGhost { text })
                },
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(ui::SP_2))
                    .child(icon(IconName::Flag, prio_c, 12.))
                    .child(
                        div()
                            .text_xs()
                            .font_family(cx.theme().mono_font_family.clone())
                            .text_color(p.text_3)
                            .child(key),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_xs()
                            .text_color(p.text_3)
                            .child(prio_t.to_string()),
                    ),
            )
            .child(
                div()
                    .text_sm()
                    .line_height(px(19.))
                    .text_color(p.text)
                    .child(title),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(ui::SP_2))
                    .child(avatar(&assignee, is_agent, p))
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_xs()
                            .text_color(p.text_3)
                            .child(self.issue_time(issue)),
                    ),
            )
            .children(flags)
            .into_any_element()
    }

    // ------------------------------------------------------------ 详情面板

    fn render_detail(&mut self, p: &Palette, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        let Some(id) = self.selected else {
            return div()
                .w(px(ui::DETAIL_W))
                .h_full()
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(p.panel)
                .border_l_1()
                .border_color(p.line)
                .text_sm()
                .text_color(p.text_3)
                .child("选一个任务看详情")
                .into_any_element();
        };
        let Some(issue) = self.issue(id).cloned() else {
            return div()
                .w(px(ui::DETAIL_W))
                .h_full()
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(p.panel)
                .border_l_1()
                .border_color(p.line)
                .text_sm()
                .text_color(p.text_3)
                .child("任务已不存在")
                .into_any_element();
        };

        let state = self.state_of(issue.state_id).cloned();
        let category = state.as_ref().map(|s| s.category);
        let color = state
            .as_ref()
            .map(|s| state_color(s, p))
            .unwrap_or(p.neutral);
        let key = self.issue_key(&issue);
        let (prio_c, prio_t) = prio_color(issue.priority, p);
        let assignee = self
            .assignee_name(&issue)
            .unwrap_or_else(|| "未指派".to_string());
        let is_agent = self.assignee_is_agent(&issue);
        let active_run = self
            .latest_run
            .clone()
            .filter(|r| !r.status.is_terminal());

        // ---- 头部
        let kicker = div()
            .flex()
            .items_center()
            .gap(px(ui::SP_2))
            .child(icon(IconName::Flag, prio_c, 13.))
            .child(
                div()
                    .text_xs()
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_color(p.text_3)
                    .child(key),
            )
            .child(chip(
                state.as_ref().map(|s| s.name.as_str()).unwrap_or("-"),
                color,
                None,
                p,
            ))
            .child(chip(prio_t, prio_c, None, p))
            .child(div().flex_1());

        let mut actions: Vec<gpui_kit::AnyElement> = Vec::new();
        if active_run.is_none() {
            let retry_agent = self
                .latest_run
                .as_ref()
                .filter(|r| {
                    matches!(
                        r.status,
                        teamai_core::exec::RunStatus::Failed
                            | teamai_core::exec::RunStatus::Cancelled
                    )
                })
                .map(|r| r.agent_id);
            if let Some(agent_id) = retry_agent {
                let name = self.agent_name(agent_id).unwrap_or_else(|| "原智能体".into());
                actions.push(
                    Button::new("retry-run")
                        .primary()
                        .label(format!("重试（{name}）"))
                        .on_click(cx.listener(move |this, _e, _w, cx| {
                            this.dispatch(id, agent_id);
                            cx.notify();
                        }))
                        .into_any_element(),
                );
            }
            for agent in &self.agents {
                if Some(agent.id) == retry_agent {
                    continue;
                }
                let agent_id = agent.id;
                let label = format!("派给 {}", agent.name);
                actions.push(
                    Button::new(ElementId::from(format!("dispatch-{}", agent_id)))
                        .primary()
                        .label(label)
                        .on_click(cx.listener(move |this, _e, _w, cx| {
                            this.dispatch(id, agent_id);
                            cx.notify();
                        }))
                        .into_any_element(),
                );
            }
        } else if let Some(run) = &active_run {
            let run_id = run.id;
            actions.push(
                Button::new(ElementId::from(format!("cancel-{}", run_id)))
                    .danger()
                    .label("取消运行")
                    .on_click(cx.listener(move |this, _e, _w, cx| {
                        this.cancel(run_id);
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }
        // 状态迁移：走状态机，非法迁移由 service 拒绝并说明原因
        for cat in StateCategory::ALL {
            if category == Some(cat) {
                continue;
            }
            actions.push(
                Button::new(ElementId::from(format!("move-{}", cat.label())))
                    .compact()
                    .label(cat.label())
                    .on_click(cx.listener(move |this, _e, _w, cx| {
                        this.move_to(id, cat);
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }
        if category == Some(StateCategory::InReview) {
            if let Some(state) = self.review_note.clone() {
                actions.push(
                    div()
                        .w(px(220.))
                        .h(px(ui::INPUT_H))
                        .flex()
                        .items_center()
                        .px(px(ui::SP_3))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(p.line)
                        .bg(p.panel_2)
                        .child(TextInput::new(&state).w_full())
                        .into_any_element(),
                );
            }
            actions.push(
                Button::new("review-approve")
                    .success()
                    .label("通过")
                    .on_click(cx.listener(move |this, _e, _w, cx| {
                        this.review(
                            id,
                            teamai_core::exec::ReviewVerdict::Approved,
                            cx,
                        );
                        cx.notify();
                    }))
                    .into_any_element(),
            );
            actions.push(
                Button::new("review-changes")
                    .danger()
                    .label("要求修改")
                    .on_click(cx.listener(move |this, _e, _w, cx| {
                        this.review(
                            id,
                            teamai_core::exec::ReviewVerdict::ChangesRequested,
                            cx,
                        );
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }

        let head = div()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(ui::SP_3))
            .px(px(ui::SP_5))
            .py(px(ui::SP_4))
            .border_b_1()
            .border_color(p.line)
            .child(kicker)
            .child(
                div()
                    .text_lg()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .line_height(px(22.))
                    .child(issue.title.clone()),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(ui::SP_4))
                    .text_xs()
                    .text_color(p.text_3)
                    .child(format!("负责人 {assignee}"))
                    .child(format!("类型 {}", if is_agent { "智能体" } else { "成员" }))
                    .child(format!("评论 {}", self.comments.len()))
                    .child(format!("附件 {}", self.attachments.len()))
                    .child(self.run_summary()),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(ui::SP_2))
                    .children(actions),
            );

        // ---- 权限横幅：Agent 正挂着等这一下
        let banner = self.render_permission(p, cx);

        // ---- 标签页
        let tabs = self.render_detail_tabs(p, cx);
        let body = self.render_detail_body(p, &issue, cx);

        // ---- 评论输入
        let mut composer = div()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(ui::SP_2))
            .px(px(ui::SP_5))
            .py(px(ui::SP_3))
            .border_t_1()
            .border_color(p.line);
        if let Some(state) = self.comment_box.clone() {
            composer = composer.child(Textarea::new(&state));
        }
        if let Some(state) = self.comment_attachment_path.clone() {
            composer = composer.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_xs()
                            .text_color(p.text_3)
                            .child("评论附件（本地路径，多个用逗号分隔）"),
                    )
                    .child(TextInput::new(&state).w_full()),
            );
        }
        composer = composer.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_xs()
                        .text_color(p.text_3)
                        .child("写 @名字 会把球交给对方"),
                )
                .child(
                    Button::new("comment-send")
                        .primary()
                        .label("评论")
                        .on_click(cx.listener(|this, _e, w, cx| this.submit_comment(w, cx))),
                ),
        );

        let mut panel = div()
            .w(px(ui::DETAIL_W))
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .min_h_0()
            .bg(p.panel)
            .border_l_1()
            .border_color(p.line)
            .child(head);
        if let Some(banner) = banner {
            panel = panel.child(banner);
        }
        panel = panel.child(tabs).child(body).child(composer);
        panel.into_any_element()
    }

    /// 全局操作提示。任何视图、任何弹层之后都能看到，也可以直接点掉。
    fn render_toast(
        &self,
        notice: &str,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        div()
            .absolute()
            .bottom(px(ui::SP_5))
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .child(
                div()
                    .max_w(px(640.))
                    .flex()
                    .items_center()
                    .gap(px(ui::SP_3))
                    .px(px(ui::SP_4))
                    .py(px(ui::SP_3))
                    .rounded(px(ui::RADIUS))
                    .border_1()
                    .border_color(p.accent_line)
                    .bg(p.raised)
                    .shadow_lg()
                    .child(icon(IconName::Info, p.accent, 15.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_sm()
                            .text_color(p.text)
                            .child(notice.to_string()),
                    )
                    .child(
                        div()
                            .id("notice-dismiss")
                            .flex_shrink_0()
                            .size(px(22.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_md()
                            .cursor_pointer()
                            .text_color(p.text_3)
                            .hover(|s| s.bg(p.hover))
                            .on_click(cx.listener(|this, _e, _w, cx| {
                                this.notice = None;
                                cx.notify();
                            }))
                            .child("×"),
                    ),
            )
            .into_any_element()
    }

    /// 键盘快捷键说明面板。
    fn render_shortcuts(&mut self, p: &Palette, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        let sections: Vec<(&str, Vec<(&str, &str)>)> = vec![
            (
                "导航",
                vec![
                    ("看板 / 收件箱 / 聊天 / 搜索 / 智能体 / 设置", "Ctrl/⌘ 1 – 6"),
                    ("全局搜索并聚焦输入框", "Ctrl/⌘ K"),
                ],
            ),
            ("任务", vec![("新建任务", "Ctrl/⌘ N")]),
            (
                "通用",
                vec![
                    ("打开或关闭本面板", "Ctrl/⌘ /"),
                    ("关闭弹层、面板或收起任务详情", "Esc"),
                ],
            ),
        ];

        let keycap = |text: &str, p: &Palette| {
            div()
                .flex_shrink_0()
                .px(px(7.))
                .py(px(2.))
                .rounded(px(5.))
                .border_1()
                .border_color(p.line)
                .bg(p.panel_2)
                .text_xs()
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(p.text_2)
                .child(text.to_string())
                .into_any_element()
        };

        let mut rows = div()
            .min_h_0()
            .flex_1()
            .flex()
            .flex_col()
            .gap(px(ui::SP_2))
            .px(px(ui::SP_5))
            .py(px(ui::SP_4))
            .overflow_y_scrollbar();
        for (title, entries) in sections {
            rows = rows.child(
                div()
                    .mt(px(ui::SP_2))
                    .text_xs()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .text_color(p.text_3)
                    .child(title.to_string()),
            );
            for (label, keys) in entries {
                rows = rows.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(ui::SP_4))
                        .rounded(px(ui::RADIUS))
                        .bg(p.panel_2)
                        .px(px(ui::SP_3))
                        .py(px(ui::SP_3))
                        .child(div().flex_1().min_w_0().text_sm().child(label.to_string()))
                        .child(keycap(keys, p)),
                );
            }
        }

        let panel = div()
            .w(px(540.))
            .max_h(px(560.))
            .flex()
            .flex_col()
            .rounded(px(ui::RADIUS_LG))
            .border_1()
            .border_color(p.line)
            .bg(p.panel)
            .shadow_lg()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(px(ui::SP_5))
                    .py(px(ui::SP_4))
                    .border_b_1()
                    .border_color(p.line_soft)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(ui::SP_3))
                            .child(icon(IconName::Info, p.accent, 16.))
                            .child(
                                div()
                                    .text_lg()
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .child("键盘快捷键"),
                            ),
                    )
                    .child(
                        Button::new("shortcuts-close")
                            .compact()
                            .label("关闭")
                            .on_click(cx.listener(|this, _e, _w, cx| {
                                this.shortcuts_open = false;
                                cx.notify();
                            })),
                    ),
            )
            .child(rows)
            .child(
                div()
                    .px(px(ui::SP_5))
                    .py(px(ui::SP_3))
                    .border_t_1()
                    .border_color(p.line_soft)
                    .text_xs()
                    .text_color(p.text_3)
                    .child("macOS 上用 ⌘，Windows / Linux 上用 Ctrl；按 Esc 随时退出。"),
            );

        div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(Hsla::from(rgb(0x000000)).alpha(0.55))
            .child(panel)
            .into_any_element()
    }

    /// 权限确认横幅。
    fn render_permission(
        &self,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<gpui_kit::AnyElement> {
        let waiting: Vec<PendingPermission> = self
            .pending
            .iter()
            .filter(|x| x.issue_id == self.selected.unwrap_or_else(IssueId::new))
            .cloned()
            .collect();
        let first = waiting.first()?;

        let mut buttons: Vec<gpui_kit::AnyElement> = Vec::new();
        for (i, opt) in first.options.iter().enumerate() {
            let allow = opt.kind.is_allow();
            let option_id = opt.id.clone();
            let entry_id = first.entry_id;
            let mut btn =
                Button::new(ElementId::from(format!("perm-{entry_id}-{i}"))).label(opt.label.clone());
            btn = if allow { btn.success() } else { btn.danger() };
            buttons.push(
                btn.on_click(cx.listener(move |this, _e, _w, cx| {
                    this.decide_permission(entry_id, &option_id);
                    cx.notify();
                }))
                .into_any_element(),
            );
        }

        Some(
            div()
                .flex_shrink_0()
                .flex()
                .flex_col()
                .gap(px(ui::SP_3))
                .mx(px(ui::SP_5))
                .mt(px(ui::SP_3))
                .p(px(ui::SP_4))
                .rounded(px(ui::RADIUS))
                .border_1()
                .border_color(p.warn.alpha(0.42))
                .bg(p.warn_soft)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(ui::SP_2))
                        .text_sm()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(p.warn)
                        .child(icon(IconName::TriangleAlert, p.warn, 14.))
                        .child(format!("需要确认：{}", first.title)),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(p.text_2)
                        .child(format!(
                            "Agent 正在等待你的决定 · {} 分钟内不处理会自动取消",
                            self.team.permission_minutes()
                        )),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(ui::SP_2))
                        .children(buttons),
                )
                .into_any_element(),
        )
    }

    fn render_detail_tabs(&self, p: &Palette, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        let tabs: [(DetailTab, usize); 5] = [
            (DetailTab::Detail, 0),
            (DetailTab::Files, self.attachments.len()),
            (DetailTab::Log, self.logs.len()),
            (DetailTab::Comment, self.comments.len()),
            (DetailTab::Activity, 0),
        ];
        let mut row: Vec<gpui_kit::AnyElement> = Vec::new();
        for (tab, count) in tabs {
            let name = tab.label();
            let active = self.detail_tab == tab;
            let mut btn = div()
                .id(ElementId::from(format!("tab-{}", name)))
                .flex()
                .items_center()
                .gap(px(ui::SP_2))
                .px(px(ui::SP_3))
                .py(px(ui::SP_2))
                .cursor_pointer()
                .text_sm()
                .text_color(if active { p.text } else { p.text_3 })
                .on_click(cx.listener(move |this, _e, _w, cx| {
                    this.detail_tab = tab;
                    cx.notify();
                }));
            if active {
                btn = btn.border_b_2().border_color(p.accent);
            }
            btn = btn.child(name.to_string());
            if count > 0 {
                btn = btn.child(
                    div()
                        .text_xs()
                        .text_color(p.text_3)
                        .child(count.to_string()),
                );
            }
            row.push(btn.into_any_element());
        }

        div()
            .flex_shrink_0()
            .flex()
            .gap(px(2.))
            .px(px(ui::SP_4))
            .border_b_1()
            .border_color(p.line)
            .children(row)
            .into_any_element()
    }

    fn render_detail_body(
        &mut self,
        p: &Palette,
        issue: &Issue,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let body: gpui_kit::AnyElement = match self.detail_tab {
            DetailTab::Detail => {
                let state = self.state_of(issue.state_id).cloned();
                let assignee = issue
                    .assignee
                    .and_then(|m| self.member_name(m))
                    .unwrap_or_else(|| "未指派".to_string());
                let creator = issue
                    .creator
                    .and_then(|m| self.member_name(m))
                    .unwrap_or_else(|| "-".to_string());
                let (prio_c, prio_t) = prio_color(issue.priority, p);
                let body = issue.body.trim();
                let squad_label = issue
                    .squad_id
                    .and_then(|id| self.squads.iter().find(|s| s.id == id))
                    .map(|s| {
                        let ids = self
                            .squad_members
                            .get(&s.id)
                            .cloned()
                            .unwrap_or_default();
                        let leader = s
                            .leader_id
                            .and_then(|lid| self.members.iter().find(|m| m.id == lid))
                            .map(|m| m.name.clone());
                        let roster: Vec<String> = ids
                            .iter()
                            .filter(|mid| Some(**mid) != s.leader_id)
                            .filter_map(|mid| self.members.iter().find(|m| m.id == *mid))
                            .map(|m| m.name.clone())
                            .collect();
                        let mut text = s.name.clone();
                        match leader {
                            Some(l) => text.push_str(&format!("（队长 {l}）")),
                            None => text.push_str("（未设队长）"),
                        }
                        if !roster.is_empty() {
                            text.push_str(&format!(" 成员：{}", roster.join("、")));
                        }
                        text
                    })
                    .unwrap_or_else(|| "-".into());
                let issue_id = issue.id;
                let subscribed = self.selected_subscribed;
                let subscriber_count = self.selected_subscribers.len();
                let confirming_delete = self.confirm_delete == Some(issue_id);
                let mut col = div()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap(px(ui::SP_2))
                            .child(
                                Button::new(ElementId::from(format!(
                                    "subscribe-issue-{}",
                                    issue_id
                                )))
                                .compact()
                                .label(if subscribed {
                                    format!("取消订阅（{subscriber_count} 人）")
                                } else {
                                    format!("订阅任务（{subscriber_count} 人）")
                                })
                                .on_click(cx.listener(move |this, _e, _w, cx| {
                                    this.toggle_issue_subscription_ui(issue_id, cx);
                                })),
                            )
                            .child(
                                Button::new(ElementId::from(format!("clone-issue-{}", issue_id)))
                                    .compact()
                                    .label("复制任务")
                                    .on_click(cx.listener(move |this, _e, _w, cx| {
                                        this.clone_issue_ui(issue_id, cx);
                                    })),
                            )
                            .child(
                                Button::new(ElementId::from(format!("relate-issue-{}", issue_id)))
                                    .compact()
                                    .label("添加关联")
                                    .on_click(cx.listener(move |this, _e, _w, cx| {
                                        this.open_manage(
                                            ManageKind::Relation,
                                            Some(issue_id.to_string()),
                                            cx,
                                        );
                                    })),
                            )
                            .child(
                                Button::new(ElementId::from(format!("relate-pr-{}", issue_id)))
                                    .compact()
                                    .label("添加 PR")
                                    .on_click(cx.listener(move |this, _e, _w, cx| {
                                        this.open_manage(
                                            ManageKind::PullRequest,
                                            Some(issue_id.to_string()),
                                            cx,
                                        );
                                    })),
                            )
                            .child(
                                Button::new(ElementId::from(format!("parent-issue-{}", issue_id)))
                                    .compact()
                                    .label("设置父任务")
                                    .on_click(cx.listener(move |this, _e, _w, cx| {
                                        this.open_manage(
                                            ManageKind::Parent,
                                            Some(issue_id.to_string()),
                                            cx,
                                        );
                                    })),
                            )
                            .child(
                                Button::new(ElementId::from(format!(
                                    "delete-issue-{}",
                                    issue_id
                                )))
                                .compact()
                                .danger()
                                .label(if confirming_delete {
                                    "确认删除任务"
                                } else {
                                    "删除任务"
                                })
                                .on_click(cx.listener(move |this, _e, _w, cx| {
                                    this.delete_issue_ui(issue_id, cx);
                                })),
                            )
                            .child(
                                Button::new(ElementId::from(format!("edit-issue-{}", issue_id)))
                                    .compact()
                                    .label("编辑任务")
                                    .on_click(cx.listener(move |this, _e, _w, cx| {
                                        this.open_manage(
                                            ManageKind::Issue,
                                            Some(issue_id.to_string()),
                                            cx,
                                        );
                                    })),
                            ),
                    )
                    .child(section_label("描述", p))
                    .child(
                        div()
                            .text_sm()
                            .line_height(px(20.))
                            .text_color(p.text_2)
                            .child(if body.is_empty() {
                                "（无描述）".to_string()
                            } else {
                                body.to_string()
                            }),
                    )
                    .child(section_label("属性", p));
                for (k, v) in [
                    ("编号", self.issue_key(issue)),
                    (
                        "状态",
                        state.map(|s| s.name).unwrap_or_else(|| "-".into()),
                    ),
                    ("优先级", prio_t.to_string()),
                    ("负责人", assignee),
                    ("创建人", creator),
                    (
                        "订阅者",
                        if self.selected_subscribers.is_empty() {
                            "-".to_string()
                        } else {
                            self.selected_subscribers
                                .iter()
                                .map(|member| member.name.clone())
                                .collect::<Vec<_>>()
                                .join("、")
                        },
                    ),
                    (
                        "创建",
                        teamai_core::time::format_datetime(issue.created_at),
                    ),
                    (
                        "更新",
                        teamai_core::time::format_datetime(issue.updated_at),
                    ),
                    (
                        "项目",
                        issue
                            .project_id
                            .and_then(|id| self.projects.iter().find(|p| p.id == id))
                            .map(|p| p.name.clone())
                            .unwrap_or_else(|| "-".into()),
                    ),
                    ("小队", squad_label),
                    (
                        "截止",
                        issue
                            .due_at
                            .map(teamai_core::time::format_date)
                            .unwrap_or_else(|| "-".into()),
                    ),
                    (
                        "预估",
                        issue
                            .estimate
                            .map(|e| format!("{e} 点"))
                            .unwrap_or_else(|| "-".into()),
                    ),
                    (
                        "阶段",
                        issue
                            .stage
                            .map(|stage| format!("{stage}（子任务）"))
                            .unwrap_or_else(|| "未分组".into()),
                    ),
                    (
                        "标签",
                        if issue.labels.is_empty() {
                            "-".to_string()
                        } else {
                            issue
                                .labels
                                .iter()
                                .filter_map(|id| self.labels.iter().find(|l| l.id == *id))
                                .map(|l| l.name.clone())
                                .collect::<Vec<_>>()
                                .join("、")
                        },
                    ),
                ] {
                    col = col.child(
                        div()
                            .flex()
                            .gap(px(ui::SP_4))
                            .py(px(3.))
                            .child(
                                div()
                                    .w(px(72.))
                                    .flex_shrink_0()
                                    .text_xs()
                                    .text_color(p.text_3)
                                    .child(k.to_string()),
                            )
                            .child(div().text_xs().text_color(p.text_2).child(v)),
                    );
                }
                let _ = prio_c;
                if let Some(pid) = issue.parent {
                    let max_sibling = self
                        .team
                        .issue_children(pid)
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|child| child.id != issue_id)
                        .filter_map(|child| child.stage)
                        .max()
                        .unwrap_or(0);
                    let choices =
                        teamai_core::issue::stage_options(issue.stage, max_sibling);
                    let mut row = div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(ui::SP_2));
                    let none_on = issue.stage.is_none();
                    row = row.child(
                        div()
                            .id(ElementId::from(format!("detail-stage-none-{}", issue_id)))
                            .px(px(ui::SP_3))
                            .py(px(3.))
                            .rounded_full()
                            .border_1()
                            .border_color(if none_on { p.accent } else { p.line })
                            .bg(if none_on { p.accent_soft } else { p.panel_2 })
                            .text_xs()
                            .text_color(if none_on { p.accent } else { p.text_2 })
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _e, _w, cx| {
                                this.set_issue_stage_ui(issue_id, None);
                                cx.notify();
                            }))
                            .child("无 stage"),
                    );
                    for choice in choices {
                        let on = issue.stage == Some(choice);
                        row = row.child(
                            div()
                                .id(ElementId::from(format!(
                                    "detail-stage-{}-{}",
                                    issue_id, choice
                                )))
                                .px(px(ui::SP_3))
                                .py(px(3.))
                                .rounded_full()
                                .border_1()
                                .border_color(if on { p.accent } else { p.line })
                                .bg(if on { p.accent_soft } else { p.panel_2 })
                                .text_xs()
                                .text_color(if on { p.accent } else { p.text_2 })
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _e, _w, cx| {
                                    this.set_issue_stage_ui(issue_id, Some(choice));
                                    cx.notify();
                                }))
                                .child(format!("Stage {choice}")),
                        );
                    }
                    col = col
                        .child(section_label("子任务阶段（点击设置）", p))
                        .child(row);
                }
                let visible_props: Vec<_> = self
                    .properties
                    .iter()
                    .filter(|prop| {
                        !prop.archived || issue.properties.contains_key(&prop.id)
                    })
                    .cloned()
                    .collect();
                if !visible_props.is_empty() {
                    col = col.child(section_label("自定义属性（点击设置）", p));
                    for prop in visible_props {
                        let prop_id = prop.id;
                        let has_value = issue.properties.contains_key(&prop_id);
                        let value_text = issue
                            .properties
                            .get(&prop_id)
                            .map(|value| self.property_value_label(&prop, value))
                            .unwrap_or_else(|| "未设置".to_string());
                        let archived_note = if prop.archived { "（已归档）" } else { "" };
                        let edit_area = div()
                            .id(ElementId::from(format!(
                                "issue-property-{}-{}",
                                issue_id, prop_id
                            )))
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(ui::SP_3))
                            .py(px(3.))
                            .rounded(px(ui::RADIUS - 4.))
                            .cursor_pointer()
                            .hover(|s| s.bg(p.hover))
                            .on_click(cx.listener(move |this, _e, _w, cx| {
                                this.open_manage(
                                    ManageKind::PropertyValue,
                                    Some(format!("{}|{}", issue_id, prop_id)),
                                    cx,
                                );
                            }))
                            .child(
                                div()
                                    .w(px(96.))
                                    .flex_shrink_0()
                                    .text_xs()
                                    .text_color(p.text_3)
                                    .child(format!("{}{}", prop.name, archived_note)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_xs()
                                    .text_color(if has_value {
                                        p.text_2
                                    } else {
                                        p.text_3
                                    })
                                    .child(value_text),
                            );
                        let mut row = div()
                            .flex()
                            .items_center()
                            .gap(px(ui::SP_2))
                            .child(edit_area);
                        if has_value {
                            row = row.child(
                                Button::new(ElementId::from(format!(
                                    "clear-issue-property-{}-{}",
                                    issue_id, prop_id
                                )))
                                .compact()
                                .label("清除")
                                .on_click(cx.listener(move |this, _e, _w, cx| {
                                    this.clear_issue_property_ui(issue_id, prop_id);
                                    cx.notify();
                                })),
                            );
                        }
                        col = col.child(row);
                    }
                }
                if !self.projects.is_empty() {
                    let issue_id = issue.id;
                    let current = issue.project_id;
                    let mut row = div().flex().flex_wrap().items_center().gap(px(ui::SP_2));
                    for project in self.projects.clone() {
                        let on = current == Some(project.id);
                        let pid = project.id;
                        row = row.child(
                            div()
                                .id(ElementId::from(format!("issue-project-{}", pid)))
                                .flex()
                                .items_center()
                                .px(px(ui::SP_3))
                                .py(px(3.))
                                .rounded_full()
                                .border_1()
                                .border_color(if on { p.accent } else { p.line })
                                .bg(if on { p.accent_soft } else { p.panel_2 })
                                .text_xs()
                                .text_color(if on { p.accent } else { p.text_2 })
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _e, _w, cx| {
                                    let next = if current == Some(pid) {
                                        None
                                    } else {
                                        Some(pid)
                                    };
                                    this.assign_project(issue_id, next);
                                    cx.notify();
                                }))
                                .child(format!("{} {}", project.key, project.name)),
                        );
                    }
                    col = col
                        .child(section_label("改项目（再点一次移出）", p))
                        .child(row);
                }
                if !self.squads.is_empty() {
                    let issue_id = issue.id;
                    let current = issue.squad_id;
                    let mut row = div().flex().flex_wrap().items_center().gap(px(ui::SP_2));
                    for s in self.squads.clone() {
                        let on = current == Some(s.id);
                        let sid = s.id;
                        row = row.child(
                            div()
                                .id(ElementId::from(format!("issue-squad-{}", sid)))
                                .flex()
                                .items_center()
                                .gap(px(ui::SP_2))
                                .px(px(ui::SP_3))
                                .py(px(3.))
                                .rounded_full()
                                .border_1()
                                .border_color(if on { p.accent } else { p.line })
                                .bg(if on { p.accent_soft } else { p.panel_2 })
                                .text_xs()
                                .text_color(if on { p.accent } else { p.text_2 })
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _e, _w, cx| {
                                    let next = if current == Some(sid) {
                                        None
                                    } else {
                                        Some(sid)
                                    };
                                    this.assign_squad(issue_id, next);
                                    cx.notify();
                                }))
                                .child(s.name.clone()),
                        );
                    }
                    col = col
                        .child(section_label("改挂小队（再点一次移出）", p))
                        .child(row);
                }
                if !self.members.is_empty() {
                    let issue_id = issue.id;
                    let current = issue.assignee;
                    let mut row = div().flex().flex_wrap().items_center().gap(px(ui::SP_2));
                    for m in self.members.clone() {
                        let on = current == Some(m.id);
                        let mid = m.id;
                        let label = if m.is_agent() {
                            format!("{}（智能体）", m.name)
                        } else {
                            m.name.clone()
                        };
                        row = row.child(
                            div()
                                .id(ElementId::from(format!("issue-assignee-{}", mid)))
                                .flex()
                                .items_center()
                                .px(px(ui::SP_3))
                                .py(px(3.))
                                .rounded_full()
                                .border_1()
                                .border_color(if on { p.accent } else { p.line })
                                .bg(if on { p.accent_soft } else { p.panel_2 })
                                .text_xs()
                                .text_color(if on { p.accent } else { p.text_2 })
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _e, _w, cx| {
                                    let next = if current == Some(mid) {
                                        None
                                    } else {
                                        Some(mid)
                                    };
                                    this.assign_assignee(issue_id, next);
                                    cx.notify();
                                }))
                                .child(label),
                        );
                    }
                    col = col
                        .child(section_label("改负责人（再点一次清空）", p))
                        .child(row);
                }
                if !self.labels.is_empty() {
                    let issue_id = issue.id;
                    let current = issue.labels.clone();
                    let mut row = div().flex().flex_wrap().items_center().gap(px(ui::SP_2));
                    for l in self.labels.clone() {
                        let on = current.contains(&l.id);
                        let lid = l.id;
                        row = row.child(
                            div()
                                .id(ElementId::from(format!("issue-label-{}", lid)))
                                .flex()
                                .items_center()
                                .px(px(ui::SP_3))
                                .py(px(3.))
                                .rounded_full()
                                .border_1()
                                .border_color(if on { p.accent } else { p.line })
                                .bg(if on { p.accent_soft } else { p.panel_2 })
                                .text_xs()
                                .text_color(if on { p.accent } else { p.text_2 })
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _e, _w, cx| {
                                    this.toggle_issue_label(issue_id, lid);
                                    cx.notify();
                                }))
                                .child(l.name.clone()),
                        );
                    }
                    col = col
                        .child(section_label("标签（点击切换）", p))
                        .child(row);
                }
                if let Some(pid) = issue.parent
                    && let Ok(parent) = self.team.issue(pid)
                {
                    let parent_key = self.issue_key(&parent);
                    col = col
                        .child(section_label("父任务", p))
                        .child(
                            div()
                                .id(ElementId::from(format!("detail-parent-{}", pid)))
                                .flex()
                                .items_center()
                                .gap(px(ui::SP_2))
                                .py(px(3.))
                                .rounded(px(ui::RADIUS - 4.))
                                .cursor_pointer()
                                .hover(|s| s.bg(p.hover))
                                .on_click(cx.listener(move |this, _e, _w, cx| {
                                    this.open_search_issue(pid, cx);
                                }))
                                .child(
                                    div()
                                        .text_xs()
                                        .font_family(cx.theme().mono_font_family.clone())
                                        .text_color(p.accent)
                                        .child(parent_key),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_xs()
                                        .text_color(p.text_2)
                                        .child(parent.title.clone()),
                                ),
                        );
                }
                if !self.subtasks.is_empty() {
                    col = col.child(section_label("子任务", p));
                    let mut current_stage: Option<Option<i32>> = None;
                    for child in self.subtasks.clone() {
                        if current_stage != Some(child.stage) {
                            let label = match child.stage {
                                Some(stage) => format!("阶段 {stage}"),
                                None => "未分阶段".to_string(),
                            };
                            col = col.child(
                                div()
                                    .text_xs()
                                    .text_color(p.text_3)
                                    .pt(px(ui::SP_1))
                                    .child(label),
                            );
                            current_stage = Some(child.stage);
                        }
                        let key = self.issue_key(&child);
                        let child_id = child.id;
                        let state_name = self
                            .states
                            .iter()
                            .find(|s| s.id == child.state_id)
                            .map(|s| s.name.clone())
                            .unwrap_or_default();
                        col = col.child(
                            div()
                                .id(ElementId::from(format!("detail-subtask-{}", child_id)))
                                .flex()
                                .items_center()
                                .gap(px(ui::SP_2))
                                .py(px(3.))
                                .rounded(px(ui::RADIUS - 4.))
                                .cursor_pointer()
                                .hover(|s| s.bg(p.hover))
                                .on_click(cx.listener(move |this, _e, _w, cx| {
                                    this.open_search_issue(child_id, cx);
                                }))
                                .child(
                                    div()
                                        .text_xs()
                                        .font_family(cx.theme().mono_font_family.clone())
                                        .text_color(p.accent)
                                        .child(key),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_xs()
                                        .text_color(p.text_2)
                                        .child(child.title.clone()),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(p.text_3)
                                        .child(state_name),
                                ),
                        );
                    }
                }
                let subtask_parent = issue.id;
                col = col.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(ui::SP_2))
                        .child(
                            Button::new(ElementId::from(format!(
                                "new-subtask-{}",
                                subtask_parent
                            )))
                            .compact()
                            .label("新建子任务")
                            .on_click(cx.listener(move |this, _e, _w, cx| {
                                this.open_subtask_compose(subtask_parent, cx);
                            })),
                        ),
                );
                if !self.pull_requests.is_empty() {
                    col = col.child(section_label("关联 PR", p));
                    for pr in &self.pull_requests {
                        let pr_id = pr.id;
                        col = col.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(ui::SP_2))
                                .py(px(3.))
                                .child(
                                    div()
                                        .text_xs()
                                        .font_family(cx.theme().mono_font_family.clone())
                                        .text_color(p.accent)
                                        .child(format!("{} #{}", pr.provider, pr.number)),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(p.text_3)
                                        .child(pr.status.label()),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_xs()
                                        .text_color(p.text_2)
                                        .child(pr.url.clone()),
                                )
                                .child(
                                    Button::new(ElementId::from(format!(
                                        "remove-pr-{}",
                                        pr.id
                                    )))
                                    .compact()
                                    .label("解除")
                                    .on_click(cx.listener(move |this, _e, _w, cx| {
                                        this.unlink_pr_ui(issue_id, pr_id, cx);
                                    })),
                                )
                                .child(
                                    Button::new(ElementId::from(format!(
                                        "pr-merge-{}",
                                        pr.id
                                    )))
                                    .compact()
                                    .label("合并")
                                    .on_click(cx.listener(move |this, _e, _w, cx| {
                                        this.update_pr_status_ui(
                                            issue_id,
                                            pr_id,
                                            PullRequestStatus::Merged,
                                            cx,
                                        );
                                    })),
                                )
                                .child(
                                    Button::new(ElementId::from(format!(
                                        "pr-close-{}",
                                        pr.id
                                    )))
                                    .compact()
                                    .label("关闭")
                                    .on_click(cx.listener(move |this, _e, _w, cx| {
                                        this.update_pr_status_ui(
                                            issue_id,
                                            pr_id,
                                            PullRequestStatus::Closed,
                                            cx,
                                        );
                                    })),
                                ),
                        );
                    }
                }
                if !self.relations.is_empty() {
                    col = col.child(section_label("关联任务", p));
                    for rel in &self.relations {
                        if let Ok(target) = self.team.issue(rel.to) {
                            let key = self.issue_key(&target);
                            let from = rel.from;
                            let to = rel.to;
                            let kind = rel.kind;
                            let target_id = target.id;
                            col = col.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(ui::SP_2))
                                    .py(px(3.))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(p.text_3)
                                            .child(rel.kind.label()),
                                    )
                                    .child(
                                        div()
                                            .id(ElementId::from(format!(
                                                "detail-relation-{}",
                                                target_id
                                            )))
                                            .text_xs()
                                            .font_family(cx.theme().mono_font_family.clone())
                                            .text_color(p.accent)
                                            .cursor_pointer()
                                            .hover(|s| s.text_color(p.text))
                                            .on_click(cx.listener(
                                                move |this, _e, _w, cx| {
                                                    this.open_search_issue(target_id, cx);
                                                },
                                            ))
                                            .child(key),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_xs()
                                            .text_color(p.text_2)
                                            .child(target.title),
                                    )
                                    .child(
                                        Button::new(ElementId::from(format!(
                                            "remove-relation-{}-{}",
                                            kind.as_str(),
                                            target.id
                                        )))
                                        .compact()
                                        .label("解除")
                                        .on_click(cx.listener(move |this, _e, _w, cx| {
                                            this.remove_relation_ui(from, to, kind, cx);
                                        })),
                                    ),
                        );
                    }
                }
            }
                if !self.blockers.is_empty() {
                    let blockers: Vec<(teamai_core::ids::IssueId, String)> = self
                        .blockers
                        .iter()
                        .filter_map(|id| self.team.issue(*id).ok())
                        .map(|i| (i.id, self.issue_key(&i)))
                        .collect();
                    let mut row = div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(ui::SP_2));
                    for (blocker_id, key) in blockers {
                        row = row.child(
                            div()
                                .id(ElementId::from(format!(
                                    "detail-blocker-{}",
                                    blocker_id
                                )))
                                .text_xs()
                                .text_color(p.warn)
                                .cursor_pointer()
                                .hover(|s| s.text_color(p.text))
                                .on_click(cx.listener(move |this, _e, _w, cx| {
                                    this.open_search_issue(blocker_id, cx);
                                }))
                                .child(key),
                        );
                    }
                    col = col.child(section_label("被以下任务阻塞", p)).child(row);
                }
                if !self.reviews.is_empty() {
                    col = col.child(section_label("评审记录", p));
                    for r in &self.reviews {
                        let reviewer = r
                            .reviewer
                            .and_then(|m| self.member_name(m))
                            .unwrap_or_else(|| "系统".into());
                        let mut row = div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .py(px(3.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(ui::SP_2))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(p.accent)
                                            .child(r.verdict.label()),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(p.text_2)
                                            .child(reviewer),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(p.text_3)
                                            .child(teamai_core::time::format_datetime(
                                                r.created_at,
                                            )),
                                    ),
                            );
                        let body = r.body.trim();
                        if !body.is_empty() {
                            row = row.child(
                                div()
                                    .text_xs()
                                    .text_color(p.text_2)
                                    .child(body.to_string()),
                            );
                        }
                        col = col.child(row);
                    }
                }
                col = col.child(section_label("最近运行", p)).child(self.run_summary());
                if !self.recent_runs.is_empty() {
                    col = col.child(section_label("运行历史", p));
                    for run in &self.recent_runs {
                        let run_id = run.id;
                        let viewing = self.view_run_id == Some(run_id);
                        let color = if run.status == teamai_core::exec::RunStatus::Failed {
                            p.danger
                        } else {
                            p.text_2
                        };
                        col = col.child(
                            div()
                                .id(ElementId::from(format!("detail-run-{}", run_id)))
                                .flex()
                                .items_center()
                                .gap(px(ui::SP_2))
                                .py(px(2.))
                                .px(px(ui::SP_2))
                                .rounded(px(ui::RADIUS - 4.))
                                .cursor_pointer()
                                .bg(if viewing { p.accent_soft } else { p.panel })
                                .hover(|s| s.bg(p.hover))
                                .on_click(cx.listener(move |this, _e, _w, cx| {
                                    this.view_run_logs(run_id, cx);
                                }))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(color)
                                        .child(format!(
                                            "{} {}",
                                            run.status.dot(),
                                            run.status.label()
                                        )),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(p.text_3)
                                        .child(format!(
                                            "{}s · {} tok · 第 {} 次",
                                            run.elapsed_ms() / 1000,
                                            run.usage.total_tokens(),
                                            run.attempt
                                        )),
                                ),
                        );
                    }
                }
                col.into_any_element()
            }
            DetailTab::Log => {
                let mut log_panel = div().flex().flex_col();
                if let Some(run) = self
                    .recent_runs
                    .iter()
                    .find(|r| {
                        Some(r.id) == self.view_run_id
                            && matches!(
                                r.status,
                                teamai_core::exec::RunStatus::Failed
                                    | teamai_core::exec::RunStatus::Cancelled
                            )
                    })
                {
                    let run_id = run.id;
                    log_panel = log_panel.child(
                        div().flex().mb(px(ui::SP_2)).child(
                            Button::new(ElementId::from(format!("run-retry-{}", run_id)))
                                .compact()
                                .label("重试这次运行")
                                .on_click(cx.listener(move |this, _e, _w, cx| {
                                    this.retry_run(run_id);
                                    cx.notify();
                                })),
                        ),
                    );
                }
                let mut filter_row =
                    div().flex().flex_wrap().items_center().gap(px(ui::SP_2)).mb(px(ui::SP_2));
                for (label, value) in [
                    ("全部", None),
                    ("文本", Some("text")),
                    ("思考", Some("thought")),
                    ("工具", Some("tool")),
                    ("权限", Some("permission")),
                    ("用量", Some("usage")),
                    ("系统", Some("system")),
                    ("错误", Some("error")),
                ] {
                    let active = match value {
                        None => self.log_kind.is_none() || self.log_kind.as_deref() == Some("all"),
                        Some(v) => self.log_kind.as_deref() == Some(v),
                    };
                    let key = value.unwrap_or("all");
                    let value_owned = value.map(str::to_string);
                    filter_row = filter_row.child(
                        Button::new(ElementId::from(format!("log-kind-{}", key)))
                            .compact()
                            .label(if active {
                                format!("● {label}")
                            } else {
                                label.to_string()
                            })
                            .on_click(cx.listener(move |this, _e, _w, cx| {
                                this.log_kind = value_owned.clone();
                                cx.notify();
                            })),
                    );
                }
                let mut lines: Vec<gpui_kit::AnyElement> = Vec::new();
                let visible_logs = self.visible_logs();
                for entry in &visible_logs {
                    let text = log_line(entry);
                    if text.is_empty() {
                        continue;
                    }
                    let color = match entry.kind {
                        RunLogKind::Thought | RunLogKind::System => p.text_3,
                        RunLogKind::ToolCall | RunLogKind::ToolResult => p.accent,
                        RunLogKind::Permission => p.warn,
                        RunLogKind::Error => p.danger,
                        _ => p.text_2,
                    };
                    lines.push(
                        div()
                            .id(ElementId::from(format!("log-{}", entry.seq)))
                            .flex()
                            .gap(px(ui::SP_3))
                            .py(px(3.))
                            .border_b_1()
                            .border_color(p.line_soft)
                            .child(
                                div()
                                    .w(px(46.))
                                    .flex_shrink_0()
                                    .text_xs()
                                    .font_family(cx.theme().mono_font_family.clone())
                                    .text_color(p.text_3)
                                    .child(format!("{}", entry.seq)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .text_xs()
                                    .font_family(cx.theme().mono_font_family.clone())
                                    .line_height(px(18.))
                                    .text_color(color)
                                    .child(text),
                            )
                    .into_any_element());
                }
                if lines.is_empty() {
                    lines.push(
                        div()
                            .py(px(ui::SP_4))
                            .text_xs()
                            .text_color(p.text_3)
                            .child("（还没有运行记录）")
                    .into_any_element());
                }
                log_panel
                    .child(filter_row)
                    .children(lines)
                    .into_any_element()
            }
            DetailTab::Comment => {
                let mut rows: Vec<gpui_kit::AnyElement> = Vec::new();
                let comments = self.comments.clone();
                for c in &comments {
                    rows.push(self.render_comment(p, c, cx));
                }
                if rows.is_empty() {
                    rows.push(
                        div()
                            .py(px(ui::SP_4))
                            .text_xs()
                            .text_color(p.text_3)
                            .child("（还没有评论）")
                    .into_any_element());
                }
                div().flex().flex_col().children(rows).into_any_element()
            }
            DetailTab::Activity => {
                let items = self.activity_items();
                let mut rows: Vec<gpui_kit::AnyElement> = Vec::new();
                for (summary, at) in items {
                    rows.push(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .py(px(ui::SP_3))
                            .border_b_1()
                            .border_color(p.line_soft)
                            .child(div().text_xs().text_color(p.text_2).child(summary))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(p.text_3)
                                    .child(teamai_core::time::humanize(
                                        at,
                                        teamai_core::time::now_ms(),
                                    )),
                            )
                    .into_any_element());
                }
                if rows.is_empty() {
                    rows.push(
                        div()
                            .py(px(ui::SP_4))
                            .text_xs()
                            .text_color(p.text_3)
                            .child("（还没有动态）")
                    .into_any_element());
                }
                div().flex().flex_col().children(rows).into_any_element()
            }
            DetailTab::Files => self.render_files_tab(p, issue, cx),
        };

        div()
            .flex_1()
            .min_h_0()
            .overflow_y_scrollbar()
            .px(px(ui::SP_5))
            .py(px(ui::SP_4))
            .child(body)
            .into_any_element()
    }

    /// 附件与交付物：任务描述上的输入附件、上传入口，以及评论附件归并出的版本。
    fn render_files_tab(
        &mut self,
        p: &Palette,
        issue: &Issue,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let issue_id = issue.id;
        let mut col = div().flex().flex_col().gap(px(ui::SP_4));

        let manual: Vec<_> = self
            .attachments
            .iter()
            .filter(|a| a.comment_id.is_none())
            .cloned()
            .collect();
        let mut manual_rows: Vec<gpui_kit::AnyElement> = Vec::new();
        for attachment in manual {
            let id = attachment.id;
            let uploader = attachment
                .uploader
                .and_then(|member| self.member_name(member))
                .unwrap_or_else(|| "系统".into());
            manual_rows.push(
                div()
                    .id(ElementId::from(format!("attachment-{}", attachment.id)))
                    .flex()
                    .items_center()
                    .gap(px(ui::SP_2))
                    .py(px(ui::SP_2))
                    .border_b_1()
                    .border_color(p.line_soft)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(p.text)
                                    .child(attachment.filename.clone()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(p.text_3)
                                    .child(format!(
                                        "{} · {} · {}",
                                        attachment.size_label(),
                                        attachment.content_type,
                                        uploader
                                    )),
                            ),
                    )
                    .child(
                        Button::new(ElementId::from(format!("delete-attachment-{}", id)))
                            .compact()
                            .danger()
                            .label("删除")
                            .on_click(cx.listener(move |this, _e, _w, cx| {
                                this.delete_attachment_ui(id, cx);
                            })),
                    )
                    .into_any_element(),
            );
        }
        let mut manual_block = div()
            .flex()
            .flex_col()
            .gap(px(ui::SP_2))
            .child(
                div()
                    .text_xs()
                    .text_color(p.text_3)
                    .child("任务描述附件（输入）"),
            );
        if manual_rows.is_empty() {
            manual_block = manual_block.child(
                div()
                    .text_xs()
                    .text_color(p.text_3)
                    .child("（还没有任务描述附件）"),
            );
        } else {
            manual_block = manual_block.child(div().flex().flex_col().children(manual_rows));
        }
        if let Some(state) = self.attachment_path.clone() {
            manual_block = manual_block.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(ui::SP_2))
                    .child(div().flex_1().child(TextInput::new(&state).w_full()))
                    .child(
                        Button::new(ElementId::from(format!(
                            "upload-issue-attachment-{}",
                            issue_id
                        )))
                        .compact()
                        .primary()
                        .label("上传附件")
                        .on_click(cx.listener(|this, _e, w, cx| {
                            this.upload_issue_attachments(w, cx);
                        })),
                    ),
            );
        }
        col = col.child(manual_block);

        let mut deliverable_rows: Vec<gpui_kit::AnyElement> = Vec::new();
        let deliverables = self.deliverables.clone();
        for deliverable in &deliverables {
            let mut version_rows: Vec<gpui_kit::AnyElement> = Vec::new();
            for (index, version) in deliverable.versions.iter().enumerate() {
                let id = version.id;
                let uploader = version
                    .uploader
                    .and_then(|member| self.member_name(member))
                    .unwrap_or_else(|| "系统".into());
                version_rows.push(
                    div()
                        .id(ElementId::from(format!("attachment-version-{}", id)))
                        .flex()
                        .items_center()
                        .gap(px(ui::SP_2))
                        .py(px(ui::SP_1))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_xs()
                                .text_color(p.text_3)
                                .child(format!(
                                    "v{} · {} · {} · {}",
                                    index + 1,
                                    version.size_label(),
                                    version.content_type,
                                    uploader
                                )),
                        )
                        .child(
                            Button::new(ElementId::from(format!("delete-attachment-{}", id)))
                                .compact()
                                .danger()
                                .label("删除")
                                .on_click(cx.listener(move |this, _e, _w, cx| {
                                    this.delete_attachment_ui(id, cx);
                                })),
                        )
                        .into_any_element(),
                );
            }
            deliverable_rows.push(
                div()
                    .id(ElementId::from(format!(
                        "deliverable-{}",
                        deliverable.latest.id
                    )))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .py(px(ui::SP_3))
                    .border_b_1()
                    .border_color(p.line_soft)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(ui::SP_2))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_sm()
                                    .text_color(p.text)
                                    .child(deliverable.filename.clone()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(p.text_3)
                                    .child(format!(
                                        "v{} · {} · {}",
                                        deliverable.latest_version,
                                        deliverable.category.label(),
                                        deliverable.latest.size_label()
                                    )),
                            ),
                    )
                    .child(div().flex().flex_col().children(version_rows))
                    .into_any_element(),
            );
        }
        let mut deliverable_block = div()
            .flex()
            .flex_col()
            .gap(px(ui::SP_2))
            .child(
                div()
                    .text_xs()
                    .text_color(p.text_3)
                    .child("交付物（评论附件，同名同类型自动归并版本）"),
            );
        if deliverable_rows.is_empty() {
            deliverable_block = deliverable_block.child(
                div()
                    .text_xs()
                    .text_color(p.text_3)
                    .child("（评论里还没有交付物）"),
            );
        } else {
            deliverable_block =
                deliverable_block.child(div().flex().flex_col().children(deliverable_rows));
        }
        col.child(deliverable_block).into_any_element()
    }

    /// 设置页文档列表下方的协同面板：正文预览、版本历史与讨论。
    fn render_doc_collab_panel(
        &mut self,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let Some(doc) = self.doc_panel_current() else {
            return div().into_any_element();
        };
        let doc_id = doc.id;
        let doc_title = doc.title.clone();
        let doc_revision = doc.revision;
        let source_label = match doc.source {
            DocSource::Repo => "仓库同步",
            DocSource::Local => "本地",
        };
        let mut panel = div()
            .flex()
            .flex_col()
            .gap(px(ui::SP_3))
            .mt(px(ui::SP_4))
            .p(px(ui::SP_4))
            .rounded(px(ui::RADIUS_LG))
            .border_1()
            .border_color(p.line)
            .bg(p.panel);

        panel = panel.child(
            div()
                .flex()
                .items_center()
                .gap(px(ui::SP_2))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_sm()
                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                .text_color(p.text)
                                .child(format!("文档协同 · {doc_title}")),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(p.text_3)
                                .child(format!("v{doc_revision} · {source_label}")),
                        ),
                )
                .child(
                    Button::new(ElementId::from(format!("doc-edit-{}", doc_id)))
                        .compact()
                        .label("编辑")
                        .on_click(cx.listener(move |this, _e, _w, cx| {
                            this.open_manage(ManageKind::Doc, Some(doc_id.to_string()), cx);
                        })),
                )
                .child(
                    Button::new("doc-panel-close")
                        .compact()
                        .label("收起")
                        .on_click(cx.listener(|this, _e, _w, cx| this.close_doc_panel(cx))),
                ),
        );
        panel = panel.child(
            div()
                .max_h(px(150.))
                .overflow_y_scrollbar()
                .p(px(ui::SP_3))
                .rounded(px(8.))
                .bg(p.panel_2)
                .text_xs()
                .line_height(px(18.))
                .text_color(p.text_2)
                .child(doc.body.clone()),
        );

        let revisions = self.doc_revisions.clone();
        let mut history_rows: Vec<gpui_kit::AnyElement> = Vec::new();
        for revision in &revisions {
            let author = revision
                .author
                .and_then(|id| self.member_name(id))
                .unwrap_or_else(|| "系统".into());
            let preview: String = revision
                .body
                .lines()
                .find(|line| !line.trim().is_empty())
                .unwrap_or("")
                .chars()
                .take(60)
                .collect();
            let note = if revision.note.trim().is_empty() {
                "更新"
            } else {
                revision.note.as_str()
            };
            let mut row = div()
                .flex()
                .items_center()
                .gap(px(ui::SP_2))
                .py(px(ui::SP_2))
                .border_b_1()
                .border_color(p.line_soft)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_xs()
                                .text_color(p.text_2)
                                .child(format!(
                                    "v{} · {} · {} · {}",
                                    revision.revision,
                                    author,
                                    teamai_core::time::format_datetime(revision.created_at),
                                    note
                                )),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(p.text_3)
                                .child(preview),
                        ),
                );
            if revision.revision == doc_revision {
                row = row.child(div().text_xs().text_color(p.ok).child("当前"));
            } else {
                let target = revision.revision;
                row = row.child(
                    Button::new(ElementId::from(format!(
                        "doc-restore-{}-{target}",
                        doc_id
                    )))
                    .compact()
                    .label("恢复此版本")
                    .on_click(cx.listener(move |this, _e, _w, cx| {
                        this.restore_doc_revision_ui(target, cx);
                    })),
                );
            }
            history_rows.push(row.into_any_element());
        }
        let mut history_block = div()
            .flex()
            .flex_col()
            .gap(px(ui::SP_1))
            .child(
                div()
                    .text_xs()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .text_color(p.text_2)
                    .child("版本历史"),
            );
        if history_rows.is_empty() {
            history_block = history_block.child(
                div()
                    .text_xs()
                    .text_color(p.text_3)
                    .child("（还没有版本记录）"),
            );
        } else {
            history_block =
                history_block.child(div().flex().flex_col().children(history_rows));
        }
        panel = panel.child(history_block);

        let comments = self.doc_comments.clone();
        let roots: Vec<_> = comments
            .iter()
            .filter(|comment| comment.parent_id.is_none())
            .cloned()
            .collect();
        let mut discussion_rows: Vec<gpui_kit::AnyElement> = Vec::new();
        for root in &roots {
            let root_id = root.id;
            let root_resolved = root.resolved;
            let next_resolved = !root_resolved;
            let root_author = root
                .author
                .and_then(|id| self.member_name(id))
                .unwrap_or_else(|| "系统".into());
            let mut root_box = div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .py(px(ui::SP_3))
                .border_b_1()
                .border_color(p.line_soft)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(ui::SP_2))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                .text_color(p.text)
                                .child(root_author),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(p.text_3)
                                .child(teamai_core::time::format_datetime(root.created_at)),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(if root.resolved { p.ok } else { p.warn })
                                .child(if root.resolved { "已解决" } else { "开放" }),
                        ),
                );
            if let Some(quote) = &root.quote {
                root_box = root_box.child(
                    div()
                        .px(px(ui::SP_2))
                        .border_l_2()
                        .border_color(p.accent)
                        .text_xs()
                        .text_color(p.text_3)
                        .child(format!("引用：{quote}")),
                );
            }
            root_box = root_box
                .child(
                    div()
                        .text_sm()
                        .line_height(px(19.))
                        .text_color(p.text_2)
                        .child(root.body.clone()),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(ui::SP_2))
                        .child(
                            Button::new(ElementId::from(format!("doc-reply-{}", root_id)))
                                .compact()
                                .label("回复")
                                .on_click(cx.listener(move |this, _e, _w, cx| {
                                    this.set_doc_reply_to(root_id, cx);
                                })),
                        )
                        .child(
                            Button::new(ElementId::from(format!("doc-resolve-{}", root_id)))
                                .compact()
                                .label(if root.resolved {
                                    "重新打开"
                                } else {
                                    "解决"
                                })
                                .on_click(cx.listener(move |this, _e, _w, cx| {
                                    this.resolve_doc_comment_ui(root_id, next_resolved, cx);
                                })),
                        )
                        .child(
                            Button::new(ElementId::from(format!(
                                "doc-comment-delete-{}",
                                root_id
                            )))
                            .compact()
                            .danger()
                            .label("删除")
                            .on_click(cx.listener(move |this, _e, _w, cx| {
                                this.delete_doc_comment_ui(root_id, cx);
                            })),
                        ),
                );
            let replies: Vec<_> = comments
                .iter()
                .filter(|comment| comment.parent_id == Some(root_id))
                .cloned()
                .collect();
            let mut reply_rows: Vec<gpui_kit::AnyElement> = Vec::new();
            for reply in replies {
                let reply_id = reply.id;
                let author = reply
                    .author
                    .and_then(|id| self.member_name(id))
                    .unwrap_or_else(|| "系统".into());
                reply_rows.push(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(ui::SP_2))
                        .ml(px(ui::SP_4))
                        .py(px(2.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_xs()
                                .text_color(p.text_2)
                                .child(format!("↳ {author}：{}", reply.body)),
                        )
                        .child(
                            Button::new(ElementId::from(format!(
                                "doc-comment-delete-{}",
                                reply_id
                            )))
                            .compact()
                            .danger()
                            .label("删除")
                            .on_click(cx.listener(move |this, _e, _w, cx| {
                                this.delete_doc_comment_ui(reply_id, cx);
                            })),
                        )
                        .into_any_element(),
                );
            }
            if !reply_rows.is_empty() {
                root_box = root_box.child(div().flex().flex_col().children(reply_rows));
            }
            discussion_rows.push(root_box.into_any_element());
        }
        let mut discussion_block = div()
            .flex()
            .flex_col()
            .gap(px(ui::SP_1))
            .child(
                div()
                    .text_xs()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .text_color(p.text_2)
                    .child("讨论"),
            );
        if discussion_rows.is_empty() {
            discussion_block = discussion_block.child(
                div()
                    .text_xs()
                    .text_color(p.text_3)
                    .child("（还没有讨论）"),
            );
        } else {
            discussion_block =
                discussion_block.child(div().flex().flex_col().children(discussion_rows));
        }
        panel = panel.child(discussion_block);

        let mut composer = div().flex().flex_col().gap(px(ui::SP_2));
        if let Some(reply) = self.doc_reply_to {
            let target = comments
                .iter()
                .find(|comment| comment.id == reply)
                .and_then(|comment| comment.author)
                .and_then(|id| self.member_name(id))
                .unwrap_or_else(|| "该讨论".into());
            composer = composer.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(ui::SP_2))
                    .child(
                        div()
                            .flex_1()
                            .text_xs()
                            .text_color(p.text_3)
                            .child(format!("正在回复 {target}")),
                    )
                    .child(
                        Button::new("doc-reply-cancel")
                            .compact()
                            .label("取消回复")
                            .on_click(cx.listener(|this, _e, _w, cx| this.cancel_doc_reply(cx))),
                    ),
            );
        } else if let Some(state) = self.doc_quote_input.clone() {
            composer = composer.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_xs()
                            .text_color(p.text_3)
                            .child("引用片段（可选，仅新讨论）"),
                    )
                    .child(TextInput::new(&state).w_full()),
            );
        }
        if let Some(state) = self.doc_comment_box.clone() {
            composer = composer.child(Textarea::new(&state));
        }
        composer = composer.child(
            div()
                .flex()
                .justify_end()
                .child(
                    Button::new("doc-comment-send")
                        .compact()
                        .primary()
                        .label(if self.doc_reply_to.is_some() {
                            "回复"
                        } else {
                            "发表讨论"
                        })
                        .on_click(cx.listener(|this, _e, w, cx| this.submit_doc_comment(w, cx))),
                ),
        );
        panel.child(composer).into_any_element()
    }

    fn render_comment(
        &mut self,
        p: &Palette,
        c: &Comment,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let author = c
            .author
            .and_then(|m| self.member_name(m))
            .unwrap_or_else(|| "系统".into());
        let comment_id = c.id;
        let mine = c.author == Some(self.team.me().id);
        let confirming_delete = self.confirm_delete_comment == Some(comment_id);
        let issue_for_edit = self.selected;
        let mut header = div()
            .flex()
            .items_center()
            .gap(px(ui::SP_2))
            .child(
                div()
                    .text_xs()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .text_color(p.text)
                    .child(author.clone()),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(p.text_3)
                    .child(format!(
                        "{}{}",
                        teamai_core::time::humanize(c.created_at, teamai_core::time::now_ms()),
                        if c.updated_at > c.created_at {
                            " · 已编辑"
                        } else {
                            ""
                        }
                    )),
            );
        if mine {
            header = header
                .child(
                    Button::new(ElementId::from(format!("comment-edit-{}", comment_id)))
                        .compact()
                        .label("编辑")
                        .on_click(cx.listener(move |this, _e, _w, cx| {
                            if let Some(issue_id) = issue_for_edit {
                                this.open_manage(
                                    ManageKind::Comment,
                                    Some(format!("{issue_id}|{comment_id}")),
                                    cx,
                                );
                            }
                            cx.notify();
                        })),
                )
                .child(
                    Button::new(ElementId::from(format!("comment-delete-{}", comment_id)))
                        .compact()
                        .danger()
                        .label(if confirming_delete {
                            "确认删除"
                        } else {
                            "删除"
                        })
                        .on_click(cx.listener(move |this, _e, _w, cx| {
                            this.request_delete_comment(comment_id, cx);
                        })),
                );
        }
        let comment_attachments: Vec<_> = self
            .attachments
            .iter()
            .filter(|attachment| attachment.comment_id == Some(comment_id))
            .cloned()
            .collect();
        let mut attachment_rows: Vec<gpui_kit::AnyElement> = Vec::new();
        for attachment in comment_attachments {
            let version = self.attachment_version(attachment.id).unwrap_or(1);
            attachment_rows.push(
                div()
                    .id(ElementId::from(format!(
                        "comment-attachment-{}",
                        attachment.id
                    )))
                    .flex()
                    .items_center()
                    .gap(px(ui::SP_2))
                    .text_xs()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(p.text_2)
                            .child(format!(
                                "{} · v{} · {} · {}",
                                attachment.filename,
                                version,
                                attachment.size_label(),
                                attachment.content_type
                            )),
                    )
                    .into_any_element(),
            );
        }
        let mut body_col = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(header)
            .child(div().text_sm().line_height(px(19.)).text_color(p.text_2).child(c.body.clone()));
        if !attachment_rows.is_empty() {
            body_col = body_col.child(div().flex().flex_col().children(attachment_rows));
        }
        div()
            .id(ElementId::from(format!("comment-{}", c.id)))
            .flex()
            .gap(px(ui::SP_3))
            .py(px(ui::SP_3))
            .border_b_1()
            .border_color(p.line_soft)
            .child(avatar(&author, false, p))
            .child(body_col)
            .into_any_element()
    }

    // ------------------------------------------------------------ 收件箱

    fn render_inbox(&mut self, p: &Palette, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        let mut rows: Vec<gpui_kit::AnyElement> = Vec::new();
        for item in &self.inbox {
            if !self.inbox_visible(item) {
                continue;
            }
            let unread = item.is_unread();
            let id = item.id;
            let issue = item.issue_id;
            rows.push(
                div()
                    .id(ElementId::from(format!("inbox-{}", id)))
                    .flex()
                    .items_center()
                    .gap(px(ui::SP_4))
                    .px(px(ui::SP_5))
                    .py(px(ui::SP_4))
                    .border_b_1()
                    .border_color(p.line_soft)
                    .bg(if unread { p.accent_soft } else { p.panel })
                    .cursor_pointer()
                    .hover(|s| s.bg(p.hover))
                    .on_click(cx.listener(move |this, _e, _w, cx| {
                        if let Some(issue) = issue {
                            this.view = View::Board;
                            this.selected = Some(issue);
                        }
                        this.mark_item_read(id);
                        cx.notify();
                    }))
                    .child(
                        div()
                            .size(px(7.))
                            .rounded_full()
                            .bg(if unread { p.accent } else { p.panel }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(div().text_sm().text_color(p.text).child(item.title.clone()))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(ui::SP_2))
                                    .text_xs()
                                    .text_color(p.text_3)
                                    .child(item.kind.label().to_string())
                                    .child(teamai_core::time::humanize(
                                        item.created_at,
                                        teamai_core::time::now_ms(),
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(p.text_3)
                            .child(icon(
                                inbox_icon(item),
                                p.text_3,
                                14.,
                            )),
                    )
                    .into_any_element());
        }
        if rows.is_empty() {
            rows.push(
                div()
                    .px(px(ui::SP_5))
                    .py(px(ui::SP_5))
                    .text_sm()
                    .text_color(p.text_3)
                    .child(if self.inbox.is_empty() {
                        "（收件箱是空的）"
                    } else {
                        "（没有符合条件的通知）"
                    })
                    .into_any_element());
        }

        let selected_kinds: Vec<teamai_core::collab::InboxKind> = self
            .filters
            .iter()
            .filter_map(|f| f.strip_prefix("inbox-kind:"))
            .filter_map(teamai_core::collab::InboxKind::parse)
            .collect();
        let mut actions = div()
            .flex()
            .items_center()
            .gap(px(ui::SP_2))
            .child(
                Button::new("inbox-read-all")
                    .label("全部已读")
                    .on_click(cx.listener(|this, _e, _w, cx| {
                        this.mark_all_read();
                        cx.notify();
                    })),
            )
            .child(
                Button::new("inbox-clear-read")
                    .compact()
                    .label("清理已读")
                    .on_click(cx.listener(|this, _e, _w, cx| {
                        this.clear_read_inbox_ui(cx);
                    })),
            );
        if !selected_kinds.is_empty() {
            let label = if selected_kinds.len() == 1 {
                format!("把「{}」标记已读", selected_kinds[0].label())
            } else {
                format!("把已选 {} 类标记已读", selected_kinds.len())
            };
            let kinds_for_click = selected_kinds.clone();
            actions = actions.child(
                Button::new("inbox-read-kind")
                    .compact()
                    .label(label)
                    .on_click(cx.listener(move |this, _e, _w, cx| {
                        this.mark_inbox_kinds_read_ui(kinds_for_click.clone(), cx);
                    })),
            );
        }

        div()
            .flex_1()
            .min_h_0()
            .overflow_y_scrollbar()
            .p(px(ui::SP_5))
            .child(
                div()
                    .max_w(px(880.))
                    .mx_auto()
                    .flex()
                    .flex_col()
                    .gap(px(ui::SP_4))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(ui::SP_3))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .text_lg()
                                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                            .child("收件箱"),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(p.text_3)
                                            .child("需要你处理的通知：评审请求、@ 提及、运行失败"),
                                    ),
                            )
                            .child(div().flex_1())
                            .child(actions),
                    )
                    .child(
                        div()
                            .rounded(px(ui::RADIUS_LG))
                            .border_1()
                            .border_color(p.line)
                            .bg(p.panel)
                            .overflow_hidden()
                            .children(rows),
                    ),
            )
            .into_any_element()
    }

    // ------------------------------------------------------------ 聊天

    fn render_chat(&mut self, p: &Palette, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        let members = self.team.members().unwrap_or_default();
        let me = self.team.me().id;
        let active_direct = self
            .active_thread
            .and_then(|id| self.threads.iter().find(|t| t.id == id))
            .is_some_and(|t| t.is_direct());
        let replying = self.chat_active_run.is_some();
        let mut msgs: Vec<gpui_kit::AnyElement> = Vec::new();

        for message in &self.chat_messages {
            let who = message
                .author
                .and_then(|a| members.iter().find(|m| m.id == a))
                .map(|m| m.name.clone())
                .unwrap_or_else(|| "系统".into());
            let mine = message.author == Some(me);
            let payload = message.clone();
            let mid = message.id;
            msgs.push(
                div()
                    .id(ElementId::from(format!("msg-{}", mid)))
                    .flex()
                    .gap(px(ui::SP_3))
                    .mb(px(ui::SP_5))
                    .child(avatar(&who, who == "小码", p))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(ui::SP_1))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(ui::SP_2))
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                            .child(who.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(p.text_3)
                                            .child(teamai_core::time::humanize(
                                                message.created_at,
                                                teamai_core::time::now_ms(),
                                            )),
                                    ),
                            )
                            .child(
                                div()
                                    .px(px(ui::SP_3))
                                    .py(px(ui::SP_2))
                                    .rounded(px(ui::RADIUS))
                                    .border_1()
                                    .border_color(if mine { p.accent_line } else { p.line })
                                    .bg(if mine { p.accent_soft } else { p.panel })
                                    .text_sm()
                                    .line_height(px(20.))
                                    .text_color(p.text_2)
                                    .child(message.body.clone()),
                            )
                            .child(if active_direct {
                                div().into_any_element()
                            } else {
                                div()
                                    .flex()
                                    .gap(px(ui::SP_2))
                                    .child(
                                        Button::new(ElementId::from(format!("chat-dispatch-{}", mid)))
                                            .compact()
                                            .label("派活")
                                            .on_click(cx.listener(move |this, _e, _w, cx| {
                                                this.dispatch_message(payload.clone());
                                                cx.notify();
                                            })),
                                    )
                                    .into_any_element()
                            }),
                    )
                    .into_any_element());
        }
        if msgs.is_empty() {
            msgs.push(
                div()
                    .py(px(ui::SP_5))
                    .text_sm()
                    .text_color(p.text_3)
                    .child(if active_direct {
                        "（还没有消息。发一条消息，对端智能体会直接回复）"
                    } else {
                        "（还没有消息。说点什么，或者点某条消息的「派活」把它变成任务）"
                    })
                    .into_any_element());
        }

        let title = self
            .active_thread
            .and_then(|id| self.threads.iter().find(|t| t.id == id))
            .map(|t| {
                if t.is_direct() {
                    format!("私聊 · {}", t.title)
                } else {
                    t.title.clone()
                }
            })
            .unwrap_or_else(|| "选一个会话".into());
        let active_thread = self.active_thread;
        let renaming = active_thread.is_some() && self.rename_thread_target == active_thread;
        let confirming_delete =
            active_thread.is_some() && self.confirm_delete_thread == active_thread;
        let mut title_row = div()
            .flex()
            .items_center()
            .gap(px(ui::SP_2))
            .child(
                div()
                    .text_lg()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .child(title),
            );
        if let Some(tid) = active_thread {
            title_row = title_row
                .child(
                    Button::new("chat-rename-thread")
                        .compact()
                        .label(if renaming { "取消改名" } else { "改名" })
                        .on_click(cx.listener(move |this, _e, w, cx| {
                            if this.rename_thread_target == Some(tid) {
                                this.cancel_rename_thread(w, cx);
                            } else {
                                this.begin_rename_thread(tid, w, cx);
                            }
                        })),
                )
                .child(
                    Button::new("chat-delete-thread")
                        .compact()
                        .danger()
                        .label(if confirming_delete {
                            "确认删除会话"
                        } else {
                            "删除会话"
                        })
                        .on_click(cx.listener(move |this, _e, _w, cx| {
                            this.delete_thread_ui(tid, cx);
                        })),
                );
        }
        let new_thread_label = if self.rename_thread_target.is_some() {
            "保存改名"
        } else {
            "新建会话"
        };

        let mut composer = div()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(ui::SP_2))
            .px(px(ui::SP_5))
            .py(px(ui::SP_3))
            .border_t_1()
            .border_color(p.line);
        if let Some(state) = self.chat_input.clone() {
            composer = composer.child(Textarea::new(&state));
        }
        let mut send_actions = div().flex().items_center().gap(px(ui::SP_2));
        if replying {
            send_actions = send_actions.child(
                Button::new("chat-stop")
                    .compact()
                    .danger()
                    .label("停止回复")
                    .on_click(cx.listener(|this, _e, _w, cx| {
                        this.stop_chat();
                        cx.notify();
                    })),
            );
        }
        send_actions = send_actions.child(
            Button::new("chat-send")
                .primary()
                .label("发送")
                .on_click(cx.listener(|this, _e, w, cx| this.send_chat(w, cx))),
        );
        composer = composer.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_xs()
                        .text_color(p.text_3)
                        .child(if replying {
                            "智能体正在回复… 新消息会排队到下一轮"
                        } else if self.active_thread.is_some() {
                            "Enter 发送 · Shift+Enter 换行"
                        } else {
                            "先开一个会话"
                        }),
                )
                .child(send_actions),
        );

        let mut direct_buttons: Vec<gpui_kit::AnyElement> = Vec::new();
        for agent in &self.agents {
            let agent_id = agent.id;
            let text = format!("私聊 {}", agent.name);
            direct_buttons.push(
                Button::new(ElementId::from(format!("chat-direct-{}", agent_id)))
                    .compact()
                    .label(text)
                    .on_click(cx.listener(move |this, _e, _w, cx| {
                        this.create_direct_chat(agent_id);
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }
        let mut direct_row = div()
            .flex_shrink_0()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(ui::SP_2))
            .px(px(ui::SP_5))
            .py(px(ui::SP_2))
            .border_b_1()
            .border_color(p.line)
            .child(
                div()
                    .text_xs()
                    .text_color(p.text_3)
                    .child("1:1 私聊（仅自己可见）"),
            );
        if direct_buttons.is_empty() {
            direct_row = direct_row.child(
                div()
                    .text_xs()
                    .text_color(p.text_3)
                    .child("还没有智能体"),
            );
        } else {
            direct_row = direct_row.children(direct_buttons);
        }

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(ui::SP_3))
                    .px(px(ui::SP_5))
                    .py(px(ui::SP_4))
                    .border_b_1()
                    .border_color(p.line)
                    .child(title_row)
                    .child(div().flex_1())
                    .child(
                        div()
                            .w(px(200.))
                            .h(px(ui::INPUT_H))
                            .flex()
                            .items_center()
                            .px(px(ui::SP_3))
                            .rounded(px(8.))
                            .border_1()
                            .border_color(p.line)
                            .bg(p.panel_2)
                            .child(match self.new_thread_title.clone() {
                                Some(state) => TextInput::new(&state).w_full().into_any_element(),
                                None => div().into_any_element(),
                            }),
                    )
                    .child(
                        Button::new("chat-new-thread")
                            .label(new_thread_label)
                            .on_click(cx.listener(|this, _e, w, cx| this.create_thread(w, cx))),
                    ),
            )
            .child(direct_row)
            .child(
                div()
                    .id("chat-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .flex()
                    .flex_col()
                    .px(px(ui::SP_6))
                    .py(px(ui::SP_5))
                    .children(msgs),
            )
            .child(composer)
            .into_any_element()
    }

    // ------------------------------------------------------------ 智能体

    fn render_search(&mut self, p: &Palette, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        let Some(results) = self.global_search_results.clone() else {
            return div()
                .flex_1()
                .p(px(ui::SP_6))
                .text_sm()
                .text_color(p.text_3)
                .child("在顶部输入关键词并点击「搜索」，查找任务、评论、项目文档和聊天消息")
                .into_any_element();
        };
        let mut blocks: Vec<gpui_kit::AnyElement> = Vec::new();
        blocks.push(
            div()
                .text_sm()
                .text_color(p.text_2)
                .child(format!(
                    "找到 {} 条与「{}」相关的结果",
                    results.total, results.query
                ))
                .into_any_element(),
        );
        if results.total == 0 {
            blocks.push(
                div()
                    .text_sm()
                    .text_color(p.text_3)
                    .child("换个关键词试试")
                .into_any_element(),
            );
        }
        let mut kind_row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(ui::SP_2));
        for (label, kind) in [
            ("全部", None),
            ("任务", Some("issues")),
            ("评论", Some("comments")),
            ("项目", Some("projects")),
            ("文档", Some("docs")),
            ("聊天", Some("chat")),
            ("智能体", Some("agents")),
            ("技能", Some("skills")),
        ] {
            let active = match kind {
                None => self.search_kind.is_none(),
                Some(k) => self.search_kind.as_deref().is_some_and(|raw| {
                    raw.split(',').any(|p| p.trim() == k)
                }),
            };
            let key = kind.unwrap_or("all");
            let kind_owned = kind.map(str::to_string);
            kind_row = kind_row.child(
                Button::new(ElementId::from(format!("search-kind-{}", key)))
                    .compact()
                    .label(if active {
                        format!("● {label}")
                    } else {
                        label.to_string()
                    })
                    .on_click(cx.listener(move |this, _e, _w, cx| {
                        this.toggle_search_kind(kind_owned.as_deref(), cx);
                    })),
            );
        }
        blocks.push(kind_row.into_any_element());
        if !results.issues.is_empty() {
            let mut section = div()
                .flex()
                .flex_col()
                .gap(px(ui::SP_2))
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(p.text_3)
                        .child(format!("任务（{}）", results.issues.len())),
                );
            for hit in results.issues {
                let id = hit.issue.id;
                section = section.child(
                    div()
                        .id(ElementId::from(format!("search-issue-{}", id)))
                        .flex()
                        .items_center()
                        .gap(px(ui::SP_3))
                        .px(px(ui::SP_3))
                        .py(px(ui::SP_2))
                        .rounded(px(ui::RADIUS))
                        .border_1()
                        .border_color(p.line)
                        .bg(p.panel)
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _e, _w, cx| {
                            this.open_search_issue(id, cx);
                        }))
                        .child(div().text_xs().text_color(p.accent).child(hit.key))
                        .child(div().text_sm().text_color(p.text).child(hit.issue.title)),
                );
            }
            blocks.push(section.into_any_element());
        }
        if !results.docs.is_empty() {
            let mut section = div()
                .flex()
                .flex_col()
                .gap(px(ui::SP_2))
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(p.text_3)
                        .child(format!("项目文档（{}）", results.docs.len())),
                );
            for hit in results.docs {
                let doc_id = hit.doc.id;
                let preview: String = hit
                    .doc
                    .body
                    .lines()
                    .next()
                    .unwrap_or("")
                    .chars()
                    .take(80)
                    .collect();
                section = section.child(
                    div()
                        .id(ElementId::from(format!("search-doc-{}", doc_id)))
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .px(px(ui::SP_3))
                        .py(px(ui::SP_2))
                        .rounded(px(ui::RADIUS))
                        .border_1()
                        .border_color(p.line)
                        .bg(p.panel)
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _e, _w, cx| {
                            this.view = View::Settings;
                            this.settings_tab = SettingsTab::Docs;
                            this.reload();
                            cx.notify();
                        }))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(ui::SP_2))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(p.accent)
                                        .child(hit.project_key),
                                )
                                .child(div().text_sm().text_color(p.text).child(hit.doc.title)),
                        )
                        .child(div().text_xs().text_color(p.text_3).child(preview)),
                );
            }
            blocks.push(section.into_any_element());
        }
        if !results.chat_messages.is_empty() {
            let mut section = div()
                .flex()
                .flex_col()
                .gap(px(ui::SP_2))
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(p.text_3)
                        .child(format!("聊天（{}）", results.chat_messages.len())),
                );
            for hit in results.chat_messages {
                let tid = hit.thread_id;
                let preview: String = hit.message.body.chars().take(120).collect();
                section = section.child(
                    div()
                        .id(ElementId::from(format!("search-chat-{}", hit.message.id)))
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .px(px(ui::SP_3))
                        .py(px(ui::SP_2))
                        .rounded(px(ui::RADIUS))
                        .border_1()
                        .border_color(p.line)
                        .bg(p.panel)
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _e, _w, cx| {
                            this.view = View::Chat;
                            this.open_thread(tid, cx);
                        }))
                        .child(
                            div()
                                .text_xs()
                                .text_color(p.accent)
                                .child(hit.thread_title),
                        )
                        .child(div().text_sm().text_color(p.text_2).child(preview)),
                );
            }
            blocks.push(section.into_any_element());
        }
        if !results.comments.is_empty() {
            let mut section = div()
                .flex()
                .flex_col()
                .gap(px(ui::SP_2))
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(p.text_3)
                        .child(format!("评论（{}）", results.comments.len())),
                );
            for hit in results.comments {
                let issue_id = hit.issue_id;
                let comment_id = hit.comment.id;
                let preview: String = hit.comment.body.chars().take(120).collect();
                section = section.child(
                    div()
                        .id(ElementId::from(format!("search-comment-{}", comment_id)))
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .px(px(ui::SP_3))
                        .py(px(ui::SP_2))
                        .rounded(px(ui::RADIUS))
                        .border_1()
                        .border_color(p.line)
                        .bg(p.panel)
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _e, _w, cx| {
                            this.open_search_comment(issue_id, cx);
                        }))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(ui::SP_2))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(p.accent)
                                        .child(hit.issue_key),
                                )
                                .child(div().text_xs().text_color(p.text_3).child(hit.issue_title)),
                        )
                        .child(div().text_sm().text_color(p.text_2).child(preview)),
                );
            }
            blocks.push(section.into_any_element());
        }
        if !results.projects.is_empty() {
            let mut section = div()
                .flex()
                .flex_col()
                .gap(px(ui::SP_2))
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(p.text_3)
                        .child(format!("项目（{}）", results.projects.len())),
                );
            for project in results.projects {
                let pid = project.id;
                section = section.child(
                    div()
                        .id(ElementId::from(format!("search-project-{}", pid)))
                        .flex()
                        .items_center()
                        .gap(px(ui::SP_3))
                        .px(px(ui::SP_3))
                        .py(px(ui::SP_2))
                        .rounded(px(ui::RADIUS))
                        .border_1()
                        .border_color(p.line)
                        .bg(p.panel)
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _e, _w, cx| {
                            this.view = View::Settings;
                            this.settings_tab = SettingsTab::Projects;
                            this.reload();
                            cx.notify();
                        }))
                        .child(
                            div()
                                .text_xs()
                                .text_color(p.accent)
                                .child(project.key),
                        )
                        .child(div().text_sm().text_color(p.text).child(project.name)),
                );
            }
            blocks.push(section.into_any_element());
        }
        if !results.agents.is_empty() {
            let mut section = div()
                .flex()
                .flex_col()
                .gap(px(ui::SP_2))
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(p.text_3)
                        .child(format!("智能体（{}）", results.agents.len())),
                );
            for agent in results.agents {
                let aid = agent.id;
                section = section.child(
                    div()
                        .id(ElementId::from(format!("search-agent-{}", aid)))
                        .flex()
                        .items_center()
                        .gap(px(ui::SP_3))
                        .px(px(ui::SP_3))
                        .py(px(ui::SP_2))
                        .rounded(px(ui::RADIUS))
                        .border_1()
                        .border_color(p.line)
                        .bg(p.panel)
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _e, _w, cx| {
                            this.view = View::Agents;
                            this.reload();
                            cx.notify();
                        }))
                        .child(div().text_sm().text_color(p.text).child(agent.name))
                        .child(div().text_xs().text_color(p.text_3).child(agent.provider)),
                );
            }
            blocks.push(section.into_any_element());
        }
        if !results.skills.is_empty() {
            let mut section = div()
                .flex()
                .flex_col()
                .gap(px(ui::SP_2))
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(p.text_3)
                        .child(format!("技能（{}）", results.skills.len())),
                );
            for skill in results.skills {
                let sid = skill.id;
                section = section.child(
                    div()
                        .id(ElementId::from(format!("search-skill-{}", sid)))
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .px(px(ui::SP_3))
                        .py(px(ui::SP_2))
                        .rounded(px(ui::RADIUS))
                        .border_1()
                        .border_color(p.line)
                        .bg(p.panel)
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _e, _w, cx| {
                            this.view = View::Settings;
                            this.settings_tab = SettingsTab::Skills;
                            this.reload();
                            cx.notify();
                        }))
                        .child(div().text_sm().text_color(p.text).child(skill.name))
                        .child(
                            div()
                                .text_xs()
                                .text_color(p.text_3)
                                .child(skill.description),
                        ),
                );
            }
            blocks.push(section.into_any_element());
        }
        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_y_scrollbar()
            .flex()
            .flex_col()
            .gap(px(ui::SP_4))
            .px(px(ui::SP_6))
            .py(px(ui::SP_5))
            .children(blocks)
            .into_any_element()
    }

    fn render_agents(&mut self, p: &Palette, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        let mut cards: Vec<gpui_kit::AnyElement> = Vec::new();
        for a in &self.agents {
            let active = self.agent_active(a.id);
            let ratio = if a.max_concurrency > 0 {
                active as f32 / a.max_concurrency as f32
            } else {
                0.
            };
            let (dot, label) = match a.status {
                teamai_core::agent::AgentStatus::Busy => (p.accent, "忙碌"),
                teamai_core::agent::AgentStatus::Idle => (p.ok, "空闲"),
                teamai_core::agent::AgentStatus::Offline => (p.neutral, "离线"),
                teamai_core::agent::AgentStatus::Disabled => (p.text_3, "已停用"),
            };
            let agent_id = a.id;
            let edit_id = a.id.to_string();
            let del_id = a.id.to_string();
            let disabled = a.status == teamai_core::agent::AgentStatus::Disabled;
            cards.push(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(ui::SP_3))
                    .p(px(ui::SP_5))
                    .rounded(px(ui::RADIUS_LG))
                    .border_1()
                    .border_color(p.line)
                    .bg(p.panel)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(ui::SP_3))
                            .child(avatar(&a.name, true, p))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                            .child(a.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(ui::SP_1))
                                            .text_xs()
                                            .text_color(dot)
                                            .child(icon(IconName::CircleDot, dot, 11.))
                                            .child(label.to_string()),
                                    ),
                            )
                            .child(div().flex_1())
                            .child(
                                Button::new(ElementId::from(format!("agent-toggle-{agent_id}")))
                                    .compact()
                                    .label(if disabled { "启用" } else { "停用" })
                                    .on_click(cx.listener(move |this, _e, _w, cx| {
                                        this.toggle_agent(agent_id);
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new(ElementId::from(format!("agent-edit-{agent_id}")))
                                    .compact()
                                    .label("编辑")
                                    .on_click(cx.listener(move |this, _e, _w, cx| {
                                        this.open_manage(
                                            ManageKind::Agent,
                                            Some(edit_id.clone()),
                                            cx,
                                        );
                                    })),
                            )
                            .child(
                                Button::new(ElementId::from(format!("agent-del-{agent_id}")))
                                    .compact()
                                    .danger()
                                    .label("删除")
                                    .on_click(cx.listener(move |this, _e, _w, cx| {
                                        this.delete_manage(ManageKind::Agent, &del_id);
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(ui::SP_6))
                            .text_xs()
                            .text_color(p.text_3)
                            .child(format!("provider {}", a.provider))
                            .child(format!("并发 {active}/{}", a.max_concurrency)),
                    )
                    .child(
                        div()
                            .h(px(4.))
                            .rounded_full()
                            .bg(p.line)
                            .overflow_hidden()
                            .child(
                                div()
                                    .h(px(4.))
                                    .w(px(180. * ratio.clamp(0., 1.)))
                                    .rounded_full()
                                    .bg(p.accent),
                            ),
                    )
                    .into_any_element());
        }
        if cards.is_empty() {
            cards.push(
                div()
                    .p(px(ui::SP_5))
                    .text_sm()
                    .text_color(p.text_3)
                    .child("（还没有智能体）")
                    .into_any_element());
        }

        div()
            .flex_1()
            .min_h_0()
            .overflow_y_scrollbar()
            .p(px(ui::SP_5))
            .child(
                div()
                    .max_w(px(880.))
                    .mx_auto()
                    .flex()
                    .flex_col()
                    .gap(px(ui::SP_4))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(ui::SP_3))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .child(
                                        div()
                                            .text_lg()
                                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                            .child("智能体"),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(p.text_3)
                                            .child("可用的 agent CLI 与它们当前的负载"),
                                    ),
                            )
                            .child(
                                Button::new("agent-new")
                                    .primary()
                                    .label("新建智能体")
                                    .on_click(cx.listener(|this, _e, _w, cx| {
                                        this.open_manage(ManageKind::Agent, None, cx);
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(ui::SP_4))
                            .children(cards),
                    ),
            )
            .into_any_element()
    }

    // ------------------------------------------------------------ 管理模态

    /// 新建或编辑一个配置对象。
    fn render_manage(&mut self, p: &Palette, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        let Some(form) = self.manage.clone() else {
            return div().into_any_element();
        };
        let kind = form.kind;
        let editing = form.target.is_some()
            && kind != ManageKind::Relation
            && kind != ManageKind::Parent
            && kind != ManageKind::PullRequest;
        let title = if editing {
            format!("编辑{}", kind.label())
        } else {
            kind.create_verb().to_string()
        };

        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(ui::SP_4))
            .child(
                div()
                    .text_lg()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .child(title),
            );

        // 名字（文档叫标题）
        if let Some(state) = form.name.clone() {
            let name_label = match kind {
                ManageKind::Issue => "标题",
                ManageKind::Comment => "评论正文",
                ManageKind::Relation => "目标任务 KEY",
                ManageKind::Parent => "父任务 KEY",
                ManageKind::PullRequest => "代码平台",
                ManageKind::Doc => "标题",
                ManageKind::State => "状态列名",
                ManageKind::Property => "属性名",
                ManageKind::View => "视图名",
                ManageKind::BatchIssue => "状态（留空不改）",
                ManageKind::PropertyValue => "值",
                ManageKind::Invite => "邮箱",
                ManageKind::AgentAccess => "成员",
                ManageKind::Token => "成员",
                ManageKind::ProjectAccess => "成员",
                ManageKind::Workspace => "名称",
                _ => "名字",
            };
            body = body.child(field_label(name_label, p)).child(
                div()
                    .h(px(ui::INPUT_H))
                    .flex()
                    .items_center()
                    .px(px(ui::SP_3))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(p.line)
                    .bg(p.panel_2)
                    .child(TextInput::new(&state).w_full()),
            );
        }

        // 短字段：项目短码 / 标签颜色 / 智能体 provider
        let (sub_label, _) = match kind {
            ManageKind::Member => ("邮箱", ""),
            ManageKind::Integration => ("实例地址", ""),
            ManageKind::Channel => ("群/频道", ""),
            ManageKind::Project => ("短码", ""),
            ManageKind::Doc => ("项目短码", ""),
            ManageKind::State => ("颜色（#RRGGBB）", ""),
            ManageKind::Label => ("颜色", ""),
            ManageKind::Property => ("类型", ""),
            ManageKind::View => ("可见范围（private/workspace）", ""),
            ManageKind::BatchIssue => ("负责人（名字/我/none，留空不改）", ""),
            ManageKind::Relation => ("关系类型", ""),
            ManageKind::PullRequest => ("PR 编号", ""),
            ManageKind::Agent => ("provider", ""),
            ManageKind::Squad => ("描述", ""),
            ManageKind::AgentAccess => ("智能体", ""),
            ManageKind::Token => ("令牌说明", ""),
            ManageKind::ProjectAccess => ("项目短码", ""),
            ManageKind::Workspace => ("短名（slug）", ""),
            _ => ("", ""),
        };
        if !sub_label.is_empty()
            && let Some(state) = form.sub.clone()
        {
            body = body.child(field_label(sub_label, p)).child(
                div()
                    .h(px(ui::INPUT_H))
                    .flex()
                    .items_center()
                    .px(px(ui::SP_3))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(p.line)
                    .bg(p.panel_2)
                    .child(TextInput::new(&state).w_full()),
            );
        }

        // 正文：技能正文 / Autopilot 提示词 / 智能体系统提示词
        let (text_label, _) = match kind {
            ManageKind::Channel => ("配置 JSON（可选）", ""),
            ManageKind::Integration => ("配置 JSON（可选）", ""),
            ManageKind::Issue => ("任务描述", ""),
            ManageKind::Skill => ("技能正文", ""),
            ManageKind::Doc => ("文档正文", ""),
            ManageKind::PullRequest => ("PR 链接 URL", ""),
            ManageKind::Autopilot => ("提示词", ""),
            ManageKind::Agent => ("系统提示词", ""),
            ManageKind::Project => ("项目描述", ""),
            ManageKind::Property => ("属性说明（可选）", ""),
            ManageKind::View => ("筛选 query JSON（对象）", ""),
            ManageKind::BatchIssue => ("优先级（none/low/medium/high/urgent，留空不改）", ""),
            _ => ("", ""),
        };
        if !text_label.is_empty()
            && let Some(state) = form.text.clone()
        {
            body = body.child(field_label(text_label, p)).child(Textarea::new(&state));
        }

        // 项目：仓库地址 + 默认分支
        if kind == ManageKind::Issue {
            if let Some(state) = form.extra_a.clone() {
                body = body.child(field_label("截止日期（YYYY-MM-DD，可选）", p)).child(
                    div()
                        .h(px(ui::INPUT_H))
                        .flex()
                        .items_center()
                        .px(px(ui::SP_3))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(p.line)
                        .bg(p.panel_2)
                        .child(TextInput::new(&state).w_full()),
                );
            }
            if let Some(state) = form.extra_b.clone() {
                body = body.child(field_label("预估点数（可选）", p)).child(
                    div()
                        .h(px(ui::INPUT_H))
                        .flex()
                        .items_center()
                        .px(px(ui::SP_3))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(p.line)
                        .bg(p.panel_2)
                        .child(TextInput::new(&state).w_full()),
                );
            }
            if let Some(state) = form.extra_c.clone() {
                body = body.child(field_label("子任务阶段（可选，正整数，留空为未分组）", p)).child(
                    div()
                        .h(px(ui::INPUT_H))
                        .flex()
                        .items_center()
                        .px(px(ui::SP_3))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(p.line)
                        .bg(p.panel_2)
                        .child(TextInput::new(&state).w_full()),
                );
            }
        }

        // 项目：仓库地址 + 默认分支
        if kind == ManageKind::Property {
            if let Some(state) = form.extra_a.clone() {
                body = body.child(field_label("选项（仅单选/多选，Name:#color，逗号分隔）", p)).child(
                    div()
                        .h(px(ui::INPUT_H))
                        .flex()
                        .items_center()
                        .px(px(ui::SP_3))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(p.line)
                        .bg(p.panel_2)
                        .child(TextInput::new(&state).w_full()),
                );
            }
            if let Some(state) = form.extra_b.clone() {
                body = body.child(field_label("图标标识（可选）", p)).child(
                    div()
                        .h(px(ui::INPUT_H))
                        .flex()
                        .items_center()
                        .px(px(ui::SP_3))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(p.line)
                        .bg(p.panel_2)
                        .child(TextInput::new(&state).w_full()),
                );
            }
        }
        if kind == ManageKind::PropertyValue {
            body = body
                .child(field_label("属性", p))
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .child(form.prefill.sub.clone()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(p.text_3)
                        .child("多值用逗号分隔（或 JSON 数组），复选框 true/false，日期 YYYY-MM-DD；选项和成员可填名字"),
                );
        }
        if kind == ManageKind::View {
            for (label, state) in [
                ("范围（workspace/my/project）", form.extra_a.clone()),
                (
                    "项目（项目视图用短码/名字/编号）",
                    form.extra_b.clone(),
                ),
                (
                    "范围变体（assigned/created/involved/any/members/agents，none 清空）",
                    form.extra_c.clone(),
                ),
                (
                    "展示 display JSON（对象，viewMode=list/board/table/gantt/swimlane）",
                    form.extra_d.clone(),
                ),
            ] {
                if let Some(state) = state {
                    body = body.child(field_label(label, p)).child(
                        div()
                            .h(px(ui::INPUT_H))
                            .flex()
                            .items_center()
                            .px(px(ui::SP_3))
                            .rounded(px(8.))
                            .border_1()
                            .border_color(p.line)
                            .bg(p.panel_2)
                            .child(TextInput::new(&state).w_full()),
                    );
                }
            }
        }
        if kind == ManageKind::BatchIssue {
            for (label, state) in [
                ("项目（短码/名字/none，留空不改）", form.extra_a.clone()),
                ("小队（名字/none，留空不改）", form.extra_b.clone()),
                ("阶段（正整数/none，留空不改）", form.extra_c.clone()),
                (
                    "标签增减（+标签 添加，-标签 移除，逗号分隔，留空不改）",
                    form.extra_d.clone(),
                ),
            ] {
                if let Some(state) = state {
                    body = body.child(field_label(label, p)).child(
                        div()
                            .h(px(ui::INPUT_H))
                            .flex()
                            .items_center()
                            .px(px(ui::SP_3))
                            .rounded(px(8.))
                            .border_1()
                            .border_color(p.line)
                            .bg(p.panel_2)
                            .child(TextInput::new(&state).w_full()),
                    );
                }
            }
        }

        if kind == ManageKind::Project {
            if let Some(state) = form.extra_a.clone() {
                body = body.child(field_label("仓库地址（可选）", p)).child(
                    div()
                        .h(px(ui::INPUT_H))
                        .flex()
                        .items_center()
                        .px(px(ui::SP_3))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(p.line)
                        .bg(p.panel_2)
                        .child(TextInput::new(&state).w_full()),
                );
            }
            if let Some(state) = form.extra_b.clone() {
                body = body.child(field_label("默认分支", p)).child(
                    div()
                        .h(px(ui::INPUT_H))
                        .flex()
                        .items_center()
                        .px(px(ui::SP_3))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(p.line)
                        .bg(p.panel_2)
                        .child(TextInput::new(&state).w_full()),
                );
            }
            if let Some(state) = form.extra_c.clone() {
                body = body.child(field_label("工作流状态（逗号分隔；留空使用工作区默认）", p)).child(
                    div()
                        .h(px(ui::INPUT_H))
                        .flex()
                        .items_center()
                        .px(px(ui::SP_3))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(p.line)
                        .bg(p.panel_2)
                        .child(TextInput::new(&state).w_full()),
                );
            }
        }

        if kind == ManageKind::State
            && form.target.is_none()
            && let Some(state) = form.extra_a.clone()
        {
            body = body.child(field_label("类别（backlog/todo/in_progress/in_review/done/cancelled）", p)).child(
                div()
                    .h(px(ui::INPUT_H))
                    .flex()
                    .items_center()
                    .px(px(ui::SP_3))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(p.line)
                    .bg(p.panel_2)
                    .child(TextInput::new(&state).w_full()),
            );
        }

        // 智能体：模型 + 并发
        if kind == ManageKind::Agent {
            if let Some(state) = form.extra_a.clone() {
                body = body.child(field_label("模型", p)).child(
                    div()
                        .h(px(ui::INPUT_H))
                        .flex()
                        .items_center()
                        .px(px(ui::SP_3))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(p.line)
                        .bg(p.panel_2)
                        .child(TextInput::new(&state).w_full()),
                );
            }
            if let Some(state) = form.extra_b.clone() {
                body = body.child(field_label("并发数", p)).child(
                    div()
                        .h(px(ui::INPUT_H))
                        .flex()
                        .items_center()
                        .px(px(ui::SP_3))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(p.line)
                        .bg(p.panel_2)
                        .child(TextInput::new(&state).w_full()),
                );
            }
            if let Some(state) = form.extra_c.clone() {
                body = body.child(field_label("Thinking 级别（如 low/medium/high，留空用默认）", p)).child(
                    div()
                        .h(px(ui::INPUT_H))
                        .flex()
                        .items_center()
                        .px(px(ui::SP_3))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(p.line)
                        .bg(p.panel_2)
                        .child(TextInput::new(&state).w_full()),
                );
            }
            if let Some(state) = form.extra_d.clone() {
                body = body.child(field_label("MCP 配置（JSON，可选）", p)).child(
                    div()
                        .h(px(ui::INPUT_H))
                        .flex()
                        .items_center()
                        .px(px(ui::SP_3))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(p.line)
                        .bg(p.panel_2)
                        .child(TextInput::new(&state).w_full()),
                );
            }
            let current = form.agent_runtime;
            let remote_runtimes: Vec<_> = self
                .runtimes
                .iter()
                .filter(|r| r.kind != teamai_core::agent::RuntimeKind::Local)
                .cloned()
                .collect();
            if !remote_runtimes.is_empty() {
                let mut row = div().flex().flex_wrap().items_center().gap(px(ui::SP_2));
                let local_on = current.is_none();
                row = row.child(
                    div()
                        .id(ElementId::from("manage-agent-runtime-local"))
                        .flex()
                        .items_center()
                        .px(px(ui::SP_3))
                        .py(px(3.))
                        .rounded_full()
                        .border_1()
                        .border_color(if local_on { p.accent } else { p.line })
                        .bg(if local_on { p.accent_soft } else { p.panel_2 })
                        .text_xs()
                        .text_color(if local_on { p.accent } else { p.text_2 })
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _e, _w, cx| {
                            if let Some(f) = this.manage.as_mut() {
                                f.agent_runtime = None;
                            }
                            cx.notify();
                        }))
                        .child("本机（默认）"),
                );
                for r in remote_runtimes {
                    let on = current == Some(r.id);
                    let rid = r.id;
                    row = row.child(
                        div()
                            .id(ElementId::from(format!("manage-agent-runtime-{}", rid)))
                            .flex()
                            .items_center()
                            .px(px(ui::SP_3))
                            .py(px(3.))
                            .rounded_full()
                            .border_1()
                            .border_color(if on { p.accent } else { p.line })
                            .bg(if on { p.accent_soft } else { p.panel_2 })
                            .text_xs()
                            .text_color(if on { p.accent } else { p.text_2 })
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _e, _w, cx| {
                                if let Some(f) = this.manage.as_mut() {
                                    f.agent_runtime = Some(rid);
                                }
                                cx.notify();
                            }))
                            .child(format!("{}（远程）", r.name)),
                    );
                }
                body = body.child(field_label("运行位置", p)).child(row);
            }
        }

        // 任务编辑：优先级点选
        if kind == ManageKind::Issue {
            let current = form.priority.unwrap_or(IssuePriority::None);
            let mut row = div().flex().flex_wrap().items_center().gap(px(ui::SP_2));
            for choice in IssuePriority::ALL {
                let on = current == choice;
                row = row.child(
                    div()
                        .id(ElementId::from(format!("manage-priority-{:?}", choice)))
                        .flex()
                        .items_center()
                        .px(px(ui::SP_3))
                        .py(px(3.))
                        .rounded_full()
                        .border_1()
                        .border_color(if on { p.accent } else { p.line })
                        .bg(if on { p.accent_soft } else { p.panel_2 })
                        .text_xs()
                        .text_color(if on { p.accent } else { p.text_2 })
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _e, _w, cx| {
                            if let Some(f) = this.manage.as_mut() {
                                f.priority = Some(choice);
                            }
                            cx.notify();
                        }))
                        .child(choice.label()),
                );
            }
            body = body.child(field_label("优先级", p)).child(row);
        }

        // 成员：角色点选
        if kind == ManageKind::Member || kind == ManageKind::Invite {
            let current = form.role.unwrap_or(Role::Member);
            let mut row = div().flex().flex_wrap().items_center().gap(px(ui::SP_2));
            for role in [Role::Owner, Role::Admin, Role::Member, Role::Viewer] {
                let on = current == role;
                row = row.child(
                    div()
                        .id(ElementId::from(format!("manage-role-{:?}", role)))
                        .flex()
                        .items_center()
                        .px(px(ui::SP_3))
                        .py(px(3.))
                        .rounded_full()
                        .border_1()
                        .border_color(if on { p.accent } else { p.line })
                        .bg(if on { p.accent_soft } else { p.panel_2 })
                        .text_xs()
                        .text_color(if on { p.accent } else { p.text_2 })
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _e, _w, cx| {
                            if let Some(f) = this.manage.as_mut() {
                                f.role = Some(role);
                            }
                            cx.notify();
                        }))
                        .child(role.label()),
                );
            }
            body = body.child(field_label("角色", p)).child(row);
        }

        // 项目访问白名单：访问级别点选
        if kind == ManageKind::ProjectAccess {
            let current = form.access_level.unwrap_or(AccessLevel::Read);
            let mut row = div().flex().flex_wrap().items_center().gap(px(ui::SP_2));
            for level in [AccessLevel::Read, AccessLevel::Write, AccessLevel::Admin] {
                let on = current == level;
                row = row.child(
                    div()
                        .id(ElementId::from(format!("manage-access-{:?}", level)))
                        .flex()
                        .items_center()
                        .px(px(ui::SP_3))
                        .py(px(3.))
                        .rounded_full()
                        .border_1()
                        .border_color(if on { p.accent } else { p.line })
                        .bg(if on { p.accent_soft } else { p.panel_2 })
                        .text_xs()
                        .text_color(if on { p.accent } else { p.text_2 })
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _e, _w, cx| {
                            if let Some(f) = this.manage.as_mut() {
                                f.access_level = Some(level);
                            }
                            cx.notify();
                        }))
                        .child(level.label()),
                );
            }
            body = body.child(field_label("访问级别", p)).child(row);
        }

        // 集成：代码托管类型点选
        if kind == ManageKind::Integration {
            let current = form.integration_kind.unwrap_or(IntegrationKind::GitHub);
            let mut row = div().flex().flex_wrap().items_center().gap(px(ui::SP_2));
            for choice in [
                IntegrationKind::GitHub,
                IntegrationKind::GitLab,
                IntegrationKind::Gitea,
                IntegrationKind::Forgejo,
            ] {
                let on = current == choice;
                row = row.child(
                    div()
                        .id(ElementId::from(format!("manage-integration-{:?}", choice)))
                        .flex()
                        .items_center()
                        .px(px(ui::SP_3))
                        .py(px(3.))
                        .rounded_full()
                        .border_1()
                        .border_color(if on { p.accent } else { p.line })
                        .bg(if on { p.accent_soft } else { p.panel_2 })
                        .text_xs()
                        .text_color(if on { p.accent } else { p.text_2 })
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _e, _w, cx| {
                            if let Some(f) = this.manage.as_mut() {
                                f.integration_kind = Some(choice);
                            }
                            cx.notify();
                        }))
                        .child(choice.label()),
                );
            }
            body = body.child(field_label("代码托管", p)).child(row);
        }

        // 渠道：聊天平台类型点选
        if kind == ManageKind::Channel {
            let current = form.channel_kind.unwrap_or(ChannelKind::Slack);
            let mut row = div().flex().flex_wrap().items_center().gap(px(ui::SP_2));
            for choice in ChannelKind::ALL {
                let on = current == choice;
                row = row.child(
                    div()
                        .id(ElementId::from(format!("manage-channel-{:?}", choice)))
                        .flex()
                        .items_center()
                        .px(px(ui::SP_3))
                        .py(px(3.))
                        .rounded_full()
                        .border_1()
                        .border_color(if on { p.accent } else { p.line })
                        .bg(if on { p.accent_soft } else { p.panel_2 })
                        .text_xs()
                        .text_color(if on { p.accent } else { p.text_2 })
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _e, _w, cx| {
                            if let Some(f) = this.manage.as_mut() {
                                f.channel_kind = Some(choice);
                            }
                            cx.notify();
                        }))
                        .child(choice.label()),
                );
            }
            body = body.child(field_label("聊天平台", p)).child(row);
        }

        if kind == ManageKind::Integration || kind == ManageKind::Channel {
            let on = form.enabled;
            body = body.child(field_label("启用状态", p)).child(
                div()
                    .id(ElementId::from("manage-enabled"))
                    .flex()
                    .items_center()
                    .px(px(ui::SP_3))
                    .py(px(3.))
                    .rounded_full()
                    .border_1()
                    .border_color(if on { p.accent } else { p.line })
                    .bg(if on { p.accent_soft } else { p.panel_2 })
                    .text_xs()
                    .text_color(if on { p.accent } else { p.text_2 })
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _e, _w, cx| {
                        if let Some(f) = this.manage.as_mut() {
                            f.enabled = !f.enabled;
                        }
                        cx.notify();
                    }))
                    .child(if on { "已启用" } else { "已停用（点击启用）" }),
            );
        }

        if kind == ManageKind::Channel
            && let Some(id) = form
                .target
                .as_ref()
                .and_then(|s| s.parse::<teamai_core::ids::ChannelId>().ok())
        {
            body = body.child(
                Button::new("manage-channel-test")
                    .compact()
                    .label("发送测试消息（使用已保存配置）")
                    .on_click(cx.listener(move |this, _e, _w, cx| {
                        this.test_channel(id);
                        cx.notify();
                    })),
            );
        }

        // Autopilot：cron + 交给谁
        if kind == ManageKind::Autopilot {
            if let Some(state) = form.extra_a.clone() {
                body = body.child(field_label("cron（填了走定时；留空看 Webhook 开关）", p)).child(
                    div()
                        .h(px(ui::INPUT_H))
                        .flex()
                        .items_center()
                        .px(px(ui::SP_3))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(p.line)
                        .bg(p.panel_2)
                        .child(TextInput::new(&state).w_full()),
                );
            }
            let webhook_on = form.webhook;
            body = body
                .child(field_label("触发方式", p))
                .child(
                    div()
                        .id(ElementId::from("manage-webhook"))
                        .flex()
                        .items_center()
                        .gap(px(ui::SP_2))
                        .px(px(ui::SP_3))
                        .py(px(3.))
                        .rounded_full()
                        .border_1()
                        .border_color(if webhook_on { p.accent } else { p.line })
                        .bg(if webhook_on { p.accent_soft } else { p.panel_2 })
                        .text_xs()
                        .text_color(if webhook_on { p.accent } else { p.text_2 })
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _e, _w, cx| {
                            if let Some(f) = this.manage.as_mut() {
                                f.webhook = !f.webhook;
                            }
                            cx.notify();
                        }))
                        .child(if webhook_on {
                            "Webhook 触发（已开启）"
                        } else {
                            "Webhook 触发（未开启，点击开启）"
                        }),
                );
            if webhook_on
                && let Some(state) = form.extra_b.clone()
            {
                body = body
                    .child(field_label("Webhook 密钥（留空自动生成）", p))
                    .child(
                        div()
                            .h(px(ui::INPUT_H))
                            .flex()
                            .items_center()
                            .px(px(ui::SP_3))
                            .rounded(px(8.))
                            .border_1()
                            .border_color(p.line)
                            .bg(p.panel_2)
                            .child(TextInput::new(&state).w_full()),
                    );
            }
            if !self.agents.is_empty() {
                let mut row = div().flex().flex_wrap().items_center().gap(px(ui::SP_2));
                for a in self.agents.clone() {
                    let on = form.agent == Some(a.id);
                    let id = a.id;
                    row = row.child(
                        div()
                            .id(ElementId::from(format!("manage-agent-{}", id)))
                            .flex()
                            .items_center()
                            .gap(px(ui::SP_2))
                            .px(px(ui::SP_3))
                            .py(px(3.))
                            .rounded_full()
                            .border_1()
                            .border_color(if on { p.accent } else { p.line })
                            .bg(if on { p.accent_soft } else { p.panel_2 })
                            .text_xs()
                            .text_color(if on { p.accent } else { p.text_2 })
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _e, _w, cx| {
                                let on = this
                                    .manage
                                    .as_ref()
                                    .and_then(|f| f.agent)
                                    .map(|cur| cur == id)
                                    .unwrap_or(false);
                                if let Some(f) = this.manage.as_mut() {
                                    f.agent = if on { None } else { Some(id) };
                                }
                                cx.notify();
                            }))
                            .child(avatar(&a.name, true, p))
                            .child(a.name.clone()),
                    );
                }
                body = body.child(field_label("交给智能体", p)).child(row);
            }
            if !self.squads.is_empty() {
                let mut row = div().flex().flex_wrap().items_center().gap(px(ui::SP_2));
                for s in self.squads.clone() {
                    let on = form.squad == Some(s.id);
                    let id = s.id;
                    row = row.child(
                        div()
                            .id(ElementId::from(format!("manage-squad-{}", id)))
                            .flex()
                            .items_center()
                            .gap(px(ui::SP_2))
                            .px(px(ui::SP_3))
                            .py(px(3.))
                            .rounded_full()
                            .border_1()
                            .border_color(if on { p.accent } else { p.line })
                            .bg(if on { p.accent_soft } else { p.panel_2 })
                            .text_xs()
                            .text_color(if on { p.accent } else { p.text_2 })
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _e, _w, cx| {
                                let on = this
                                    .manage
                                    .as_ref()
                                    .and_then(|f| f.squad)
                                    .map(|cur| cur == id)
                                    .unwrap_or(false);
                                if let Some(f) = this.manage.as_mut() {
                                    f.squad = if on { None } else { Some(id) };
                                }
                                cx.notify();
                            }))
                            .child(s.name.clone()),
                    );
                }
                body = body
                    .child(field_label("或者挂给小队（没指定智能体时由队长接活）", p))
                    .child(row);
            }
        }

        // 小队：队长 + 成员（点选 chip，可多选）
        if kind == ManageKind::Squad {
            let members = self.members.clone();
            if members.is_empty() {
                body = body
                    .child(field_label("队长与成员", p))
                    .child(div().text_xs().text_color(p.text_3).child("还没有成员"));
            } else {
                let mut leader_row = div().flex().flex_wrap().items_center().gap(px(ui::SP_2));
                for m in members.clone() {
                    let on = form.leader == Some(m.id);
                    let id = m.id;
                    leader_row = leader_row.child(
                        div()
                            .id(ElementId::from(format!("squad-leader-{}", id)))
                            .flex()
                            .items_center()
                            .gap(px(ui::SP_2))
                            .px(px(ui::SP_3))
                            .py(px(3.))
                            .rounded_full()
                            .border_1()
                            .border_color(if on { p.accent } else { p.line })
                            .bg(if on { p.accent_soft } else { p.panel_2 })
                            .text_xs()
                            .text_color(if on { p.accent } else { p.text_2 })
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _e, _w, cx| {
                                if let Some(f) = this.manage.as_mut() {
                                    f.leader = if f.leader == Some(id) { None } else { Some(id) };
                                    if let Some(leader) = f.leader
                                        && !f.members.contains(&leader)
                                    {
                                        f.members.push(leader);
                                    }
                                }
                                cx.notify();
                            }))
                            .child(avatar(&m.name, m.is_agent(), p))
                            .child(m.name.clone()),
                    );
                }
                body = body.child(field_label("队长（再点一次取消）", p)).child(leader_row);

                let mut member_row = div().flex().flex_wrap().items_center().gap(px(ui::SP_2));
                for m in members {
                    let on = form.members.contains(&m.id);
                    let id = m.id;
                    member_row = member_row.child(
                        div()
                            .id(ElementId::from(format!("squad-member-{}", id)))
                            .flex()
                            .items_center()
                            .gap(px(ui::SP_2))
                            .px(px(ui::SP_3))
                            .py(px(3.))
                            .rounded_full()
                            .border_1()
                            .border_color(if on { p.accent } else { p.line })
                            .bg(if on { p.accent_soft } else { p.panel_2 })
                            .text_xs()
                            .text_color(if on { p.accent } else { p.text_2 })
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _e, _w, cx| {
                                if let Some(f) = this.manage.as_mut() {
                                    if let Some(pos) = f.members.iter().position(|x| *x == id) {
                                        f.members.remove(pos);
                                        if f.leader == Some(id) {
                                            f.leader = None;
                                        }
                                    } else {
                                        f.members.push(id);
                                    }
                                }
                                cx.notify();
                            }))
                            .child(avatar(&m.name, m.is_agent(), p))
                            .child(m.name.clone()),
                    );
                }
                body = body.child(field_label("成员（队长自动算成员）", p)).child(member_row);
            }
        }

        let form_panel = div()
            .w(px(560.))
            .max_h(px(720.))
            .flex()
            .flex_col()
            .gap(px(ui::SP_4))
            .p(px(ui::SP_5))
            .rounded(px(ui::RADIUS_LG))
            .border_1()
            .border_color(p.line)
            .bg(p.panel)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .gap(px(ui::SP_4))
                    .overflow_y_scrollbar()
                    .child(body),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .justify_end()
                    .gap(px(ui::SP_2))
                    .child(
                        Button::new("manage-cancel")
                            .label("取消")
                            .on_click(cx.listener(|this, _e, _w, cx| this.close_manage(cx))),
                    )
                    .child(
                        Button::new("manage-submit")
                            .primary()
                            .label("保存")
                            .on_click(cx.listener(|this, _e, _w, cx| this.submit_manage(cx))),
                    ),
            );

        div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(Hsla::from(rgb(0x000000)).alpha(0.55))
            .child(form_panel)
            .into_any_element()
    }

    // ------------------------------------------------------------ 设置

    fn render_settings(&mut self, p: &Palette, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        let ws = self.team.workspace();
        let me = self.team.me();
        let usage = self.team.usage_total().unwrap_or_default();
        let tab = self.settings_tab;

        let mut blocks: Vec<gpui_kit::AnyElement> = Vec::new();
        let mono = cx.theme().mono_font_family.clone();
        let push_block = |title: &str, rows: Vec<(String, String)>, p: &Palette| {
            let mut block = div()
                .flex()
                .flex_col()
                .mb(px(ui::SP_4))
                .rounded(px(ui::RADIUS_LG))
                .border_1()
                .border_color(p.line)
                .bg(p.panel)
                .child(
                    div()
                        .px(px(ui::SP_5))
                        .py(px(ui::SP_4))
                        .border_b_1()
                        .border_color(p.line_soft)
                        .text_sm()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .child(title.to_string()),
                );
            for (k, v) in rows {
                block = block.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(ui::SP_4))
                        .px(px(ui::SP_5))
                        .py(px(ui::SP_3))
                        .border_b_1()
                        .border_color(p.line_soft)
                        .child(
                            div()
                                .w(px(120.))
                                .flex_shrink_0()
                                .text_xs()
                                .text_color(p.text_3)
                                .child(k),
                        )
                        .child(
                            div()
                                .text_xs()
                                .font_family(mono.clone())
                                .text_color(p.text_2)
                                .child(v),
                        ),
                );
            }
            block.into_any_element()
        };

        match tab {
            SettingsTab::Usage => {
                let total = self.usage_total;
                blocks.push(push_block(
                    "工作区用量总览",
                    vec![
                        ("总 Token".into(), total.total_tokens().to_string()),
                        (
                            "输入 / 输出".into(),
                            format!("{} / {}", total.input_tokens, total.output_tokens),
                        ),
                        (
                            "缓存 读 / 写".into(),
                            format!(
                                "{} / {}",
                                total.cache_read_tokens, total.cache_write_tokens
                            ),
                        ),
                        ("成本".into(), format!("${:.4}", total.cost_usd())),
                    ],
                    p,
                ));
                let mut agent_rows: Vec<(String, String)> = self
                    .usage_agents
                    .iter()
                    .map(|a| {
                        (
                            a.name.clone(),
                            format!(
                                "{} tok · 输入 {} · 输出 {} · ${:.4}",
                                a.usage.total_tokens(),
                                a.usage.input_tokens,
                                a.usage.output_tokens,
                                a.usage.cost_usd()
                            ),
                        )
                    })
                    .collect();
                if agent_rows.is_empty() {
                    agent_rows.push(("（还没有智能体）".into(), String::new()));
                }
                blocks.push(push_block("按智能体用量", agent_rows, p));
                let mut issue_rows: Vec<(String, String)> = self
                    .usage_issues
                    .iter()
                    .map(|u| {
                        (
                            format!("{} {}", u.key, u.title),
                            format!(
                                "{} tok · 输入 {} · 输出 {} · ${:.4}",
                                u.usage.total_tokens(),
                                u.usage.input_tokens,
                                u.usage.output_tokens,
                                u.usage.cost_usd()
                            ),
                        )
                    })
                    .collect();
                if issue_rows.is_empty() {
                    issue_rows.push(("（还没有任务用量）".into(), String::new()));
                }
                blocks.push(push_block("按任务用量（最多 10 条）", issue_rows, p));
            }
            SettingsTab::General => {
                blocks.push(push_block(
                    "工作区",
                    vec![
                        ("名称".into(), ws.name.clone()),
                        ("标识".into(), ws.slug.clone()),
                        ("我".into(), format!("{} · {}", me.name, me.role.label())),
                        ("仓库".into(), self.team.repo().display().to_string()),
                        ("任务总数".into(), self.issues.len().to_string()),
                        ("成员".into(), self.members.len().to_string()),
                    ],
                    p,
                ));
                blocks.push(
                    div()
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap(px(ui::SP_2))
                        .child(
                            Button::new(ElementId::from("new-workspace"))
                                .compact()
                                .label("新建工作区")
                                .on_click(cx.listener(|this, _e, _w, cx| {
                                    this.open_manage(ManageKind::Workspace, None, cx);
                                })),
                        )
                        .child(
                            Button::new(ElementId::from("edit-workspace"))
                                .compact()
                                .label("编辑工作区")
                                .on_click(cx.listener(|this, _e, _w, cx| {
                                    let id = this.team.workspace().id.to_string();
                                    this.open_manage(ManageKind::Workspace, Some(id), cx);
                                })),
                        )
                        .into_any_element(),
                );
                if !self.workspaces.is_empty() {
                    let current_id = self.team.workspace().id;
                    let mut list = div()
                        .flex()
                        .flex_col()
                        .mb(px(ui::SP_4))
                        .rounded(px(ui::RADIUS_LG))
                        .border_1()
                        .border_color(p.line)
                        .bg(p.panel)
                        .child(
                            div()
                                .px(px(ui::SP_5))
                                .py(px(ui::SP_4))
                                .border_b_1()
                                .border_color(p.line_soft)
                                .text_sm()
                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                .child("切换工作区"),
                        );
                    for w in self.workspaces.clone() {
                        let on = w.id == current_id;
                        let slug = w.slug.clone();
                        let wid = w.id;
                        let confirming_delete = self.confirm_delete_workspace == Some(wid);
                        let title = format!("{}（{}）", w.name, w.slug);
                        let mut row = div()
                            .flex()
                            .items_center()
                            .gap(px(ui::SP_3))
                            .px(px(ui::SP_5))
                            .py(px(ui::SP_3))
                            .border_b_1()
                            .border_color(p.line_soft)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.))
                                    .child(div().text_sm().text_color(p.text).child(title))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(p.text_3)
                                            .child(w.id.to_string()),
                                    ),
                            )
                            .child(
                                Button::new(ElementId::from(format!(
                                    "switch-workspace-{}",
                                    wid
                                )))
                                .compact()
                                .label(if on { "当前" } else { "切换" })
                                .on_click(cx.listener(move |this, _e, _w, cx| {
                                    if !on {
                                        this.switch_workspace(&slug);
                                        cx.notify();
                                    }
                                })),
                            );
                        if !on {
                            row = row.child(
                                Button::new(ElementId::from(format!(
                                    "delete-workspace-{}",
                                    wid
                                )))
                                .compact()
                                .danger()
                                .label(if confirming_delete {
                                    "确认删除"
                                } else {
                                    "删除"
                                })
                                .on_click(cx.listener(move |this, _e, _w, cx| {
                                    this.delete_workspace_ui(wid, cx);
                                })),
                            );
                        }
                        list = list.child(row);
                    }
                    blocks.push(list.into_any_element());
                }
                let mut audit_rows: Vec<(String, String)> = self
                    .audit_events
                    .iter()
                    .rev()
                    .map(|e| {
                        let summary: String = e.kind.summary().chars().take(120).collect();
                        (
                            format!(
                                "{} · #{}",
                                teamai_core::time::format_datetime(e.at),
                                e.seq
                            ),
                            summary,
                        )
                    })
                    .collect();
                if audit_rows.is_empty() {
                    audit_rows.push(("（还没有事件）".into(), "".into()));
                }
                let mut audit_filter = div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(ui::SP_2))
                    .mb(px(ui::SP_3))
                    .child(
                        div()
                            .text_xs()
                            .text_color(p.text_3)
                            .child("事件过滤："),
                    );
                for (label, kind) in [
                    ("全部", None),
                    ("任务创建", Some("issue_created")),
                    ("任务状态", Some("issue_state_changed")),
                    ("任务指派", Some("issue_assigned")),
                    ("任务更新", Some("issue_updated")),
                    ("评论", Some("comment_added")),
                    ("运行结束", Some("run_finished")),
                    ("评审", Some("review_submitted")),
                    ("逾期提醒", Some("overdue_reminder")),
                    ("Autopilot", Some("autopilot_fired")),
                    ("聊天消息", Some("chat_message_added")),
                    ("收件箱", Some("inbox_received")),
                ] {
                    let active = match kind {
                        None => self.audit_kind.is_none(),
                        Some(k) => self.audit_kind.as_deref().is_some_and(|raw| {
                            raw.split(',').any(|p| p.trim() == k)
                        }),
                    };
                    let key = kind.unwrap_or("all");
                    let kind_owned = kind.map(str::to_string);
                    audit_filter = audit_filter.child(
                        Button::new(ElementId::from(format!("audit-kind-{}", key)))
                            .compact()
                            .label(if active {
                                format!("● {label}")
                            } else {
                                label.to_string()
                            })
                            .on_click(cx.listener(move |this, _e, _w, cx| {
                                this.toggle_audit_kind(kind_owned.as_deref(), cx);
                            })),
                    );
                }
                blocks.push(audit_filter.into_any_element());
                blocks.push(push_block("审计事件（最近 20 条）", audit_rows, p));
                blocks.push(push_block(
                    "状态列",
                    vec![
                        (
                            "列".into(),
                            self.states
                                .iter()
                                .map(|s| s.name.clone())
                                .collect::<Vec<_>>()
                                .join(" / "),
                        ),
                        (
                            "迁移".into(),
                            "只认 StateCategory，列名与颜色可自定义".into(),
                        ),
                    ],
                    p,
                ));
                let mut state_edit = div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(ui::SP_2))
                    .mb(px(ui::SP_4));
                state_edit = state_edit.child(
                    Button::new("new-state")
                        .compact()
                        .label("新建状态")
                        .on_click(cx.listener(|this, _e, _w, cx| {
                            this.open_manage(ManageKind::State, None, cx);
                        })),
                );
                for state in self.states.clone() {
                    let sid = state.id;
                    state_edit = state_edit.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(2.))
                            .child(
                                Button::new(ElementId::from(format!("edit-state-{}", sid)))
                                    .compact()
                                    .label(format!("编辑 {}", state.name))
                                    .on_click(cx.listener(move |this, _e, _w, cx| {
                                        this.open_manage(
                                            ManageKind::State,
                                            Some(sid.to_string()),
                                            cx,
                                        );
                                    })),
                            )
                            .child(
                                Button::new(ElementId::from(format!("move-state-{}-up", sid)))
                                    .compact()
                                    .label("↑")
                                    .on_click(cx.listener(move |this, _e, _w, cx| {
                                        this.move_state(sid, "up");
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new(ElementId::from(format!("move-state-{}-down", sid)))
                                    .compact()
                                    .label("↓")
                                    .on_click(cx.listener(move |this, _e, _w, cx| {
                                        this.move_state(sid, "down");
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new(ElementId::from(format!("delete-state-{}", sid)))
                                    .compact()
                                    .danger()
                                    .label("删除")
                                    .on_click(cx.listener(move |this, _e, _w, cx| {
                                        this.delete_state(sid);
                                        cx.notify();
                                    })),
                            ),
                    );
                }
                blocks.push(state_edit.into_any_element());
                blocks.push(push_block(
                    "用量",
                    vec![
                        ("累计 token".into(), usage.total_tokens().to_string()),
                        ("上下文占用".into(), usage.context_label()),
                        ("累计成本".into(), format!("${:.4}", usage.cost_usd())),
                    ],
                    p,
                ));
                let mut agent_rows: Vec<(String, String)> = self
                    .team
                    .usage_by_agent()
                    .unwrap_or_default()
                    .into_iter()
                    .map(|u| {
                        (
                            u.name,
                            format!(
                                "{} tok（输入 {} / 输出 {}）· ${:.4}",
                                u.usage.total_tokens(),
                                u.usage.input_tokens,
                                u.usage.output_tokens,
                                u.usage.cost_usd()
                            ),
                        )
                    })
                    .collect();
                if agent_rows.is_empty() {
                    agent_rows.push(("（还没有智能体）".into(), "".into()));
                }
                blocks.push(push_block("按智能体用量", agent_rows, p));
                let mut issue_rows: Vec<(String, String)> = self
                    .team
                    .usage_by_issue(5)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|u| {
                        (
                            format!("{} {}", u.key, u.title),
                            format!("{} tok · ${:.4}", u.usage.total_tokens(), u.usage.cost_usd()),
                        )
                    })
                    .collect();
                if issue_rows.is_empty() {
                    issue_rows.push(("（还没有运行用量）".into(), "".into()));
                }
                blocks.push(push_block("按任务用量（前 5）", issue_rows, p));
            }
            SettingsTab::Members => {
                let me = self.team.me().id;
                blocks.push(push_block(
                    "当前登录",
                    vec![(
                        self.team.me().name.clone(),
                        format!(
                            "{} · {}（不能在这里修改）",
                            self.team.me().role.label(),
                            self.team.me().email.clone().unwrap_or_else(|| "无邮箱".into())
                        ),
                    )],
                    p,
                ));
                blocks.push(self.manage_list(
                    p,
                    ManageKind::Member,
                    self.members
                        .iter()
                        .filter(|m| !m.is_agent() && m.id != me)
                        .map(|m| {
                            (
                                m.id.to_string(),
                                m.name.clone(),
                                format!(
                                    "{} · {}",
                                    m.role.label(),
                                    m.email.clone().unwrap_or_else(|| "无邮箱".into())
                                ),
                            )
                        })
                        .collect(),
                    cx,
                ));
                blocks.push(self.manage_list(
                    p,
                    ManageKind::Invite,
                    self.invitations
                        .iter()
                        .map(|i| {
                            (
                                i.id.to_string(),
                                i.email.clone(),
                                format!("{} · {}", i.role.label(), i.status.label()),
                            )
                        })
                        .collect(),
                    cx,
                ));
                blocks.push(self.manage_list(
                    p,
                    ManageKind::AgentAccess,
                    self.agent_access
                        .iter()
                        .map(|a| {
                            let mname = self
                                .members
                                .iter()
                                .find(|m| m.id == a.member_id)
                                .map(|m| m.name.clone())
                                .unwrap_or_else(|| a.member_id.to_string());
                            let aname = self
                                .agents
                                .iter()
                                .find(|x| x.id == a.agent_id)
                                .map(|x| x.name.clone())
                                .unwrap_or_else(|| a.agent_id.to_string());
                            (
                                format!("{}|{}", a.member_id, a.agent_id),
                                format!("{mname} → {aname}"),
                                "可运行".into(),
                            )
                        })
                        .collect(),
                    cx,
                ));
                blocks.push(self.manage_list(
                    p,
                    ManageKind::Token,
                    self.member_tokens
                        .iter()
                        .map(|t| {
                            let member_name = self
                                .members
                                .iter()
                                .find(|m| m.id == t.member_id)
                                .map(|m| m.name.clone())
                                .unwrap_or_else(|| t.member_id.to_string());
                            let used = t
                                .last_used_at
                                .map(teamai_core::time::format_datetime)
                                .unwrap_or_else(|| "从未使用".into());
                            (
                                t.id.to_string(),
                                format!("{member_name} · {}", t.name),
                                format!("最近使用 {used}"),
                            )
                        })
                        .collect(),
                    cx,
                ));
            }
            SettingsTab::Projects => {
                blocks.push(self.manage_list(
                    p,
                    ManageKind::Project,
                    self.projects
                        .iter()
                        .map(|x| {
                            (
                                x.id.to_string(),
                                x.name.clone(),
                                format!("{} · {}", x.key, x.description),
                            )
                        })
                        .collect(),
                    cx,
                ));
                blocks.push(self.manage_list(
                    p,
                    ManageKind::ProjectAccess,
                    self.project_access
                        .iter()
                        .map(|a| {
                            let key = self
                                .projects
                                .iter()
                                .find(|p| p.id == a.project_id)
                                .map(|p| p.key.clone())
                                .unwrap_or_else(|| a.project_id.to_string());
                            let name = self
                                .members
                                .iter()
                                .find(|m| m.id == a.member_id)
                                .map(|m| m.name.clone())
                                .unwrap_or_else(|| a.member_id.to_string());
                            (
                                format!("{}|{}", a.project_id, a.member_id),
                                format!("{key} · {name}"),
                                a.level.label().to_string(),
                            )
                        })
                        .collect(),
                    cx,
                ));
            }
            SettingsTab::Docs => {
                let docs = self.visible_project_docs();
                blocks.push(self.manage_list(
                    p,
                    ManageKind::Doc,
                    docs
                        .iter()
                        .map(|d| {
                            let key = self
                                .projects
                                .iter()
                                .find(|p| p.id == d.project_id)
                                .map(|p| p.key.clone())
                                .unwrap_or_default();
                            let preview: String = d
                                .body
                                .lines()
                                .next()
                                .unwrap_or("")
                                .chars()
                                .take(40)
                                .collect();
                            (
                                d.id.to_string(),
                                d.title.clone(),
                                format!(
                                    "{key} · {} · {preview}",
                                    match d.source {
                                        DocSource::Repo => "仓库同步",
                                        DocSource::Local => "本地",
                                    }
                                ),
                            )
                        })
                        .collect(),
                    cx,
                ));
                let mut source_row = div().flex().flex_wrap().items_center().gap(px(ui::SP_2));
                for (label, source) in [
                    ("全部", None),
                    ("本地", Some("local")),
                    ("仓库同步", Some("repo")),
                ] {
                    let active = match source {
                        None => {
                            self.docs_source.is_none()
                                || self.docs_source.as_deref() == Some("all")
                        }
                        Some(s) => self.docs_source.as_deref() == Some(s),
                    };
                    let key = source.unwrap_or("all");
                    let source_owned = source.map(str::to_string);
                    source_row = source_row.child(
                        Button::new(ElementId::from(format!(
                            "docs-source-{}",
                            key
                        )))
                        .compact()
                        .label(if active {
                            format!("● {label}")
                        } else {
                            label.to_string()
                        })
                        .on_click(cx.listener(move |this, _e, _w, cx| {
                            this.docs_source = source_owned.clone();
                            cx.notify();
                        })),
                    );
                }
                blocks.push(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(ui::SP_2))
                        .mb(px(ui::SP_3))
                        .child(
                            div()
                                .text_xs()
                                .text_color(p.text_3)
                                .child("文档来源："),
                        )
                        .child(source_row)
                        .into_any_element(),
                );
                if !self.projects.is_empty() {
                    let mut row = div().flex().flex_wrap().items_center().gap(px(ui::SP_2));
                    for project in self.projects.clone() {
                        let pid = project.id;
                        row = row.child(
                            Button::new(ElementId::from(format!("sync-docs-{}", pid)))
                                .compact()
                                .label(format!("同步 {}", project.key))
                                .on_click(cx.listener(move |this, _e, _w, cx| {
                                    this.sync_project_docs(pid, cx);
                                })),
                        );
                    }
                    blocks.push(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(ui::SP_2))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(p.text_3)
                                    .child("从仓库 .teamai/docs/*.md 同步："),
                            )
                            .child(row)
                            .into_any_element(),
                    );
                }
                if self.doc_panel.is_some() {
                    blocks.push(self.render_doc_collab_panel(p, cx));
                }
            }
            SettingsTab::Labels => {
                blocks.push(self.manage_list(
                    p,
                    ManageKind::Label,
                    self.labels
                        .iter()
                        .map(|x| (x.id.to_string(), x.name.clone(), x.color.clone()))
                        .collect(),
                    cx,
                ));
            }
            SettingsTab::Properties => {
                blocks.push(self.manage_list(
                    p,
                    ManageKind::Property,
                    self.properties
                        .iter()
                        .map(|prop| {
                            let mut parts = vec![
                                prop.property_type.label().to_string(),
                                if prop.archived {
                                    "已归档".to_string()
                                } else {
                                    "启用中".to_string()
                                },
                            ];
                            if prop.property_type.has_options() {
                                parts.push(format!(
                                    "{} 个选项",
                                    prop.config.options.len()
                                ));
                            }
                            if !prop.description.trim().is_empty() {
                                parts.push(prop.description.clone());
                            }
                            parts.push(format!("{} 个任务使用", prop.usage_count));
                            (
                                prop.id.to_string(),
                                prop.name.clone(),
                                parts.join(" · "),
                            )
                        })
                        .collect(),
                    cx,
                ));
            }
            SettingsTab::Views => {
                blocks.push(self.manage_list(
                    p,
                    ManageKind::View,
                    self.saved_views
                        .iter()
                        .map(|view| {
                            (
                                view.id.to_string(),
                                view.name.clone(),
                                format!(
                                    "{} · {} · revision {}",
                                    view.scope_type.as_str(),
                                    view.visibility.as_str(),
                                    view.revision
                                ),
                            )
                        })
                        .collect(),
                    cx,
                ));
                blocks.push(
                    div()
                        .text_xs()
                        .text_color(p.text_3)
                        .child(
                            "保存视图可保存筛选、搜索、排序与布局（list/board/table/gantt/swimlane）；workspace 可见范围会共享给工作区成员，my 范围只能私有。内置视图不落库、不可删改。",
                        )
                        .into_any_element(),
                );
            }
            SettingsTab::Skills => {
                let skills = self.visible_skills();
                blocks.push(self.manage_list(
                    p,
                    ManageKind::Skill,
                    skills
                        .iter()
                        .map(|x| {
                            (
                                x.id.to_string(),
                                x.name.clone(),
                                if x.enabled { "已启用".into() } else { "已停用".into() },
                            )
                        })
                        .collect(),
                    cx,
                ));
                let mut source_row = div().flex().flex_wrap().items_center().gap(px(ui::SP_2));
                for (label, source) in [
                    ("全部", None),
                    ("本地", Some("local")),
                    ("仓库同步", Some("repo")),
                ] {
                    let active = match source {
                        None => {
                            self.skills_source.is_none()
                                || self.skills_source.as_deref() == Some("all")
                        }
                        Some(s) => self.skills_source.as_deref() == Some(s),
                    };
                    let key = source.unwrap_or("all");
                    let source_owned = source.map(str::to_string);
                    source_row = source_row.child(
                        Button::new(ElementId::from(format!(
                            "skills-source-{}",
                            key
                        )))
                        .compact()
                        .label(if active {
                            format!("● {label}")
                        } else {
                            label.to_string()
                        })
                        .on_click(cx.listener(move |this, _e, _w, cx| {
                            this.skills_source = source_owned.clone();
                            cx.notify();
                        })),
                    );
                }
                blocks.push(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(ui::SP_2))
                        .mb(px(ui::SP_3))
                        .child(
                            div()
                                .text_xs()
                                .text_color(p.text_3)
                                .child("技能来源："),
                        )
                        .child(source_row)
                        .into_any_element(),
                );
                let mut enabled_row = div().flex().flex_wrap().items_center().gap(px(ui::SP_2));
                for (label, value) in [
                    ("全部", None),
                    ("启用", Some(true)),
                    ("停用", Some(false)),
                ] {
                    let active = self.skills_enabled == value;
                    let key = match value {
                        None => "all",
                        Some(true) => "enabled",
                        Some(false) => "disabled",
                    };
                    enabled_row = enabled_row.child(
                        Button::new(ElementId::from(format!("skills-enabled-{}", key)))
                            .compact()
                            .label(if active {
                                format!("● {label}")
                            } else {
                                label.to_string()
                            })
                            .on_click(cx.listener(move |this, _e, _w, cx| {
                                this.skills_enabled = value;
                                cx.notify();
                            })),
                    );
                }
                blocks.push(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(ui::SP_2))
                        .mb(px(ui::SP_3))
                        .child(
                            div()
                                .text_xs()
                                .text_color(p.text_3)
                                .child("启用状态："),
                        )
                        .child(enabled_row)
                        .into_any_element(),
                );
                blocks.push(
                    div()
                        .flex()
                        .justify_end()
                        .child(
                            Button::new(ElementId::from("sync-repo-skills"))
                                .compact()
                                .label("从仓库同步技能")
                                .on_click(cx.listener(|this, _e, _w, cx| {
                                    this.sync_repo_skills(cx);
                                })),
                        )
                        .into_any_element(),
                );
            }
            SettingsTab::Squads => {
                blocks.push(self.manage_list(
                    p,
                    ManageKind::Squad,
                    self.squads
                        .iter()
                        .map(|x| {
                            let n = self.team.squad_members(x.id).unwrap_or_default().len();
                            let leader = x.leader_id.and_then(|id| {
                                self.members
                                    .iter()
                                    .find(|m| m.id == id)
                                    .map(|m| m.name.clone())
                            });
                            let detail = match leader {
                                Some(name) => format!("{n} 人 · 队长 {name}"),
                                None => format!("{n} 人 · 未设队长"),
                            };
                            (x.id.to_string(), x.name.clone(), detail)
                        })
                        .collect(),
                    cx,
                ));
            }
            SettingsTab::Autopilots => {
                let mut enabled_row =
                    div().flex().flex_wrap().items_center().gap(px(ui::SP_2));
                for (label, value) in [
                    ("全部", None),
                    ("启用", Some(true)),
                    ("停用", Some(false)),
                ] {
                    let active = self.autopilots_enabled == value;
                    let key = match value {
                        None => "all",
                        Some(true) => "enabled",
                        Some(false) => "disabled",
                    };
                    enabled_row = enabled_row.child(
                        Button::new(ElementId::from(format!(
                            "autopilots-enabled-{}",
                            key
                        )))
                        .compact()
                        .label(if active {
                            format!("● {label}")
                        } else {
                            label.to_string()
                        })
                        .on_click(cx.listener(move |this, _e, _w, cx| {
                            this.autopilots_enabled = value;
                            cx.notify();
                        })),
                    );
                }
                let mut trigger_row =
                    div().flex().flex_wrap().items_center().gap(px(ui::SP_2));
                for (label, value) in [
                    ("全部", None),
                    ("手动", Some("manual")),
                    ("定时", Some("cron")),
                    ("Webhook", Some("webhook")),
                ] {
                    let active = match value {
                        None => {
                            self.autopilots_trigger.is_none()
                                || self.autopilots_trigger.as_deref() == Some("all")
                        }
                        Some(v) => self.autopilots_trigger.as_deref() == Some(v),
                    };
                    let key = value.unwrap_or("all");
                    let value_owned = value.map(str::to_string);
                    trigger_row = trigger_row.child(
                        Button::new(ElementId::from(format!(
                            "autopilot-trigger-{}",
                            key
                        )))
                        .compact()
                        .label(if active {
                            format!("● {label}")
                        } else {
                            label.to_string()
                        })
                        .on_click(cx.listener(move |this, _e, _w, cx| {
                            this.autopilots_trigger = value_owned.clone();
                            cx.notify();
                        })),
                    );
                }
                blocks.push(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(ui::SP_2))
                        .mb(px(ui::SP_3))
                        .child(
                            div()
                                .text_xs()
                                .text_color(p.text_3)
                                .child("启用状态："),
                        )
                        .child(enabled_row)
                        .child(
                            div()
                                .text_xs()
                                .text_color(p.text_3)
                                .child("触发方式："),
                        )
                        .child(trigger_row)
                        .into_any_element(),
                );
                blocks.push(self.manage_list(
                    p,
                    ManageKind::Autopilot,
                    self.visible_autopilots()
                        .iter()
                        .map(|x| {
                            let state = if x.enabled { "已启用" } else { "已停用" };
                            let cron = x.cron_expr.clone().unwrap_or_default();
                            let squad = x
                                .squad_id
                                .and_then(|id| self.squads.iter().find(|s| s.id == id))
                                .map(|s| format!(" · 小队 {}", s.name))
                                .unwrap_or_default();
                            (
                                x.id.to_string(),
                                x.name.clone(),
                                format!("{} · {}{}{}", x.trigger.label(), state, cron, squad),
                            )
                        })
                        .collect(),
                    cx,
                ));
                let mut fire_rows: Vec<(String, String)> = Vec::new();
                for a in &self.visible_autopilots() {
                    if let Some(fires) = self.autopilot_fires.get(&a.id) {
                        for f in fires {
                            let issue = f
                                .issue_id
                                .and_then(|id| self.issues.iter().find(|i| i.id == id))
                                .map(|i| format!(" · {}", self.issue_key(i)))
                                .unwrap_or_default();
                            let detail = f
                                .detail
                                .clone()
                                .map(|d| format!(" · {d}"))
                                .unwrap_or_default();
                            fire_rows.push((
                                format!(
                                    "{} · {}",
                                    a.name,
                                    teamai_core::time::format_datetime(f.at)
                                ),
                                format!(
                                    "{}{}{}",
                                    if f.ok { "成功" } else { "失败" },
                                    issue,
                                    detail
                                ),
                            ));
                        }
                    }
                }
                if !fire_rows.is_empty() {
                    blocks.push(push_block("最近触发记录（每台最多 5 条）", fire_rows, p));
                }
            }
            SettingsTab::Agents => {
                let mut enabled_row = div().flex().flex_wrap().items_center().gap(px(ui::SP_2));
                for (label, value) in [
                    ("全部", None),
                    ("启用", Some(true)),
                    ("停用", Some(false)),
                ] {
                    let active = self.agents_enabled == value;
                    let key = match value {
                        None => "all",
                        Some(true) => "enabled",
                        Some(false) => "disabled",
                    };
                    enabled_row = enabled_row.child(
                        Button::new(ElementId::from(format!("agents-enabled-{}", key)))
                            .compact()
                            .label(if active {
                                format!("● {label}")
                            } else {
                                label.to_string()
                            })
                            .on_click(cx.listener(move |this, _e, _w, cx| {
                                this.agents_enabled = value;
                                cx.notify();
                            })),
                    );
                }
                blocks.push(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(ui::SP_2))
                        .mb(px(ui::SP_3))
                        .child(
                            div()
                                .text_xs()
                                .text_color(p.text_3)
                                .child("启用状态："),
                        )
                        .child(enabled_row)
                        .into_any_element(),
                );
                blocks.push(self.manage_list(
                    p,
                    ManageKind::Agent,
                    self.visible_agents()
                        .iter()
                        .map(|x| {
                            let runtime = x
                                .runtime_id
                                .and_then(|id| self.runtimes.iter().find(|r| r.id == id))
                                .map(|r| format!(" · {}", r.name))
                                .unwrap_or_default();
                            (
                                x.id.to_string(),
                                x.name.clone(),
                                format!(
                                    "{} · 并发 {}/{}{}",
                                    x.provider,
                                    self.agent_active(x.id),
                                    x.max_concurrency,
                                    runtime
                                ),
                            )
                        })
                        .collect(),
                    cx,
                ));
            }
            SettingsTab::Runtimes => {
                let mut rows: Vec<(String, String)> = Vec::new();
                let mut detected: std::collections::HashSet<String> =
                    std::collections::HashSet::new();
                for r in &self.runtimes {
                    let apps = self.team.runtime_apps(r.id).unwrap_or_default();
                    for app in &apps {
                        detected.insert(app.provider.clone());
                    }
                    let app_text = if apps.is_empty() {
                        "未探测到 provider CLI".to_string()
                    } else {
                        apps.iter()
                            .map(|a| {
                                if a.version.trim().is_empty() || a.version == "available" {
                                    a.provider.clone()
                                } else {
                                    format!("{} {}", a.provider, a.version)
                                }
                            })
                            .collect::<Vec<_>>()
                            .join(", ")
                    };
                    rows.push((
                        r.name.clone(),
                        format!("{} · {} · {}", r.kind.label(), r.status.label(), app_text),
                    ));
                }
                if rows.is_empty() {
                    rows.push(("（没有运行时）".into(), "先在本机启动一次 daemon".into()));
                }
                blocks.push(push_block("运行时", rows, p));
                let provider_rows: Vec<(String, String)> = self
                    .providers
                    .iter()
                    .map(|provider| {
                        let installed = if detected.contains(&provider.name) {
                            "已探测"
                        } else {
                            "未探测"
                        };
                        let model_text = match provider.models.iter().find(|m| m.is_default) {
                            Some(m) => format!(" · 默认模型 {}", m.id),
                            None if !provider.models.is_empty() => {
                                format!(" · {} 个模型", provider.models.len())
                            }
                            None => String::new(),
                        };
                        (
                            format!("{} · {}", provider.display_name, provider.name),
                            format!(
                                "{} · {}{}{}",
                                provider.protocol.label(),
                                installed,
                                if provider.builtin { "" } else { " · 自定义" },
                                model_text
                            ),
                        )
                    })
                    .collect();
                if !provider_rows.is_empty() {
                    blocks.push(push_block(
                        &format!("Provider 目录（{}）", provider_rows.len()),
                        provider_rows,
                        p,
                    ));
                }
                blocks.push(
                    div()
                        .flex()
                        .justify_end()
                        .child(
                            Button::new(ElementId::from("detect-runtimes"))
                                .compact()
                                .label("重新探测本机 CLI")
                                .on_click(cx.listener(|this, _e, _w, cx| {
                                    this.detect_runtimes(cx);
                                })),
                        )
                        .into_any_element(),
                );
            }
            SettingsTab::Integrations => {
                let mut integration_enabled_row =
                    div().flex().flex_wrap().items_center().gap(px(ui::SP_2));
                for (label, value) in [
                    ("全部", None),
                    ("启用", Some(true)),
                    ("停用", Some(false)),
                ] {
                    let active = self.integrations_enabled == value;
                    let key = match value {
                        None => "all",
                        Some(true) => "enabled",
                        Some(false) => "disabled",
                    };
                    integration_enabled_row = integration_enabled_row.child(
                        Button::new(ElementId::from(format!(
                            "integration-enabled-{}",
                            key
                        )))
                        .compact()
                        .label(if active {
                            format!("● {label}")
                        } else {
                            label.to_string()
                        })
                        .on_click(cx.listener(move |this, _e, _w, cx| {
                            this.integrations_enabled = value;
                            cx.notify();
                        })),
                    );
                }
                let mut integration_kind_row =
                    div().flex().flex_wrap().items_center().gap(px(ui::SP_2));
                for (label, value) in [
                    ("全部", None),
                    ("GitHub", Some("github")),
                    ("GitLab", Some("gitlab")),
                    ("Gitea", Some("gitea")),
                    ("Forgejo", Some("forgejo")),
                ] {
                    let active = match value {
                        None => {
                            self.integrations_kind.is_none()
                                || self.integrations_kind.as_deref() == Some("all")
                        }
                        Some(v) => self.integrations_kind.as_deref() == Some(v),
                    };
                    let key = value.unwrap_or("all");
                    let value_owned = value.map(str::to_string);
                    integration_kind_row = integration_kind_row.child(
                        Button::new(ElementId::from(format!(
                            "integration-kind-{}",
                            key
                        )))
                        .compact()
                        .label(if active {
                            format!("● {label}")
                        } else {
                            label.to_string()
                        })
                        .on_click(cx.listener(move |this, _e, _w, cx| {
                            this.integrations_kind = value_owned.clone();
                            cx.notify();
                        })),
                    );
                }
                blocks.push(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(ui::SP_2))
                        .mb(px(ui::SP_2))
                        .child(
                            div()
                                .text_xs()
                                .text_color(p.text_3)
                                .child("集成状态："),
                        )
                        .child(integration_enabled_row)
                        .child(
                            div()
                                .text_xs()
                                .text_color(p.text_3)
                                .child("类型："),
                        )
                        .child(integration_kind_row)
                        .into_any_element(),
                );
                blocks.push(self.manage_list(
                    p,
                    ManageKind::Integration,
                    self.visible_integrations()
                        .iter()
                        .map(|i| {
                            (
                                i.id.to_string(),
                                i.name.clone(),
                                format!(
                                    "{} · {}{}",
                                    i.kind.label(),
                                    if i.enabled { "已启用" } else { "已停用" },
                                    i.base_url
                                        .as_deref()
                                        .map(|u| format!(" · {u}"))
                                        .unwrap_or_default()
                                ),
                            )
                        })
                        .collect(),
                    cx,
                ));
                let mut channel_enabled_row =
                    div().flex().flex_wrap().items_center().gap(px(ui::SP_2));
                for (label, value) in [
                    ("全部", None),
                    ("启用", Some(true)),
                    ("停用", Some(false)),
                ] {
                    let active = self.channels_enabled == value;
                    let key = match value {
                        None => "all",
                        Some(true) => "enabled",
                        Some(false) => "disabled",
                    };
                    channel_enabled_row = channel_enabled_row.child(
                        Button::new(ElementId::from(format!(
                            "channel-enabled-{}",
                            key
                        )))
                        .compact()
                        .label(if active {
                            format!("● {label}")
                        } else {
                            label.to_string()
                        })
                        .on_click(cx.listener(move |this, _e, _w, cx| {
                            this.channels_enabled = value;
                            cx.notify();
                        })),
                    );
                }
                let mut channel_kind_row =
                    div().flex().flex_wrap().items_center().gap(px(ui::SP_2));
                for (label, value) in [
                    ("全部", None),
                    ("Slack", Some("slack")),
                    ("飞书", Some("feishu")),
                    ("钉钉", Some("dingtalk")),
                    ("企业微信", Some("wecom")),
                    ("Telegram", Some("telegram")),
                    ("微信", Some("wechat")),
                    ("Webhook", Some("webhook")),
                ] {
                    let active = match value {
                        None => {
                            self.channels_kind.is_none()
                                || self.channels_kind.as_deref() == Some("all")
                        }
                        Some(v) => self.channels_kind.as_deref() == Some(v),
                    };
                    let key = value.unwrap_or("all");
                    let value_owned = value.map(str::to_string);
                    channel_kind_row = channel_kind_row.child(
                        Button::new(ElementId::from(format!("channel-kind-{}", key)))
                            .compact()
                            .label(if active {
                                format!("● {label}")
                            } else {
                                label.to_string()
                            })
                            .on_click(cx.listener(move |this, _e, _w, cx| {
                                this.channels_kind = value_owned.clone();
                                cx.notify();
                            })),
                    );
                }
                blocks.push(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(ui::SP_2))
                        .mb(px(ui::SP_2))
                        .child(
                            div()
                                .text_xs()
                                .text_color(p.text_3)
                                .child("渠道状态："),
                        )
                        .child(channel_enabled_row)
                        .child(
                            div()
                                .text_xs()
                                .text_color(p.text_3)
                                .child("类型："),
                        )
                        .child(channel_kind_row)
                        .into_any_element(),
                );
                blocks.push(self.manage_list(
                    p,
                    ManageKind::Channel,
                    self.visible_channels()
                        .iter()
                        .map(|c| {
                            (
                                c.id.to_string(),
                                c.name.clone(),
                                format!(
                                    "{} · {}{}",
                                    c.kind.label(),
                                    if c.enabled { "已启用" } else { "已停用" },
                                    c.room
                                        .as_deref()
                                        .map(|r| format!(" · {r}"))
                                        .unwrap_or_default()
                                ),
                            )
                        })
                        .collect(),
                    cx,
                ));
            }
        }

        div()
            .flex_1()
            .min_h_0()
            .overflow_y_scrollbar()
            .p(px(ui::SP_5))
            .child(
                div()
                    .max_w(px(880.))
                    .mx_auto()
                    .flex()
                    .flex_col()
                    .gap(px(ui::SP_3))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .mb(px(ui::SP_2))
                            .child(
                                div()
                                    .text_lg()
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .child("设置"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(p.text_3)
                                    .child(tab.label()),
                            ),
                    )
                    .children(blocks),
            )
            .into_any_element()
    }

    /// 可管理对象的一张表：标题 + 新建按钮 + 每行带编辑/删除。
    fn manage_list(
        &self,
        p: &Palette,
        kind: ManageKind,
        items: Vec<(String, String, String)>,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let mut list = div()
            .flex()
            .flex_col()
            .rounded(px(ui::RADIUS_LG))
            .border_1()
            .border_color(p.line)
            .bg(p.panel)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(ui::SP_3))
                    .px(px(ui::SP_5))
                    .py(px(ui::SP_4))
                    .border_b_1()
                    .border_color(p.line_soft)
                    .child(
                        div()
                            .text_sm()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .child(kind.label()),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new(ElementId::from(format!("new-{}", kind_key(kind))))
                            .primary()
                            .compact()
                            .label(kind.create_verb())
                            .on_click(cx.listener(move |this, _e, _w, cx| {
                                this.open_manage(kind, None, cx);
                            })),
                    ),
            );

        if items.is_empty() {
            list = list.child(
                div()
                    .px(px(ui::SP_5))
                    .py(px(ui::SP_5))
                    .text_xs()
                    .text_color(p.text_3)
                    .child(format!("（还没有{}）", kind.label())),
            );
        }

        for (id, name, detail) in items {
            let edit_id = id.clone();
            let del_id = id.clone();
            // 技能能启停，Autopilot 能启停也能立刻跑一次
            let mut extra: Vec<gpui_kit::AnyElement> = Vec::new();
            match kind {
                ManageKind::Invite => {
                    if let Ok(inv_id) = id.parse::<teamai_core::ids::InvitationId>()
                        && detail.contains("待接受")
                    {
                        extra.push(
                            Button::new(ElementId::from(format!("accept-{}", id)))
                                .compact()
                                .label("接受")
                                .on_click(cx.listener(move |this, _e, _w, cx| {
                                    this.accept_invite(inv_id);
                                    cx.notify();
                                }))
                                .into_any_element(),
                        );
                    }
                }
                ManageKind::Skill => {
                    if let Ok(skill_id) = id.parse::<teamai_core::ids::SkillId>() {
                        extra.push(
                            Button::new(ElementId::from(format!("toggle-{}", id)))
                                .compact()
                                .label(if detail.starts_with("已启用") {
                                    "停用"
                                } else {
                                    "启用"
                                })
                                .on_click(cx.listener(move |this, _e, _w, cx| {
                                    this.toggle_skill(skill_id);
                                    cx.notify();
                                }))
                                .into_any_element(),
                        );
                    }
                }
                ManageKind::Autopilot => {
                    if let Ok(auto_id) = id.parse::<teamai_core::ids::AutopilotId>() {
                        extra.push(
                            Button::new(ElementId::from(format!("toggle-{}", id)))
                                .compact()
                                .label(if detail.contains("已启用") {
                                    "停用"
                                } else {
                                    "启用"
                                })
                                .on_click(cx.listener(move |this, _e, _w, cx| {
                                    this.toggle_autopilot(auto_id);
                                    cx.notify();
                                }))
                                .into_any_element(),
                        );
                        extra.push(
                            Button::new(ElementId::from(format!("fire-{}", id)))
                                .compact()
                                .label("立即运行")
                                .on_click(cx.listener(move |this, _e, _w, cx| {
                                    this.fire_autopilot(auto_id);
                                    cx.notify();
                                }))
                                .into_any_element(),
                        );
                        if detail.starts_with("Webhook") {
                            extra.push(
                                Button::new(ElementId::from(format!("rotate-secret-{}", id)))
                                    .compact()
                                    .label("轮换密钥")
                                    .on_click(cx.listener(move |this, _e, _w, cx| {
                                        this.rotate_autopilot_secret(auto_id);
                                        cx.notify();
                                    }))
                                    .into_any_element(),
                            );
                        }
                    }
                }
                ManageKind::Doc => {
                    if let Ok(doc_id) = id.parse::<teamai_core::ids::DocId>() {
                        let active = self.doc_panel == Some(doc_id);
                        extra.push(
                            Button::new(ElementId::from(format!("doc-collab-{}", id)))
                                .compact()
                                .label(if active { "收起" } else { "协同" })
                                .on_click(cx.listener(move |this, _e, _w, cx| {
                                    if this.doc_panel == Some(doc_id) {
                                        this.close_doc_panel(cx);
                                    } else {
                                        this.open_doc_panel(doc_id, cx);
                                    }
                                }))
                                .into_any_element(),
                        );
                    }
                }
                _ => {}
            }
            let mut row = div()
                    .flex()
                    .items_center()
                    .gap(px(ui::SP_3))
                    .px(px(ui::SP_5))
                    .py(px(ui::SP_3))
                    .border_b_1()
                    .border_color(p.line_soft)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div().text_sm().text_color(p.text).child(name.clone()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(p.text_3)
                                    .child(detail.clone()),
                            ),
                    )
                    .children(extra);
            if kind != ManageKind::Invite && kind != ManageKind::Token {
                row = row.child(
                        Button::new(ElementId::from(format!("edit-{}", id)))
                            .compact()
                            .label("编辑")
                            .on_click(cx.listener(move |this, _e, _w, cx| {
                                this.open_manage(kind, Some(edit_id.clone()), cx);
                            })),
                    );
            }
            if kind == ManageKind::Property {
                if let Ok(prop_id) =
                    id.parse::<teamai_core::ids::IssuePropertyId>()
                {
                    let archived = detail.contains("已归档");
                    row = row.child(
                        Button::new(ElementId::from(format!("archive-{}", id)))
                            .compact()
                            .label(if archived { "取消归档" } else { "归档" })
                            .on_click(cx.listener(move |this, _e, _w, cx| {
                                this.set_property_archived_ui(prop_id, !archived);
                                cx.notify();
                            })),
                    );
                }
            } else {
                row = row.child(
                    Button::new(ElementId::from(format!("del-{}", id)))
                        .compact()
                        .danger()
                        .label(if kind == ManageKind::Invite || kind == ManageKind::Token {
                            "撤销"
                        } else {
                            "删除"
                        })
                        .on_click(cx.listener(move |this, _e, _w, cx| {
                            this.delete_manage(kind, &del_id);
                            cx.notify();
                        })),
                );
            }
            list = list.child(row);
        }

        list.into_any_element()
    }
}

// ---------------------------------------------------------------- 辅助

/// 收件箱条目的图标。
fn inbox_icon(item: &InboxItem) -> IconName {
    match item.kind {
        teamai_core::collab::InboxKind::ReviewRequested => IconName::CircleCheckBig,
        teamai_core::collab::InboxKind::Mentioned => IconName::MessageCircle,
        teamai_core::collab::InboxKind::PermissionNeeded => IconName::TriangleAlert,
        teamai_core::collab::InboxKind::Overdue => IconName::TriangleAlert,
        teamai_core::collab::InboxKind::ChildrenDone => IconName::CircleCheckBig,
        _ => IconName::Bell,
    }
}

/// 运行日志 → 一行文本。
pub fn log_line(entry: &RunLogEntry) -> String {
    let text = entry.text().unwrap_or("");
    match entry.kind {
        RunLogKind::Text => text.to_string(),
        RunLogKind::Thought => format!("（思考）{text}"),
        RunLogKind::ToolCall => {
            let title = entry
                .payload
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("工具调用");
            format!("→ {title}")
        }
        RunLogKind::Usage => text.to_string(),
        RunLogKind::ToolResult => {
            let summary = entry
                .payload
                .get("summary")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            format!("← {summary}")
        }
        RunLogKind::Permission => format!("⚠ {text}"),
        RunLogKind::Error => format!("✕ {text}"),
        RunLogKind::System => text.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use teamai_core::exec::RunLogKind;
    use teamai_core::ids::RunId;

    fn palette() -> Palette {
        Palette::from_theme(&gpui_kit::component::Theme::default())
    }

    #[test]
    fn 自定义状态列颜色生效() {
        let p = palette();
        let mut state = teamai_core::workflow::WorkflowState::new(
            teamai_core::ids::WorkspaceId::new(),
            "待办",
            StateCategory::Todo,
            1,
        );
        state.color = "#abc".into();
        assert_eq!(
            state_color(&state, &p),
            Hsla::from(rgb(parse_hex("#abc")))
        );
        state.color = "not-a-color".into();
        assert_eq!(
            state_color(&state, &p),
            cat_color(StateCategory::Todo, &p)
        );
    }

    #[test]
    fn 状态类别各有各的颜色() {
        let p = palette();
        let all = [
            StateCategory::Backlog,
            StateCategory::Todo,
            StateCategory::InProgress,
            StateCategory::InReview,
            StateCategory::Done,
            StateCategory::Cancelled,
        ];
        for cat in all {
            // 每个类别都要映射到具体颜色，不能落到「未定义」
            assert!(cat_color(cat, &p).a > 0.0);
        }
        // 执行中与待评审不能撞色
        assert_ne!(
            cat_color(StateCategory::InProgress, &p),
            cat_color(StateCategory::InReview, &p)
        );
        // 已完成与已取消同属「收尾」，但不能完全一样
        assert_ne!(
            cat_color(StateCategory::Done, &p),
            cat_color(StateCategory::Cancelled, &p)
        );
    }

    #[test]
    fn 优先级颜色与文字一一对应() {
        let p = palette();
        assert_eq!(prio_color(IssuePriority::Urgent, &p).1, "紧急");
        assert_eq!(prio_color(IssuePriority::High, &p).1, "高");
        assert_eq!(prio_color(IssuePriority::Medium, &p).1, "中");
        assert_eq!(prio_color(IssuePriority::Low, &p).1, "低");
        assert_eq!(prio_color(IssuePriority::None, &p).1, "普通");
        // 紧急必须比普通更醒目
        assert_ne!(
            prio_color(IssuePriority::Urgent, &p).0,
            prio_color(IssuePriority::None, &p).0
        );
    }

    #[test]
    fn 截止徽标区分逾期与已关闭() {
        let workspace = teamai_core::ids::WorkspaceId::new();
        let todo = teamai_core::workflow::WorkflowState::new(
            workspace,
            "排队",
            StateCategory::Todo,
            0,
        );
        let done = teamai_core::workflow::WorkflowState::new(
            workspace,
            "完成",
            StateCategory::Done,
            1,
        );
        let mut issue = Issue::new(workspace, None, 0, "任务", todo.id);
        issue.due_at = Some(teamai_core::time::parse_date_ms("2026-12-31").unwrap());
        let now = teamai_core::time::parse_date_ms("2027-01-01").unwrap();
        assert_eq!(
            due_badge_text(&issue, &[todo.clone()], now),
            Some(("逾期 2026-12-31".into(), true))
        );
        issue.state_id = done.id;
        assert_eq!(
            due_badge_text(&issue, &[done], now),
            Some(("截止 2026-12-31".into(), false))
        );
        issue.due_at = Some(teamai_core::time::parse_date_ms("2027-01-02").unwrap());
        assert_eq!(
            due_badge_text(&issue, &[todo], now),
            Some(("截止 2027-01-02".into(), false))
        );
        issue.due_at = None;
        assert_eq!(due_badge_text(&issue, &[], now), None);
    }

    #[test]
    fn 日志按类型渲染成一行() {
        let run_id = RunId::new();
        let text = log_line(&RunLogEntry::new(
            run_id,
            1,
            RunLogKind::Text,
            serde_json::json!({"text": "开工"}),
        ));
        assert_eq!(text, "开工");

        let thought = log_line(&RunLogEntry::new(
            run_id,
            2,
            RunLogKind::Thought,
            serde_json::json!({"text": "想想"}),
        ));
        assert!(thought.contains("想想"));
        assert!(thought.starts_with("（思考）"));

        let tool = log_line(&RunLogEntry::new(
            run_id,
            3,
            RunLogKind::ToolCall,
            serde_json::json!({"title": "读文件"}),
        ));
        assert!(tool.contains("读文件"));

        // 缺 payload 也不能崩
        let empty = log_line(&RunLogEntry::new(
            run_id,
            4,
            RunLogKind::ToolResult,
            serde_json::json!({}),
        ));
        assert!(!empty.is_empty());
    }

    #[test]
    fn 收件箱不同类型给不同图标() {
        let p = palette();
        let _ = p;
        let base = InboxItem {
            id: teamai_core::ids::InboxItemId::new(),
            workspace_id: teamai_core::ids::WorkspaceId::new(),
            recipient: teamai_core::ids::MemberId::new(),
            kind: teamai_core::collab::InboxKind::Assigned,
            issue_id: None,
            run_id: None,
            review_id: None,
            title: "t".into(),
            read_at: None,
            created_at: 0,
        };
        let mentioned = InboxItem {
            kind: teamai_core::collab::InboxKind::Mentioned,
            ..base.clone()
        };
        let review = InboxItem {
            kind: teamai_core::collab::InboxKind::ReviewRequested,
            ..base.clone()
        };
        assert_ne!(inbox_icon(&base), inbox_icon(&mentioned));
        assert_ne!(inbox_icon(&review), inbox_icon(&mentioned));
    }
}
