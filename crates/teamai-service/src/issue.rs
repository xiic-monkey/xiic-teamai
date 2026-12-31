//! 任务的写操作：创建、改字段、迁移状态、评论、评审。
//!
//! 每个方法都做三件事的固定组合：写库 → 记活动 → 广播事件。
//! 这样 UI 永远只需要订阅事件流，不会出现「界面和数据库不一致」。

use crate::{ServiceError, ServiceResult, Team};
use teamai_core::collab::{InboxItem, InboxKind};
use teamai_core::event::{DomainEvent, EventKind};
use teamai_core::exec::{Review, ReviewVerdict};
use teamai_core::ids::*;
use teamai_core::issue::{
    Activity, ActivityKind, Comment, Issue, IssuePriority, Label,
};
use teamai_core::property::MAX_PROPERTY_BAG_BYTES;
use teamai_core::workflow::StateCategory;

/// 建任务的入参。标题可留空由描述自动生成；标题与描述不能同时为空。
#[derive(Debug, Clone, Default)]
pub struct NewIssue {
    pub title: String,
    pub body: String,
    pub project_id: Option<ProjectId>,
    /// 不传就落到「排队」列
    pub state_id: Option<StateId>,
    pub priority: IssuePriority,
    pub assignee: Option<MemberId>,
    pub parent: Option<IssueId>,
    pub squad_id: Option<SquadId>,
    pub labels: Vec<LabelId>,
    pub due_at: Option<i64>,
    pub estimate: Option<i32>,
    /// 子任务阶段（1 起）；顶层任务上的值无实际作用。
    pub stage: Option<i32>,
    /// 创建时直接写入的自定义属性值（未规范化的原始输入）。
    pub properties: std::collections::BTreeMap<IssuePropertyId, serde_json::Value>,
}

impl NewIssue {
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            priority: IssuePriority::None,
            ..Default::default()
        }
    }

    pub fn body(mut self, body: impl Into<String>) -> Self {
        self.body = body.into();
        self
    }

    pub fn project(mut self, project: ProjectId) -> Self {
        self.project_id = Some(project);
        self
    }

    pub fn assignee(mut self, member: MemberId) -> Self {
        self.assignee = Some(member);
        self
    }

    pub fn squad(mut self, squad: SquadId) -> Self {
        self.squad_id = Some(squad);
        self
    }

    pub fn priority(mut self, p: IssuePriority) -> Self {
        self.priority = p;
        self
    }

    pub fn label(mut self, label: LabelId) -> Self {
        self.labels.push(label);
        self
    }
}

impl Team {
    // ------------------------------------------------------------ 创建

