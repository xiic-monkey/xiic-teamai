//! 批量编辑任务与撤销。
//!
//! 批量编辑在一个事务里落库，同时保存每个任务修改前后的字段快照。撤销时
//! 逐字段核对当前值是否仍是批量编辑后的值：只恢复批量编辑真正改过的字段，
//! 之后在别的字段上的修改不受影响；被改过的字段若又发生变化则整批拒绝，
//! 不做半截撤销。

use crate::{ServiceError, ServiceResult, Team};
use std::collections::{HashMap, HashSet};
use teamai_core::collab::{InboxItem, InboxKind};
use teamai_core::event::{DomainEvent, EventKind};
use teamai_core::ids::*;
use teamai_core::issue::{Activity, ActivityKind, Issue, IssuePriority};
use teamai_core::issue_batch::{
    IssueBatch, IssueBatchItem, IssueBatchSnapshot, MAX_BATCH_ISSUES,
};
use teamai_core::org::Member;

#[derive(Debug, Clone, Default)]
pub struct BatchIssuePatch {
    pub state_id: Option<StateId>,
    pub priority: Option<IssuePriority>,
    /// `None` 不改；`Some(None)` 清空；`Some(Some(id))` 设置。
    pub assignee: Option<Option<MemberId>>,
    pub project_id: Option<Option<ProjectId>>,
    pub squad_id: Option<Option<SquadId>>,
    pub stage: Option<Option<i32>>,
    pub add_labels: Vec<LabelId>,
    pub remove_labels: Vec<LabelId>,
}

impl BatchIssuePatch {
    pub fn is_empty(&self) -> bool {
        self.state_id.is_none()
            && self.priority.is_none()
            && self.assignee.is_none()
            && self.project_id.is_none()
            && self.squad_id.is_none()
            && self.stage.is_none()
            && self.add_labels.is_empty()
            && self.remove_labels.is_empty()
    }

    fn summary(&self) -> String {
        let mut parts = Vec::new();
        if self.state_id.is_some() {
            parts.push("状态");
        }
        if self.priority.is_some() {
            parts.push("优先级");
        }
        if self.assignee.is_some() {
            parts.push("负责人");
        }
        if self.project_id.is_some() {
            parts.push("项目");
        }
        if self.squad_id.is_some() {
            parts.push("小队");
        }
        if self.stage.is_some() {
            parts.push("阶段");
        }
        if !self.add_labels.is_empty() || !self.remove_labels.is_empty() {
            parts.push("标签");
        }
        format!("批量编辑：{}", parts.join("、"))
    }
}

fn snapshot(issue: &Issue) -> IssueBatchSnapshot {
    IssueBatchSnapshot {
        state_id: issue.state_id,
        priority: issue.priority,
        assignee: issue.assignee,
        project_id: issue.project_id,
        number: issue.number,
        position: issue.position,
        squad_id: issue.squad_id,
        stage: issue.stage,
        labels: issue.labels.clone(),
        closed_at: issue.closed_at,
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct FieldDiff {
    state: bool,
    priority: bool,
    assignee: bool,
    project: bool,
    squad: bool,
    stage: bool,
    labels: bool,
}

impl FieldDiff {
    fn any(&self) -> bool {
        self.state
            || self.priority
            || self.assignee
            || self.project
            || self.squad
            || self.stage
            || self.labels
    }
}

fn diff_fields(before: &IssueBatchSnapshot, after: &IssueBatchSnapshot) -> FieldDiff {
    FieldDiff {
        state: before.state_id != after.state_id,
        priority: before.priority != after.priority,
        assignee: before.assignee != after.assignee,
        project: before.project_id != after.project_id
            || before.number != after.number
            || before.position != after.position,
        squad: before.squad_id != after.squad_id,
        stage: before.stage != after.stage,
        labels: before.labels != after.labels,
    }
}

fn ensure_current_matches(
    current: &Issue,
    item: &IssueBatchItem,
    diff: FieldDiff,
) -> Result<(), String> {
    let mut changed = Vec::new();
    if diff.state && current.state_id != item.after.state_id {
        changed.push("状态");
    }
    if diff.priority && current.priority != item.after.priority {
        changed.push("优先级");
    }
    if diff.assignee && current.assignee != item.after.assignee {
        changed.push("负责人");
    }
    if diff.project
        && (current.project_id != item.after.project_id
            || current.number != item.after.number
            || current.position != item.after.position)
    {
        changed.push("项目");
    }
    if diff.squad && current.squad_id != item.after.squad_id {
        changed.push("小队");
    }
    if diff.stage && current.stage != item.after.stage {
        changed.push("阶段");
    }
    if diff.labels && current.labels != item.after.labels {
        changed.push("标签");
    }
    if changed.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "任务 {} 在批量编辑后又有变化（{}），无法撤销",
            item.issue_id,
            changed.join("、")
        ))
    }
}

