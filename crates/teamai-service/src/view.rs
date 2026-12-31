//! 保存视图：权限、配额、乐观锁与查询翻译。

use crate::{ServiceError, ServiceResult, Team};
use serde_json::Value;
use teamai_core::ids::{IssueViewId, MemberId, ProjectId};
use teamai_core::issue::IssuePriority;
use teamai_core::issue_view::{
    BuiltinIssueView, IssueView, IssueViewDisplay, IssueViewQuery, IssueViewScopeType,
    IssueViewScopeVariant, IssueViewVisibility, builtin_issue_view, builtin_issue_views,
};
use teamai_core::org::{Member, MemberKind};
use teamai_core::workflow::StateCategory;
use teamai_store::{IssueFilter, IssueSort};

/// 每个成员每个工作区最多保存 100 个视图。
pub const MAX_VIEWS_PER_OWNER: i64 = 100;

/// 解析 `view` 参数得到的结果：落库视图或内置视图。
#[derive(Debug, Clone)]
pub enum ViewHandle {
    Saved(IssueView),
    Builtin(BuiltinIssueView),
}

impl ViewHandle {
    pub fn id(&self) -> String {
        match self {
            Self::Saved(view) => view.id.to_string(),
            Self::Builtin(view) => view.id.to_string(),
        }
    }

    pub fn name(&self) -> &str {
        match self {
            Self::Saved(view) => &view.name,
            Self::Builtin(view) => view.name,
        }
    }
}

/// 更新视图时可改的字段。`scope_variant` 用双层 Option 表示「不改 / 清空 / 设值」。
#[derive(Debug, Clone, Default)]
pub struct ViewPatch {
    pub name: Option<String>,
    pub scope_variant: Option<Option<IssueViewScopeVariant>>,
    pub visibility: Option<IssueViewVisibility>,
    pub definition_version: Option<i32>,
    pub query: Option<Value>,
    pub display: Option<Value>,
    pub expected_revision: Option<i64>,
}

impl Team {
    /// 当前成员能看到的视图：自己的私有视图 + 工作区共享视图。
    pub fn list_views(
        &self,
        actor: &Member,
        scope_type: Option<IssueViewScopeType>,
        scope_id: Option<ProjectId>,
    ) -> ServiceResult<Vec<IssueView>> {
        let mut views = self
            .store()
            .list_issue_views_for_user(self.workspace().id, actor.id)?;
        if let Some(kind) = scope_type {
            views.retain(|view| view.scope_type == kind);
        }
        if let Some(pid) = scope_id {
            views.retain(|view| view.scope_id == Some(pid));
        }
        let mut out = Vec::with_capacity(views.len());
        for view in views {
            if view.scope_type == IssueViewScopeType::Project
                && let Some(pid) = view.scope_id
                && !self.member_can_access_project(actor, pid, false)?
            {
                continue;
            }
            out.push(view);
        }
        Ok(out)
    }

    /// 便于本机 CLI / 桌面端使用的「当前成员视图列表」。
    pub fn my_views(&self) -> ServiceResult<Vec<IssueView>> {
        self.list_views(&self.me(), None, None)
    }

    pub fn view(&self, actor: &Member, id: IssueViewId) -> ServiceResult<IssueView> {
        let view = self
            .store()
            .get_issue_view(id)?
            .filter(|view| view.workspace_id == self.workspace().id)
            .ok_or_else(|| ServiceError::not_found("视图", id))?;
        if view.visibility == IssueViewVisibility::Private && view.owner_id != actor.id {
            return Err(ServiceError::not_found("视图", id));
        }
        if view.scope_type == IssueViewScopeType::Project
            && let Some(pid) = view.scope_id
            && !self.member_can_access_project(actor, pid, false)?
        {
            return Err(ServiceError::not_found("视图", id));
        }
        Ok(view)
    }

    pub fn my_view(&self, id: IssueViewId) -> ServiceResult<IssueView> {
        self.view(&self.me(), id)
    }