    pub fn create_issue(&self, new: NewIssue) -> ServiceResult<Issue> {
        let (title, body) = Self::new_issue_title_and_body(&new.title, &new.body)?;
        if let Some(p) = new.project_id {
            let _ = self.project(p)?;
        }
        let state_id = match new.state_id {
            Some(s) => {
                // 校验列存在，避免写进一个幽灵状态
                let _ = self.state(s)?;
                let allowed = self.project_states(new.project_id)?;
                if !allowed.iter().any(|state| state.id == s) {
                    return Err(ServiceError::invalid(
                        "指定的状态列不属于项目工作流",
                    ));
                }
                s
            }
            None => self.state_of_category_for(new.project_id, StateCategory::Todo)?,
        };
        // 挂了小队又没指定负责人：由队长接活。
        // 队长是智能体成员时会被 `claim_ready_issues` 自动派活，是人时留给队长自己处理。
        let mut assignee = new.assignee;
        if let Some(squad_id) = new.squad_id {
            let squad = self.squad(squad_id)?;
            if assignee.is_none() {
                assignee = squad.leader_id;
            }
        }
        let mut issue = Issue::new(
            self.workspace().id,
            new.project_id,
            0,
            title,
            state_id,
        );
        issue.body = body;
        issue.priority = new.priority;
        issue.assignee = assignee;
        issue.creator = Some(self.me().id);
        issue.parent = new.parent;
        issue.squad_id = new.squad_id;
        issue.labels = new.labels;
        issue.due_at = new.due_at;
        issue.estimate = new.estimate;
        issue.stage = new.stage;
        if !new.properties.is_empty() {
            let mut bag = std::collections::BTreeMap::new();
            for (property_id, raw) in new.properties {
                let prop = self.property(property_id)?;
                if prop.archived {
                    return Err(ServiceError::invalid(format!(
                        "属性「{}」已归档，不能再接收新值",
                        prop.name
                    )));
                }
                let value = self.normalize_issue_property_value(&prop, raw)?;
                bag.insert(property_id, value);
            }
            let size = serde_json::to_vec(&bag)
                .map_err(|e| ServiceError::invalid(format!("序列化属性值失败：{e}")))?
                .len();
            if size > MAX_PROPERTY_BAG_BYTES {
                return Err(ServiceError::invalid(
                    "这条任务的自定义属性总值超过 16KB 上限",
                ));
            }
            issue.properties = bag;
        }
        issue.validate()?;
        if let Some(parent) = issue.parent {
            self.validate_parent(None, parent)?;
        }

        self.store().insert_issue(&mut issue)?;
        self.record(issue.id, ActivityKind::Created)?;
        self.auto_subscribe_issue(issue.id, self.me().id)?;
        if let Some(assignee) = issue.assignee
            && assignee != self.me().id
        {
            self.auto_subscribe_issue(issue.id, assignee)?;
        }
        self.store().publish(
            DomainEvent::new(
                self.workspace().id,
                EventKind::IssueCreated {
                    issue: issue.id,
                    title: issue.title.clone(),
                },
            )
            .with_issue(issue.id),
        )?;

        // 指派给别人时顺手投一条收件箱
        if let Some(assignee) = issue.assignee
            && assignee != self.me().id
        {
            self.deliver_inbox(
                InboxItem::new(
                    self.workspace().id,
                    assignee,
                    InboxKind::Assigned,
                    format!("新任务：{}", issue.title),
                )
                .with_issue(issue.id),
            )?;
        }
        Ok(issue)
    }

    fn new_issue_title_and_body(
        title: &str,
        body: &str,
    ) -> ServiceResult<(String, String)> {
        if !title.trim().is_empty() {
            return Ok((title.to_string(), body.to_string()));
        }
        let trimmed = body.trim();
        if trimmed.is_empty() {
            return Err(ServiceError::invalid(
                "任务标题不能为空；也可以填写描述来自动生成标题",
            ));
        }
        let single_line = !trimmed.contains('\n');
        let plain = single_line
            && trimmed.chars().count() <= 60
            && !trimmed.contains("http://")
            && !trimmed.contains("https://")
            && !trimmed.contains('@')
            && !trimmed.contains('#')
            && !trimmed.contains('`')
            && !trimmed.starts_with('-')
            && !trimmed.starts_with('*')
            && !trimmed.starts_with('>')
            && !trimmed.starts_with("1.")
            && !trimmed.starts_with("1)");
        if plain {
            return Ok((trimmed.to_string(), String::new()));
        }
        let first_line = trimmed
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or(trimmed);
        let clean = strip_title_prefix(first_line);
        let clean = if clean.is_empty() { first_line } else { clean };
        let mut title: String = clean.chars().take(80).collect();
        if clean.chars().count() > 80 {
            title = clean.chars().take(79).collect::<String>();
            title.push('…');
        }
        Ok((title, body.to_string()))
    }

    // ------------------------------------------------------------ 字段

    pub fn set_title(&self, id: IssueId, title: impl Into<String>) -> ServiceResult<Issue> {
        let mut issue = self.issue(id)?;
        issue.title = title.into();
        issue.updated_at = teamai_core::time::now_ms();
        issue.validate()?;
        self.store().update_issue(&issue)?;
        self.record(
            id,
            ActivityKind::TitleChanged {
                title: issue.title.clone(),
            },
        )?;
        self.publish_updated(id)?;
        Ok(issue)
    }

    pub fn set_body(&self, id: IssueId, body: impl Into<String>) -> ServiceResult<Issue> {
        let mut issue = self.issue(id)?;
        issue.body = body.into();
        issue.updated_at = teamai_core::time::now_ms();
        self.store().update_issue(&issue)?;
        self.record(id, ActivityKind::BodyChanged)?;
        self.publish_updated(id)?;
        Ok(issue)
    }

    pub fn set_priority(&self, id: IssueId, priority: IssuePriority) -> ServiceResult<Issue> {
        let mut issue = self.issue(id)?;
        issue.priority = priority;
        issue.updated_at = teamai_core::time::now_ms();
        self.store().update_issue(&issue)?;
        self.record(id, ActivityKind::PriorityChanged { to: priority })?;
        self.publish_updated(id)?;
        Ok(issue)
    }