impl Team {
    pub fn batch_update_issues(
        &self,
        actor: &Member,
        issue_ids: &[IssueId],
        patch: &BatchIssuePatch,
    ) -> ServiceResult<IssueBatch> {
        if !actor.role.can_write() {
            return Err(ServiceError::Forbidden(
                "当前角色是只读的，不能批量编辑任务".into(),
            ));
        }
        if patch.is_empty() {
            return Err(ServiceError::invalid(
                "至少提供状态/优先级/负责人/项目/小队/阶段/标签之一",
            ));
        }
        let mut seen = HashSet::new();
        let ids: Vec<IssueId> = issue_ids
            .iter()
            .copied()
            .filter(|id| seen.insert(*id))
            .collect();
        if ids.is_empty() {
            return Err(ServiceError::invalid("至少选择一个任务"));
        }
        if ids.len() > MAX_BATCH_ISSUES {
            return Err(ServiceError::invalid(format!(
                "一次最多批量编辑 {MAX_BATCH_ISSUES} 个任务"
            )));
        }

        let states = self.states()?;
        if let Some(state_id) = patch.state_id
            && !states.iter().any(|state| state.id == state_id)
        {
            return Err(ServiceError::not_found("状态列", state_id));
        }
        if let Some(Some(project_id)) = patch.project_id {
            let _ = self.project(project_id)?;
            if !self.member_can_access_project(actor, project_id, true)? {
                return Err(ServiceError::Forbidden(
                    "没有目标项目的写权限".into(),
                ));
            }
        }
        if let Some(Some(assignee)) = patch.assignee {
            self.ensure_member(assignee)?;
        }
        let squad_leader = match patch.squad_id {
            Some(Some(squad_id)) => self.squad(squad_id)?.leader_id,
            _ => None,
        };
        if let Some(Some(stage)) = patch.stage
            && stage < 1
        {
            return Err(ServiceError::invalid("任务阶段必须是大于 0 的整数"));
        }
        let labels = self.labels()?;
        for label in patch.add_labels.iter().chain(patch.remove_labels.iter()) {
            if !labels.iter().any(|item| item.id == *label) {
                return Err(ServiceError::not_found("标签", label));
            }
        }

        let mut next_numbers: HashMap<Option<ProjectId>, i64> = HashMap::new();
        let mut work = Vec::with_capacity(ids.len());
        let mut items = Vec::with_capacity(ids.len());
        let mut changed_indexes = Vec::new();

        for id in ids {
            let mut issue = self.issue(id)?;
            if issue.workspace_id != self.workspace().id {
                return Err(ServiceError::not_found("任务", id));
            }
            if let Some(project_id) = issue.project_id
                && !self.member_can_access_project(actor, project_id, true)?
            {
                return Err(ServiceError::Forbidden(format!(
                    "没有任务 {id} 所在项目的写权限"
                )));
            }

            let before = snapshot(&issue);
            let mut changed = false;
            let final_project = patch.project_id.unwrap_or(issue.project_id);
            let final_states = self.project_states(final_project)?;
            let old_category = self.state(issue.state_id)?.category;

            if let Some(state_id) = patch.state_id
            {
                if !final_states.iter().any(|state| state.id == state_id) {
                    return Err(ServiceError::invalid(format!(
                        "任务 {id} 的目标状态列不属于最终项目工作流"
                    )));
                }
                if issue.state_id != state_id {
                    issue.transition(&states, state_id)?;
                    changed = true;
                }
            }
            if let Some(priority) = patch.priority
                && issue.priority != priority
            {
                issue.priority = priority;
                changed = true;
            }
            if let Some(target) = patch.project_id
                && issue.project_id != target
            {
                let number = match next_numbers.get(&target).copied() {
                    Some(next) => {
                        next_numbers.insert(target, next + 1);
                        next
                    }
                    None => {
                        let next = self
                            .store()
                            .next_issue_number(self.workspace().id, target)?;
                        next_numbers.insert(target, next + 1);
                        next
                    }
                };
                issue.project_id = target;
                issue.number = number;
                issue.position = number as f64;
                changed = true;
                if patch.state_id.is_none()
                    && !final_states.iter().any(|state| state.id == issue.state_id)
                {
                    let mapped = final_states
                        .iter()
                        .find(|state| state.category == old_category)
                        .cloned()
                        .ok_or_else(|| {
                            ServiceError::invalid(format!(
                                "目标项目工作流缺少类别 {old_category} 的状态列"
                            ))
                        })?;
                    issue.state_id = mapped.id;
                    issue.closed_at = if mapped.is_closed() {
                        Some(teamai_core::time::now_ms())
                    } else {
                        None
                    };
                }
            }
            if let Some(squad) = patch.squad_id
                && issue.squad_id != squad
            {
                issue.squad_id = squad;
                changed = true;
            }
            if matches!(patch.squad_id, Some(Some(_)))
                && issue.assignee.is_none()
                && let Some(leader) = squad_leader
            {
                issue.assignee = Some(leader);
                changed = true;
            }
            if let Some(assignee) = patch.assignee
                && issue.assignee != assignee
            {
                issue.assignee = assignee;
                changed = true;
            }
            if let Some(stage) = patch.stage
                && issue.stage != stage
            {
                issue.stage = stage;
                changed = true;
            }
            let old_labels = issue.labels.clone();
            if !patch.remove_labels.is_empty() {
                issue
                    .labels
                    .retain(|label| !patch.remove_labels.contains(label));
            }
            for label in &patch.add_labels {
                if !issue.labels.contains(label) {
                    issue.labels.push(*label);
                }
            }
            if issue.labels != old_labels {
                changed = true;
            }
            if changed {
                issue.validate()?;
                issue.updated_at = teamai_core::time::now_ms();
            }

            let after = snapshot(&issue);
            if diff_fields(&before, &after).any() {
                changed_indexes.push(items.len());
            }
            items.push(IssueBatchItem {
                issue_id: id,
                before,
                after,
            });
            work.push(issue);
        }

        let label_replacements: Vec<(IssueId, Vec<LabelId>)> = changed_indexes
            .iter()
            .filter_map(|index| {
                let item = &items[*index];
                (work[*index].labels != item.before.labels)
                    .then(|| (item.issue_id, work[*index].labels.clone()))
            })
            .collect();
        let changed_issues: Vec<Issue> = changed_indexes
            .iter()
            .map(|index| work[*index].clone())
            .collect();
        let batch = IssueBatch::new(
            self.workspace().id,
            actor.id,
            patch.summary(),
            items,
        );
        self.store()
            .apply_issue_batch(&changed_issues, &label_replacements, &batch)?;

        for index in &changed_indexes {
            let item = &batch.items[*index];
            let issue = &work[*index];
            self.store().insert_activity(&Activity::new(
                item.issue_id,
                Some(actor.id),
                ActivityKind::BatchEdited {
                    batch: batch.id,
                    summary: batch.summary.clone(),
                },
            ))?;
            self.publish_batch_change(
                actor.id,
                issue.id,
                &issue.title,
                &item.before,
                &item.after,
            )?;
        }
        Ok(batch)
    }