    pub fn create_view(&self, actor: &Member, mut view: IssueView) -> ServiceResult<IssueView> {
        if !actor.role.can_write() {
            return Err(ServiceError::Forbidden(
                "当前角色是只读的，不能创建视图".into(),
            ));
        }
        view.workspace_id = self.workspace().id;
        view.owner_id = actor.id;
        view.revision = 1;
        view.created_at = teamai_core::time::now_ms();
        view.updated_at = view.created_at;
        if view.definition_version == 0 {
            view.definition_version = 1;
        }
        view.name = view.name.trim().to_string();
        if view.scope_type == IssueViewScopeType::Project {
            let pid = view
                .scope_id
                .ok_or_else(|| ServiceError::invalid("项目视图必须指定项目"))?;
            let _ = self.project(pid)?;
            if !self.member_can_access_project(actor, pid, false)? {
                return Err(ServiceError::Forbidden("没有该项目访问权限".into()));
            }
        }
        view.validate()?;
        if self
            .store()
            .count_issue_views_by_owner(self.workspace().id, actor.id)?
            >= MAX_VIEWS_PER_OWNER
        {
            return Err(ServiceError::invalid(format!(
                "每个成员最多保存 {MAX_VIEWS_PER_OWNER} 个视图，请先删除不用的视图"
            )));
        }
        self.store().insert_issue_view(&view)?;
        Ok(view)
    }

    pub fn update_view(
        &self,
        actor: &Member,
        id: IssueViewId,
        patch: ViewPatch,
    ) -> ServiceResult<IssueView> {
        if !actor.role.can_write() {
            return Err(ServiceError::Forbidden(
                "当前角色是只读的，不能修改视图".into(),
            ));
        }
        let mut view = self
            .store()
            .get_issue_view(id)?
            .filter(|view| view.workspace_id == self.workspace().id)
            .ok_or_else(|| ServiceError::not_found("视图", id))?;
        if view.visibility == IssueViewVisibility::Private && view.owner_id != actor.id {
            return Err(ServiceError::not_found("视图", id));
        }
        if view.visibility == IssueViewVisibility::Workspace
            && view.owner_id != actor.id
            && !actor.role.can_manage_workspace()
        {
            return Err(ServiceError::Forbidden(
                "只能修改自己创建的或管理员共享的视图".into(),
            ));
        }
        if view.scope_type == IssueViewScopeType::Project
            && let Some(pid) = view.scope_id
            && !self.member_can_access_project(actor, pid, false)?
        {
            return Err(ServiceError::not_found("视图", id));
        }
        let current_revision = view.revision;
        if let Some(expected) = patch.expected_revision
            && expected != current_revision
        {
            return Err(ServiceError::Conflict(format!(
                "视图已被修改（当前 revision {current_revision}，期望 {expected}）"
            )));
        }
        if let Some(version) = patch.definition_version
            && version != view.definition_version
        {
            return Err(ServiceError::invalid(format!(
                "不支持修改视图定义版本（当前为 {}）",
                view.definition_version
            )));
        }
        if let Some(name) = patch.name {
            view.name = name.trim().to_string();
        }
        if let Some(variant) = patch.scope_variant {
            view.scope_variant = variant;
        }
        if let Some(visibility) = patch.visibility {
            view.visibility = visibility;
        }
        if let Some(query) = patch.query {
            view.query = query;
        }
        if let Some(display) = patch.display {
            view.display = display;
        }
        view.updated_at = teamai_core::time::now_ms();
        view.revision = current_revision + 1;
        view.validate()?;
        if !self.store().update_issue_view(&view, current_revision)? {
            return Err(ServiceError::Conflict(format!(
                "视图已被修改（当前 revision {current_revision}）"
            )));
        }
        Ok(view)
    }

    pub fn delete_view(&self, actor: &Member, id: IssueViewId) -> ServiceResult<()> {
        if !actor.role.can_write() {
            return Err(ServiceError::Forbidden(
                "当前角色是只读的，不能删除视图".into(),
            ));
        }
        let view = self
            .store()
            .get_issue_view(id)?
            .filter(|view| view.workspace_id == self.workspace().id)
            .ok_or_else(|| ServiceError::not_found("视图", id))?;
        if view.visibility == IssueViewVisibility::Private && view.owner_id != actor.id {
            return Err(ServiceError::not_found("视图", id));
        }
        if view.visibility == IssueViewVisibility::Workspace
            && view.owner_id != actor.id
            && !actor.role.can_manage_workspace()
        {
            return Err(ServiceError::Forbidden(
                "只能删除自己创建的或管理员共享的视图".into(),
            ));
        }
        if !self.store().delete_issue_view(id)? {
            return Err(ServiceError::not_found("视图", id));
        }
        Ok(())
    }