    pub fn set_due(&self, id: IssueId, due_at: Option<i64>) -> ServiceResult<Issue> {
        let mut issue = self.issue(id)?;
        issue.due_at = due_at;
        issue.updated_at = teamai_core::time::now_ms();
        self.store().update_issue(&issue)?;
        self.publish_updated(id)?;
        Ok(issue)
    }

    pub fn set_estimate(&self, id: IssueId, estimate: Option<i32>) -> ServiceResult<Issue> {
        let mut issue = self.issue(id)?;
        issue.estimate = estimate;
        issue.updated_at = teamai_core::time::now_ms();
        self.store().update_issue(&issue)?;
        self.publish_updated(id)?;
        Ok(issue)
    }

    /// 设置或清除父任务。跨工作区、自引用、成环都会被拒绝。
    pub fn set_parent(&self, id: IssueId, parent: Option<IssueId>) -> ServiceResult<Issue> {
        let mut issue = self.issue(id)?;
        if let Some(parent_id) = parent {
            self.validate_parent(Some(id), parent_id)?;
        }
        let changed = issue.parent != parent;
        issue.parent = parent;
        issue.updated_at = teamai_core::time::now_ms();
        self.store().update_issue(&issue)?;
        if changed {
            self.record(id, ActivityKind::ParentChanged { parent })?;
            self.publish_updated(id)?;
        }
        self.issue(id)
    }

    /// 设置或清除子任务阶段。阶段从 1 开始；顶层任务也允许保存（值惰性），
    /// 与 Multica 的语义一致。
    pub fn set_stage(&self, id: IssueId, stage: Option<i32>) -> ServiceResult<Issue> {
        let mut issue = self.issue(id)?;
        if let Some(stage) = stage
            && stage < 1
        {
            return Err(ServiceError::invalid("任务阶段必须是大于 0 的整数"));
        }
        if issue.stage == stage {
            return Ok(issue);
        }
        issue.stage = stage;
        issue.updated_at = teamai_core::time::now_ms();
        issue.validate()?;
        self.store().update_issue(&issue)?;
        self.record(id, ActivityKind::StageChanged { stage })?;
        self.publish_updated(id)?;
        Ok(issue)
    }

    pub fn issue_children(&self, parent: IssueId) -> ServiceResult<Vec<Issue>> {
        let _ = self.issue(parent)?;
        Ok(self.store().list_child_issues(parent)?)
    }

    /// 把任务移到另一个项目（或移出项目）。目标项目内重新分配编号，key 随之变化。
    pub fn set_project(&self, id: IssueId, project_id: Option<ProjectId>) -> ServiceResult<Issue> {
        let mut issue = self.issue(id)?;
        if let Some(pid) = project_id {
            let _ = self.project(pid)?;
        }
        if issue.project_id == project_id {
            return Ok(issue);
        }
        let mut remapped_from = None;
        if project_id.is_some() {
            let target_states = self.project_states(project_id)?;
            if !target_states.iter().any(|state| state.id == issue.state_id) {
                let old = self.state(issue.state_id)?;
                let mapped = target_states
                    .iter()
                    .find(|state| state.category == old.category)
                    .cloned()
                    .ok_or_else(|| {
                        ServiceError::invalid(format!(
                            "目标项目工作流缺少类别 {} 的状态列",
                            old.category
                        ))
                    })?;
                issue.state_id = mapped.id;
                issue.closed_at = if mapped.is_closed() {
                    Some(teamai_core::time::now_ms())
                } else {
                    None
                };
                remapped_from = Some((old.id, mapped.id));
            }
        }
        let number = self
            .store()
            .next_issue_number(issue.workspace_id, project_id)?;
        issue.project_id = project_id;
        issue.number = number;
        issue.position = number as f64;
        issue.updated_at = teamai_core::time::now_ms();
        self.store().update_issue(&issue)?;
        self.record(id, ActivityKind::ProjectChanged { project: project_id })?;
        if let Some((from, to)) = remapped_from {
            self.record(id, ActivityKind::StateChanged { from, to })?;
        }
        self.publish_updated(id)?;
        self.issue(id)
    }