    pub fn undo_issue_batch(
        &self,
        actor: &Member,
        batch_id: BatchId,
    ) -> ServiceResult<IssueBatch> {
        if !actor.role.can_write() {
            return Err(ServiceError::Forbidden(
                "当前角色是只读的，不能撤销批量编辑".into(),
            ));
        }
        let mut batch = self
            .store()
            .get_issue_batch(batch_id)?
            .filter(|batch| batch.workspace_id == self.workspace().id)
            .ok_or_else(|| ServiceError::not_found("批量编辑记录", batch_id))?;
        if batch.actor_id != actor.id && !actor.role.can_manage_workspace() {
            return Err(ServiceError::Forbidden(
                "只有发起批量编辑的成员或管理员可以撤销".into(),
            ));
        }
        if batch.undone_at.is_some() {
            return Err(ServiceError::Conflict("该批量编辑已经撤销".into()));
        }

        let mut restores = Vec::new();
        let mut label_replacements = Vec::new();
        for item in &batch.items {
            let diff = diff_fields(&item.before, &item.after);
            if !diff.any() {
                continue;
            }
            let current = self
                .store()
                .get_issue(item.issue_id)?
                .filter(|issue| issue.workspace_id == self.workspace().id)
                .ok_or_else(|| {
                    ServiceError::Conflict(format!(
                        "任务 {} 已被删除，无法撤销",
                        item.issue_id
                    ))
                })?;
            if let Some(project_id) = current.project_id
                && !self.member_can_access_project(actor, project_id, true)?
            {
                return Err(ServiceError::Forbidden(format!(
                    "没有任务 {} 所在项目的写权限",
                    item.issue_id
                )));
            }
            if let Some(project_id) = item.before.project_id
                && !self.member_can_access_project(actor, project_id, true)?
            {
                return Err(ServiceError::Forbidden(
                    "没有要恢复到的项目的写权限".into(),
                ));
            }
            ensure_current_matches(&current, item, diff)
                .map_err(ServiceError::Conflict)?;

            let before = snapshot(&current);
            let mut restored = current.clone();
            if diff.state {
                restored.state_id = item.before.state_id;
                restored.closed_at = item.before.closed_at;
            }
            if diff.priority {
                restored.priority = item.before.priority;
            }
            if diff.assignee {
                restored.assignee = item.before.assignee;
            }
            if diff.project {
                restored.project_id = item.before.project_id;
                restored.number = item.before.number;
                restored.position = item.before.position;
            }
            if diff.squad {
                restored.squad_id = item.before.squad_id;
            }
            if diff.stage {
                restored.stage = item.before.stage;
            }
            if diff.labels {
                restored.labels = item.before.labels.clone();
                label_replacements.push((item.issue_id, item.before.labels.clone()));
            }
            restored.updated_at = teamai_core::time::now_ms();
            let after = snapshot(&restored);
            restores.push((restored, before, after));
        }

        let issues: Vec<Issue> = restores
            .iter()
            .map(|(issue, _, _)| issue.clone())
            .collect();
        let now = teamai_core::time::now_ms();
        if !self.store().undo_issue_batch(
            &issues,
            &label_replacements,
            batch_id,
            actor.id,
            now,
        )? {
            return Err(ServiceError::Conflict("该批量编辑已经撤销".into()));
        }
        batch.undone_at = Some(now);
        batch.undone_by = Some(actor.id);

        for (issue, before, after) in &restores {
            self.store().insert_activity(&Activity::new(
                issue.id,
                Some(actor.id),
                ActivityKind::BatchUndone { batch: batch_id },
            ))?;
            self.publish_batch_change(actor.id, issue.id, &issue.title, before, after)?;
        }
        Ok(batch)
    }