    /// 按 id / 名称解析保存视图或内置视图。
    pub fn resolve_view(&self, actor: &Member, raw: &str) -> ServiceResult<ViewHandle> {
        let raw = raw.trim();
        if raw.is_empty() {
            return Err(ServiceError::invalid("视图编号或名称不能为空"));
        }
        if let Ok(id) = raw.parse::<IssueViewId>() {
            return Ok(ViewHandle::Saved(self.view(actor, id)?));
        }
        let views = self.list_views(actor, None, None)?;
        if let Some(view) = views
            .into_iter()
            .find(|view| view.name.eq_ignore_ascii_case(raw))
        {
            return Ok(ViewHandle::Saved(view));
        }
        if let Some(builtin) = builtin_issue_view(raw) {
            return Ok(ViewHandle::Builtin(builtin));
        }
        if let Some(builtin) = builtin_issue_views()
            .into_iter()
            .find(|view| view.name.eq_ignore_ascii_case(raw))
        {
            return Ok(ViewHandle::Builtin(builtin));
        }
        Err(ServiceError::not_found("视图", raw))
    }

    /// 把视图定义翻译成团队现有的任务筛选条件。
    pub fn view_filter(&self, actor: &Member, raw: &str) -> ServiceResult<IssueFilter> {
        match self.resolve_view(actor, raw)? {
            ViewHandle::Saved(view) => self.saved_view_filter(actor, &view),
            ViewHandle::Builtin(view) => {
                let query = view.query_struct()?;
                let display = view.display_struct()?;
                self.build_view_filter(actor, &query, &display, None, None, None)
            }
        }
    }

    /// 应用视图并返回 (总数, 当前页任务)。
    pub fn view_issues(
        &self,
        actor: &Member,
        raw: &str,
        limit: Option<usize>,
        offset: usize,
    ) -> ServiceResult<(i64, Vec<teamai_core::issue::Issue>)> {
        let filter = self.view_filter(actor, raw)?;
        let total = self
            .store()
            .count_issues(self.workspace().id, &filter)?;
        let mut page = filter;
        page.limit = limit;
        page.offset = offset;
        let issues = self.issues(&page)?;
        Ok((total, issues))
    }

    /// 桌面端侧栏预览：前几条任务 + 总数。
    pub fn view_preview(
        &self,
        actor: &Member,
        raw: &str,
        limit: usize,
    ) -> ServiceResult<(i64, Vec<teamai_core::issue::Issue>)> {
        self.view_issues(actor, raw, Some(limit.max(1).min(20)), 0)
    }

    fn saved_view_filter(&self, actor: &Member, view: &IssueView) -> ServiceResult<IssueFilter> {
        let query = view.query_struct()?;
        let display = view.display_struct()?;
        self.build_view_filter(
            actor,
            &query,
            &display,
            Some(view.scope_type),
            view.scope_id,
            view.scope_variant,
        )
    }