    fn validate_parent(
        &self,
        child: Option<IssueId>,
        parent: IssueId,
    ) -> ServiceResult<()> {
        let p = self.issue(parent)?;
        if p.workspace_id != self.workspace().id {
            return Err(ServiceError::not_found("父任务", parent));
        }
        if Some(parent) == child {
            return Err(ServiceError::invalid("任务不能把自己设为父任务"));
        }
        let mut cursor = p.parent;
        let mut depth = 0;
        while let Some(pid) = cursor {
            if Some(pid) == child {
                return Err(ServiceError::invalid("父子关系不能成环"));
            }
            depth += 1;
            if depth > 64 {
                return Err(ServiceError::invalid("父子任务层级过深"));
            }
            let item = self.issue(pid)?;
            if item.workspace_id != self.workspace().id {
                break;
            }
            cursor = item.parent;
        }
        Ok(())
    }

    pub fn assign(&self, id: IssueId, assignee: Option<MemberId>) -> ServiceResult<Issue> {
        let mut issue = self.issue(id)?;
        let previous = issue.assignee;
        issue.assignee = assignee;
        issue.updated_at = teamai_core::time::now_ms();
        self.store().update_issue(&issue)?;
        self.record(id, ActivityKind::Assigned { to: assignee })?;
        self.store().publish(
            DomainEvent::new(
                self.workspace().id,
                EventKind::IssueAssigned {
                    issue: id,
                    to: assignee,
                },
            )
            .with_issue(id),
        )?;
        if let Some(to) = assignee {
            self.auto_subscribe_issue(id, to)?;
        }
        if previous != assignee {
            let mut exclude = Vec::new();
            if let Some(to) = assignee
                && to != self.me().id
            {
                exclude.push(to);
            }
            let title = match assignee {
                Some(to) => format!(
                    "「{}」指派给 {}",
                    issue.title,
                    self.member(to).map(|m| m.name).unwrap_or_else(|_| "成员".into())
                ),
                None => format!("「{}」取消了负责人", issue.title),
            };
            self.notify_issue_subscribers(&issue, self.me().id, &exclude, title)?;
        }
        if let Some(to) = assignee
            && Some(to) != previous
            && to != self.me().id
        {
            self.deliver_inbox(
                InboxItem::new(
                    self.workspace().id,
                    to,
                    InboxKind::Assigned,
                    format!("指派给你：{}", issue.title),
                )
                .with_issue(id),
            )?;
        }
        Ok(issue)
    }

    /// 把任务挂到小队（`None` 表示移出小队）。
    /// 小队有队长且任务还没负责人时，负责人默认归队长。
    pub fn assign_squad(&self, id: IssueId, squad: Option<SquadId>) -> ServiceResult<Issue> {
        let mut issue = self.issue(id)?;
        let leader = match squad {
            Some(squad_id) => self.squad(squad_id)?.leader_id,
            None => None,
        };
        issue.squad_id = squad;
        issue.updated_at = teamai_core::time::now_ms();
        self.store().update_issue(&issue)?;
        self.record(id, ActivityKind::SquadChanged { squad })?;
        self.publish_updated(id)?;
        if issue.assignee.is_none()
            && let Some(leader) = leader
        {
            return self.assign(id, Some(leader));
        }
        Ok(issue)
    }

    pub fn add_label(&self, id: IssueId, label: LabelId) -> ServiceResult<Issue> {
        let _ = self.issue(id)?;
        if !self.labels()?.iter().any(|l| l.id == label) {
            return Err(ServiceError::not_found("标签", label));
        }
        self.store().add_issue_label(id, label)?;
        self.record(id, ActivityKind::LabelAdded { label })?;
        self.publish_updated(id)?;
        self.issue(id)
    }

    pub fn remove_label(&self, id: IssueId, label: LabelId) -> ServiceResult<Issue> {
        let _ = self.issue(id)?;
        if !self.labels()?.iter().any(|l| l.id == label) {
            return Err(ServiceError::not_found("标签", label));
        }
        self.store().remove_issue_label(id, label)?;
        self.record(id, ActivityKind::LabelRemoved { label })?;
        self.publish_updated(id)?;
        self.issue(id)
    }

    pub fn delete_issue(&self, id: IssueId) -> ServiceResult<()> {
        if !self.store().delete_issue(id)? {
            return Err(ServiceError::not_found("任务", id));
        }
        Ok(())
    }