    pub fn latest_issue_batch(&self, actor: &Member) -> ServiceResult<Option<IssueBatch>> {
        Ok(self
            .store()
            .latest_issue_batch(self.workspace().id, actor.id)?)
    }

    pub fn issue_batches(
        &self,
        actor: &Member,
        limit: usize,
    ) -> ServiceResult<Vec<IssueBatch>> {
        Ok(self.store().list_issue_batches(
            self.workspace().id,
            actor.id,
            limit.clamp(1, 200),
        )?)
    }

    fn publish_batch_change(
        &self,
        actor_id: MemberId,
        issue_id: IssueId,
        title: &str,
        before: &IssueBatchSnapshot,
        after: &IssueBatchSnapshot,
    ) -> ServiceResult<()> {
        let diff = diff_fields(before, after);
        if !diff.any() {
            return Ok(());
        }
        if diff.state {
            self.store().publish(
                DomainEvent::new(
                    self.workspace().id,
                    EventKind::IssueStateChanged {
                        issue: issue_id,
                        from: before.state_id,
                        to: after.state_id,
                    },
                )
                .with_issue(issue_id),
            )?;
            let states = self.states()?;
            let from_closed = states
                .iter()
                .find(|state| state.id == before.state_id)
                .is_some_and(|state| state.category.is_closed());
            let to_closed = states
                .iter()
                .find(|state| state.id == after.state_id)
                .is_some_and(|state| state.category.is_closed());
            if !from_closed && to_closed
                && let Err(error) = self.notify_child_barrier(issue_id)
            {
                tracing::warn!(issue = %issue_id, %error, "子任务阶段屏障通知失败");
            }
        }
        if diff.assignee {
            if let Some(to) = after.assignee {
                self.auto_subscribe_issue(issue_id, to)?;
            }
            self.store().publish(
                DomainEvent::new(
                    self.workspace().id,
                    EventKind::IssueAssigned {
                        issue: issue_id,
                        to: after.assignee,
                    },
                )
                .with_issue(issue_id),
            )?;
            if let Some(to) = after.assignee
                && to != actor_id
            {
                self.deliver_inbox(
                    InboxItem::new(
                        self.workspace().id,
                        to,
                        InboxKind::Assigned,
                        format!("指派给你：{title}"),
                    )
                    .with_issue(issue_id),
                )?;
            }
        }
        if diff.priority || diff.project || diff.squad || diff.stage || diff.labels {
            self.publish_updated_event(issue_id)?;
        }
        let mut exclude = Vec::new();
        if diff.assignee
            && let Some(to) = after.assignee
            && to != actor_id
        {
            exclude.push(to);
        }
        if let Ok(issue) = self.issue(issue_id) {
            self.notify_issue_subscribers(
                &issue,
                actor_id,
                &exclude,
                format!("「{}」有更新", issue.title),
            )?;
        }
        Ok(())
    }
}