    fn build_view_filter(
        &self,
        actor: &Member,
        query: &IssueViewQuery,
        display: &IssueViewDisplay,
        scope_type: Option<IssueViewScopeType>,
        scope_id: Option<ProjectId>,
        scope_variant: Option<IssueViewScopeVariant>,
    ) -> ServiceResult<IssueFilter> {
        let mut filter = IssueFilter::default();
        self.apply_multi_value_refs(actor, query, &mut filter)?;
        filter.unassigned = query.unassigned || query.include_no_assignee;
        filter.unprojected = query.unprojected || query.include_no_project;
        filter.unlabeled = query.unlabeled;
        filter.unparented = query.unparented;
        filter.unsquaded = query.unsquaded;
        filter.overdue = query.overdue;
        filter.blocked = query.blocked;
        filter.no_due = query.no_due;
        filter.no_estimate = query.no_estimate;
        filter.open_only = query.open_only;
        filter.running_only = query.running_only;
        filter.search = query
            .search
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        filter.due_after = parse_view_time(query.due_after.as_deref(), "dueAfter")?;
        filter.due_before = parse_view_time(query.due_before.as_deref(), "dueBefore")?;
        filter.created_after =
            parse_view_time(query.created_after.as_deref(), "createdAfter")?;
        filter.created_before =
            parse_view_time(query.created_before.as_deref(), "createdBefore")?;
        filter.updated_after =
            parse_view_time(query.updated_after.as_deref(), "updatedAfter")?;
        filter.updated_before =
            parse_view_time(query.updated_before.as_deref(), "updatedBefore")?;
        if !query.property_filters.is_empty() {
            filter.property_filters = self.property_filters_from_json(&query.property_filters_value())?;
        }

        match scope_type {
            Some(IssueViewScopeType::Project) => {
                filter.project_id = Some(
                    scope_id.ok_or_else(|| ServiceError::invalid("项目视图缺少项目"))?,
                );
                // 范围固定为项目时，不再叠加视图自己的项目筛选。
                filter.projects.clear();
                filter.unprojected = false;
            }
            Some(IssueViewScopeType::My) => match scope_variant {
                Some(IssueViewScopeVariant::Assigned) => {
                    filter.assignees.push(actor.id);
                }
                Some(IssueViewScopeVariant::Created) => {
                    filter.creators.push(actor.id);
                }
                Some(IssueViewScopeVariant::Involved) => {
                    filter.involved = Some(actor.id);
                }
                _ => {}
            },
            _ => {}
        }
        match scope_variant {
            Some(IssueViewScopeVariant::Members) => {
                filter.assignee_kind = Some(MemberKind::Human);
            }
            Some(IssueViewScopeVariant::Agents) => {
                filter.assignee_kind = Some(MemberKind::Agent);
            }
            _ => {}
        }

        if display.show_sub_issues == Some(false) {
            filter.unparented = true;
        }
        let (sort, desc) = self.view_sort(display);
        filter.sort = sort;
        filter.sort_desc = desc;
        Ok(filter)
    }

    fn apply_multi_value_refs(
        &self,
        actor: &Member,
        query: &IssueViewQuery,
        filter: &mut IssueFilter,
    ) -> ServiceResult<()> {
        let members = self.members()?;
        let states = self.states()?;
        for raw in &query.status_filters {
            filter.state_ids.push(resolve_view_state(&states, raw)?);
        }
        for raw in &query.priority_filters {
            filter.priorities.push(
                raw.trim()
                    .parse::<IssuePriority>()
                    .map_err(|e| ServiceError::invalid(format!("视图优先级无效：{e}")))?,
            );
        }
        for raw in &query.assignee_filters {
            match raw.trim() {
                "none" | "-" | "unassigned" => {
                    filter.unassigned = true;
                }
                other => filter
                    .assignees
                    .push(resolve_view_member(actor, &members, other)?),
            }
        }
        for raw in &query.creator_filters {
            if !matches!(raw.trim(), "none" | "-" | "") {
                filter
                    .creators
                    .push(resolve_view_member(actor, &members, raw)?);
            }
        }
        let projects = self.projects()?;
        for raw in &query.project_filters {
            if matches!(
                raw.trim().to_ascii_lowercase().as_str(),
                "none" | "-" | "0" | "null"
            ) {
                filter.unprojected = true;
            } else {
                filter.projects.push(resolve_view_project(&projects, raw)?);
            }
        }
        let labels = self.labels()?;
        for raw in &query.label_filters {
            filter
                .label_ids
                .push(resolve_view_label(&labels, raw)?);
        }
        let squads = self.squads()?;
        for raw in &query.squad_filters {
            if matches!(
                raw.trim().to_ascii_lowercase().as_str(),
                "none" | "-" | "0" | "null"
            ) {
                filter.unsquaded = true;
            } else {
                filter.squads.push(resolve_view_squad(&squads, raw)?);
            }
        }
        Ok(())
    }

    fn view_sort(&self, display: &IssueViewDisplay) -> (IssueSort, bool) {
        let field = display
            .sort_by
            .as_deref()
            .unwrap_or("position")
            .trim()
            .to_ascii_lowercase();
        let direction = display.sort_direction.as_deref().unwrap_or("");
        match field.as_str() {
            "board" | "position" | "" => (IssueSort::Board, direction == "desc"),
            "priority" => (IssueSort::Priority, direction == "desc"),
            "due" | "due_date" | "due_at" => (IssueSort::Due, direction == "desc"),
            "created" | "created_at" => (IssueSort::Created, direction == "asc"),
            "updated" | "updated_at" => (IssueSort::Updated, direction == "asc"),
            other if other.starts_with("property:") => {
                let sort = self
                    .resolve_issue_sort(other)
                    .unwrap_or(IssueSort::Board);
                (sort, direction == "desc")
            }
            // 当前不支持的排序字段降级为看板顺序，避免导入的视图打不开。
            _ => (IssueSort::Board, false),
        }
    }
}