    /// 复制任务：正文、项目、优先级、负责人、父任务、小队、标签、截止日期与预估
    /// 都照抄，默认标题加「（副本）」，新任务回到排队列。
    pub fn clone_issue(&self, id: IssueId, title: Option<&str>) -> ServiceResult<Issue> {
        let original = self.issue(id)?;
        let title = match title.map(str::trim).filter(|s| !s.is_empty()) {
            Some(title) => title.to_string(),
            None => {
                let base: String = original.title.chars().take(194).collect();
                format!("{base}（副本）")
            }
        };
        let new = NewIssue {
            title,
            body: original.body.clone(),
            project_id: original.project_id,
            priority: original.priority,
            assignee: original.assignee,
            parent: original.parent,
            squad_id: original.squad_id,
            labels: original.labels.clone(),
            due_at: original.due_at,
            estimate: original.estimate,
            stage: original.stage,
            ..Default::default()
        };
        self.create_issue(new)
    }

    // ------------------------------------------------------------ 状态

    pub fn move_issue(&self, id: IssueId, target: StateId) -> ServiceResult<Issue> {
        let mut issue = self.issue(id)?;
        let allowed = self.project_states(issue.project_id)?;
        if !allowed.iter().any(|state| state.id == target) {
            return Err(ServiceError::invalid(
                "目标状态列不属于项目工作流",
            ));
        }
        let states = self.states()?;
        let (from, to) = issue.transition(&states, target)?;
        self.store().update_issue(&issue)?;
        self.record(
            id,
            ActivityKind::StateChanged {
                from: from.id,
                to: to.id,
            },
        )?;
        self.store().publish(
            DomainEvent::new(
                self.workspace().id,
                EventKind::IssueStateChanged {
                    issue: id,
                    from: from.id,
                    to: to.id,
                },
            )
            .with_issue(id),
        )?;
        self.notify_issue_subscribers(
            &issue,
            self.me().id,
            &[],
            format!("「{}」状态：{} → {}", issue.title, from.name, to.name),
        )?;
        if !from.is_closed() && to.is_closed() {
            if let Err(error) = self.notify_child_barrier(id) {
                tracing::warn!(issue = %id, %error, "子任务阶段屏障通知失败");
            }
        }
        Ok(issue)
    }

    /// 子任务关闭后检查阶段屏障：最低未完成阶段里的子任务全部进入终态时，
    /// 通知父任务负责人。只有还有更高的已分阶段在等待时才按阶段通知；
    /// 最后一个阶段关闭时先不通知，等全部子任务（包括未分阶段）都结束再汇总通知一次。
    pub(crate) fn notify_child_barrier(&self, child_id: IssueId) -> ServiceResult<()> {
        let child = self.issue(child_id)?;
        let Some(parent_id) = child.parent else {
            return Ok(());
        };
        let parent = self.issue(parent_id)?;
        if self.state(parent.state_id)?.is_closed() {
            return Ok(());
        }
        let Some(recipient) = parent.assignee else {
            return Ok(());
        };
        if recipient == self.me().id {
            return Ok(());
        }
        let children = self.issue_children(parent_id)?;
        let category_of = |issue: &Issue| -> ServiceResult<StateCategory> {
            Ok(self.state(issue.state_id)?.category)
        };
        let is_open = |issue: &Issue| -> ServiceResult<bool> {
            let category = category_of(issue)?;
            Ok(!matches!(
                category,
                StateCategory::Done | StateCategory::Cancelled
            ))
        };

        let Some(group) = child.stage else {
            // 未分阶段子任务属于最后的隐式阶段，只有全部子任务都结束才汇总通知。
            for sibling in &children {
                if is_open(sibling)? {
                    return Ok(());
                }
            }
            return self.deliver_stage_barrier(&parent, recipient, None);
        };

        let mut higher_staged_open = false;
        for sibling in &children {
            let open = is_open(sibling)?;
            match sibling.stage {
                Some(stage) if stage < group => {
                    // 更低的阶段还没结束，这不是当前关闭的屏障。
                    if open {
                        return Ok(());
                    }
                }
                Some(stage) if stage == group => {
                    if open {
                        return Ok(());
                    }
                }
                Some(stage) if stage > group => {
                    higher_staged_open |= open;
                }
                None => {
                    // 未分阶段子任务排在所有已分阶段之后，不单独触发阶段通知。
                }
                _ => {}
            }
        }
        if higher_staged_open {
            return self.deliver_stage_barrier(&parent, recipient, Some(group));
        }
        for sibling in &children {
            if is_open(sibling)? {
                return Ok(());
            }
        }
        self.deliver_stage_barrier(&parent, recipient, None)
    }

    fn deliver_stage_barrier(
        &self,
        parent: &Issue,
        recipient: MemberId,
        stage: Option<i32>,
    ) -> ServiceResult<()> {
        let title = match stage {
            Some(stage) => format!("「{}」的第 {stage} 阶段子任务已完成", parent.title),
            None => format!("「{}」的子任务全部完成", parent.title),
        };
        self.deliver_inbox(
            InboxItem::new(
                self.workspace().id,
                recipient,
                InboxKind::ChildrenDone,
                title,
            )
            .with_issue(parent.id),
        )
    }

    pub fn move_issue_to(&self, id: IssueId, category: StateCategory) -> ServiceResult<Issue> {
        let issue = self.issue(id)?;
        let target = self.state_of_category_for(issue.project_id, category)?;
        self.move_issue(id, target)
    }

    // ------------------------------------------------------------ 评论

    pub fn comment(&self, id: IssueId, body: impl Into<String>) -> ServiceResult<Comment> {
        let issue = self.issue(id)?;
        let body = body.into();
        if body.trim().is_empty() {
            return Err(ServiceError::invalid("评论不能为空"));
        }
        let comment = Comment::new(id, Some(self.me().id), body.clone());
        self.store().insert_comment(&comment)?;
        self.record(id, ActivityKind::Commented { comment: comment.id })?;
        let flat: String = body.split_whitespace().collect::<Vec<_>>().join(" ");
        let preview: String = flat.chars().take(60).collect();
        let preview = if flat.chars().count() > 60 {
            format!("{preview}…")
        } else {
            preview
        };
        self.store().publish(
            DomainEvent::new(
                self.workspace().id,
                EventKind::CommentAdded {
                    issue: id,
                    comment: comment.id,
                    author: Some(self.me().id),
                    body,
                },
            )
            .with_issue(id),
        )?;

        self.auto_subscribe_issue(id, self.me().id)?;
        let mentioned = self.mentioned_members(&comment)?;
        // @提及 → 收件箱。被提及的 Agent 要不要立刻接活由调用方决定
        // （见 `agent_mentions`），这里不自动烧钱。
        for member in &mentioned {
            let member = *member;
            if member == self.me().id {
                continue;
            }
            self.deliver_inbox(
                InboxItem::new(
                    self.workspace().id,
                    member,
                    InboxKind::Mentioned,
                    format!("{} 在「{}」里提到了你", self.me().name, issue.title),
                )
                .with_issue(id),
            )?;
        }
        let title = if preview.is_empty() {
            format!("{} 评论了「{}」", self.me().name, issue.title)
        } else {
            format!("{} 评论了「{}」：{}", self.me().name, issue.title, preview)
        };
        self.notify_issue_subscribers(&issue, self.me().id, &mentioned, title)?;
        Ok(comment)
    }

    /// 这条评论里被 `@` 到的智能体成员（可能为空），供自动派发用。
    pub fn agent_mentions(&self, comment: &Comment) -> ServiceResult<Vec<MemberId>> {
        let members = self.members()?;
        Ok(comment
            .mentions(&members)
            .into_iter()
            .filter(|id| members.iter().any(|m| m.id == *id && m.is_agent()))
            .collect())
    }

    /// 删除一条评论：作者本人或管理员可删；删除后不保留占位。
    pub fn delete_comment(&self, issue_id: IssueId, comment_id: CommentId) -> ServiceResult<()> {
        let _ = self.issue(issue_id)?;
        let comment = self
            .store()
            .list_comments(issue_id, 100_000)?
            .into_iter()
            .find(|c| c.id == comment_id)
            .ok_or_else(|| ServiceError::not_found("评论", comment_id))?;
        let allowed =
            comment.author == Some(self.me().id) || self.me().role.can_manage_workspace();
        if !allowed {
            return Err(ServiceError::Forbidden("只能删除自己的评论".into()));
        }
        if !self.store().delete_comment(comment_id)? {
            return Err(ServiceError::not_found("评论", comment_id));
        }
        self.store().publish(
            DomainEvent::new(
                self.workspace().id,
                EventKind::IssueUpdated { issue: issue_id },
            )
            .with_issue(issue_id),
        )?;
        Ok(())
    }