fn parse_view_time(raw: Option<&str>, name: &str) -> ServiceResult<Option<i64>> {
    let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if let Ok(ms) = raw.parse::<i64>() {
        return Ok(Some(ms));
    }
    teamai_core::time::parse_date_ms(raw)
        .map(Some)
        .ok_or_else(|| ServiceError::invalid(format!("{name} 日期应为 YYYY-MM-DD：{raw}")))
}

fn resolve_view_state(
    states: &[teamai_core::workflow::WorkflowState],
    raw: &str,
) -> ServiceResult<teamai_core::ids::StateId> {
    let raw = raw.trim();
    if let Ok(id) = raw.parse() {
        if states.iter().any(|state| state.id == id) {
            return Ok(id);
        }
    }
    let category = match raw.to_ascii_lowercase().as_str() {
        "backlog" => Some(StateCategory::Backlog),
        "todo" => Some(StateCategory::Todo),
        "in_progress" | "in-progress" => Some(StateCategory::InProgress),
        "in_review" | "in-review" => Some(StateCategory::InReview),
        "done" => Some(StateCategory::Done),
        "cancelled" | "canceled" => Some(StateCategory::Cancelled),
        _ => None,
    };
    if let Some(category) = category
        && let Some(state) = states.iter().find(|state| state.category == category)
    {
        return Ok(state.id);
    }
    states
        .iter()
        .find(|state| state.name.eq_ignore_ascii_case(raw))
        .map(|state| state.id)
        .ok_or_else(|| ServiceError::invalid(format!("找不到状态列：{raw}")))
}

fn resolve_view_member(
    actor: &Member,
    members: &[Member],
    raw: &str,
) -> ServiceResult<MemberId> {
    let raw = raw.trim();
    if raw.eq_ignore_ascii_case("me") || raw == "我" {
        return Ok(actor.id);
    }
    if let Ok(id) = raw.parse::<MemberId>()
        && members.iter().any(|member| member.id == id)
    {
        return Ok(id);
    }
    members
        .iter()
        .find(|member| {
            member.name.eq_ignore_ascii_case(raw)
                || member
                    .email
                    .as_deref()
                    .is_some_and(|email| email.eq_ignore_ascii_case(raw))
        })
        .map(|member| member.id)
        .ok_or_else(|| ServiceError::invalid(format!("找不到成员：{raw}")))
}

fn resolve_view_project(
    projects: &[teamai_core::project::Project],
    raw: &str,
) -> ServiceResult<ProjectId> {
    let raw = raw.trim();
    if let Ok(id) = raw.parse::<ProjectId>()
        && projects.iter().any(|project| project.id == id)
    {
        return Ok(id);
    }
    projects
        .iter()
        .find(|project| {
            project.key.eq_ignore_ascii_case(raw)
                || project.name.eq_ignore_ascii_case(raw)
                || project.id.to_string() == raw
        })
        .map(|project| project.id)
        .ok_or_else(|| ServiceError::invalid(format!("找不到项目：{raw}")))
}

fn resolve_view_label(
    labels: &[teamai_core::issue::Label],
    raw: &str,
) -> ServiceResult<teamai_core::ids::LabelId> {
    let raw = raw.trim();
    if let Ok(id) = raw.parse()
        && labels.iter().any(|label| label.id == id)
    {
        return Ok(id);
    }
    labels
        .iter()
        .find(|label| label.name.eq_ignore_ascii_case(raw))
        .map(|label| label.id)
        .ok_or_else(|| ServiceError::invalid(format!("找不到标签：{raw}")))
}

fn resolve_view_squad(
    squads: &[teamai_core::org::Squad],
    raw: &str,
) -> ServiceResult<teamai_core::ids::SquadId> {
    let raw = raw.trim();
    if let Ok(id) = raw.parse()
        && squads.iter().any(|squad| squad.id == id)
    {
        return Ok(id);
    }
    squads
        .iter()
        .find(|squad| squad.name.eq_ignore_ascii_case(raw))
        .map(|squad| squad.id)
        .ok_or_else(|| ServiceError::invalid(format!("找不到小队：{raw}")))
}