    /// 修改一条评论正文：作者本人或管理员可改；空正文拒绝。
    pub fn update_comment(
        &self,
        issue_id: IssueId,
        comment_id: CommentId,
        body: impl Into<String>,
    ) -> ServiceResult<Comment> {
        let _ = self.issue(issue_id)?;
        let body = body.into();
        if body.trim().is_empty() {
            return Err(ServiceError::invalid("评论不能为空"));
        }
        let mut comment = self
            .store()
            .list_comments(issue_id, 100_000)?
            .into_iter()
            .find(|c| c.id == comment_id)
            .ok_or_else(|| ServiceError::not_found("评论", comment_id))?;
        let allowed =
            comment.author == Some(self.me().id) || self.me().role.can_manage_workspace();
        if !allowed {
            return Err(ServiceError::Forbidden("只能修改自己的评论".into()));
        }
        let updated_at = teamai_core::time::now_ms();
        if !self.store().update_comment(comment_id, &body, updated_at)? {
            return Err(ServiceError::not_found("评论", comment_id));
        }
        comment.body = body;
        comment.updated_at = updated_at;
        self.store().publish(
            DomainEvent::new(
                self.workspace().id,
                EventKind::IssueUpdated { issue: issue_id },
            )
            .with_issue(issue_id),
        )?;
        Ok(comment)
    }

    fn mentioned_members(&self, comment: &Comment) -> ServiceResult<Vec<MemberId>> {
        Ok(comment.mentions(&self.members()?))
    }

    // ------------------------------------------------------------ 评审

    /// 提交评审。
    ///
    /// 通过 → 任务到「已完成」；要求修改 → 回到「执行中」等重跑；
    /// 仅意见 → 状态不变。这是 Multica 的评审关卡：不通过就不算完成。
    pub fn submit_review(
        &self,
        id: IssueId,
        verdict: ReviewVerdict,
        body: impl Into<String>,
    ) -> ServiceResult<Review> {
        let issue = self.issue(id)?;
        let body = body.into();
        let run = self.runs(id, 1)?.first().map(|r| r.id);
        let review = Review::new(id, run, Some(self.me().id), verdict, body);
        self.store().insert_review(&review)?;
        self.record(
            id,
            ActivityKind::ReviewSubmitted {
                review: review.id,
                verdict,
            },
        )?;
        self.store().publish(
            DomainEvent::new(
                self.workspace().id,
                EventKind::ReviewSubmitted {
                    review: review.id,
                    verdict,
                    issue: id,
                },
            )
            .with_issue(id),
        )?;

        match verdict {
            ReviewVerdict::Approved => {
                let _ = self.move_issue_to(id, StateCategory::Done)?;
            }
            ReviewVerdict::ChangesRequested => {
                let _ = self.move_issue_to(id, StateCategory::InProgress)?;
            }
            ReviewVerdict::Commented => {}
        }

        self.auto_subscribe_issue(id, self.me().id)?;
        let mut exclude = Vec::new();
        if let Some(creator) = issue.creator
            && creator != self.me().id
        {
            exclude.push(creator);
        }
        self.notify_issue_subscribers(
            &issue,
            self.me().id,
            &exclude,
            format!("「{}」的评审结果：{}", issue.title, verdict.label()),
        )?;

        // 有交付物时通知创建者
        if let Some(creator) = issue.creator
            && creator != self.me().id
        {
            self.deliver_inbox(
                InboxItem::new(
                    self.workspace().id,
                    creator,
                    InboxKind::ReviewRequested,
                    format!("「{}」的评审结果：{}", issue.title, verdict.label()),
                )
                .with_issue(id),
            )?;
        }
        Ok(review)
    }

    // ------------------------------------------------------------ 内部

    pub(crate) fn record(&self, issue: IssueId, kind: ActivityKind) -> ServiceResult<()> {
        self.store()
            .insert_activity(&Activity::new(issue, Some(self.me().id), kind))?;
        Ok(())
    }

    pub(crate) fn publish_updated_event(&self, issue: IssueId) -> ServiceResult<()> {
        self.store().publish(
            DomainEvent::new(
                self.workspace().id,
                EventKind::IssueUpdated { issue },
            )
            .with_issue(issue),
        )?;
        Ok(())
    }

    pub(crate) fn publish_updated(&self, issue: IssueId) -> ServiceResult<()> {
        self.publish_updated_event(issue)?;
        let issue = self.issue(issue)?;
        self.notify_issue_subscribers(
            &issue,
            self.me().id,
            &[],
            format!("「{}」有更新", issue.title),
        )
    }

    // ------------------------------------------------------------ 标签与项目

    // ------------------------------------------------------------ 项目与智能体

    pub fn create_project(&self, mut project: teamai_core::project::Project) -> ServiceResult<teamai_core::project::Project> {
        project.workspace_id = self.workspace().id;
        crate::admin::normalize_project(&mut project);
        project.validate()?;
        if self
            .projects()?
            .iter()
            .any(|p| p.key.eq_ignore_ascii_case(&project.key))
        {
            return Err(ServiceError::invalid(format!(
                "项目短码 {} 已被占用",
                project.key
            )));
        }
        self.store().insert_project(&project)?;
        Ok(project)
    }

    /// 建智能体，同时建一个对应的 agent 成员，
    /// 这样它可以直接当任务负责人、评论作者、评审人。
    pub fn create_agent(&self, mut agent: teamai_core::agent::Agent) -> ServiceResult<teamai_core::agent::Agent> {
        agent.workspace_id = self.workspace().id;
        if agent.name.trim().is_empty() {
            return Err(ServiceError::invalid("智能体名字不能为空"));
        }
        if let Some(runtime_id) = agent.runtime_id {
            self.ensure_runtime(runtime_id)?;
        }
        agent.thinking_level = agent
            .thinking_level
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        if let Some(config) = &agent.mcp_config {
            teamai_acp::mcp::validate_mcp_config(config).map_err(ServiceError::invalid)?;
        }
        self.store().insert_agent(&agent)?;
        let member = teamai_core::org::Member::agent(
            self.workspace().id,
            agent.id,
            agent.name.clone(),
        );
        self.store().insert_member(&member)?;
        Ok(agent)
    }

    pub fn create_squad(&self, mut squad: teamai_core::org::Squad) -> ServiceResult<teamai_core::org::Squad> {
        squad.workspace_id = self.workspace().id;
        let name = squad.name.trim().to_string();
        if name.is_empty() {
            return Err(ServiceError::invalid("小队名字不能为空"));
        }
        if self.squads()?.iter().any(|s| s.name == name) {
            return Err(ServiceError::invalid(format!("小队名字「{name}」已被占用")));
        }
        squad.name = name;
        if let Some(leader) = squad.leader_id {
            self.ensure_member(leader)?;
        }
        self.store().insert_squad(&squad)?;
        // 队长自动算小队成员
        if let Some(leader) = squad.leader_id {
            self.store().add_squad_member(squad.id, leader)?;
        }
        Ok(squad)
    }

    pub fn create_skill(&self, mut skill: teamai_core::org::Skill) -> ServiceResult<teamai_core::org::Skill> {
        skill.workspace_id = self.workspace().id;
        skill.validate()?;
        self.store().insert_skill(&skill)?;
        Ok(skill)
    }

    pub fn create_label(
        &self,
        name: impl Into<String>,
        color: impl Into<String>,
    ) -> ServiceResult<Label> {
        let label = Label::new(self.workspace().id, name, color);
        self.store().insert_label(&label)?;
        Ok(label)
    }

    pub fn delete_label(&self, id: LabelId) -> ServiceResult<()> {
        if !self.store().delete_label(id)? {
            return Err(ServiceError::not_found("标签", id));
        }
        Ok(())
    }
}

/// 从描述第一行提取标题：去掉常见 Markdown 前缀与有序列表编号。
fn strip_title_prefix(line: &str) -> &str {
    let trimmed = line.trim_start();
    if let Some(pos) = trimmed.find(['.', ')']) {
        let prefix = &trimmed[..pos];
        if pos > 0
            && pos <= 3
            && prefix.chars().all(|c| c.is_ascii_digit())
        {
            return trimmed[pos + 1..].trim_start();
        }
    }
    trimmed
        .trim_start_matches(|c: char| matches!(c, '#' | '>' | '*' | '-' | '+') || c.is_whitespace())
        .trim()
}
