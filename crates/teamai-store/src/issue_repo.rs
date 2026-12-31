//! 工作流状态列 / 任务 / 标签 / 关系 / 评论 / 活动流。

use crate::{
    Store, StoreResult, collect, enum_str, opt_one, parse_enum, read_id, read_json, write_json,
};
use rusqlite::params;
use rusqlite::types::Value;
use teamai_core::ids::{
    ActivityId, CommentId, IssueId, IssuePropertyId, LabelId, MemberId, ProjectId, SquadId,
    StateId, WorkspaceId,
};
use teamai_core::issue::{
    Activity, ActivityKind, Comment, Issue, IssuePriority, IssueRelation, Label, RelationKind,
};
use teamai_core::org::MemberKind;
use teamai_core::property::{
    IssueProperty, PropertyFilter, PropertyFilterOp, PropertyFilterValue, PropertyType,
    format_actor_ref,
};
use teamai_core::workflow::{StateCategory, WorkflowState};
use rusqlite::OptionalExtension;

const STATE_COLS: &str = "id,workspace_id,name,category,position,color";
const ISSUE_COLS: &str = "i.id,i.workspace_id,i.project_id,i.number,i.title,i.body,i.state_id,\
i.priority,i.assignee,i.creator,i.parent,i.squad_id,i.position,i.due_at,i.estimate,\
i.created_at,i.updated_at,i.closed_at,i.hidden,i.properties,i.stage";
const LABEL_COLS: &str = "id,workspace_id,name,color";
const COMMENT_COLS: &str = "id,issue_id,author,body,created_at,updated_at";

/// 写任务行（不含标签）。批量事务与单条更新共用同一段 SQL，避免字段漂移。
pub(crate) fn update_issue_row(
    conn: &rusqlite::Connection,
    issue: &Issue,
) -> StoreResult<()> {
    conn.execute(
        "UPDATE issues SET project_id=?2, number=?3, title=?4, body=?5, state_id=?6,
            priority=?7, assignee=?8, parent=?9, squad_id=?10, position=?11, due_at=?12,
            estimate=?13, updated_at=?14, closed_at=?15, hidden=?16, properties=?17,
            stage=?18 WHERE id=?1",
        params![
            issue.id.to_string(),
            issue.project_id.map(|p| p.to_string()),
            issue.number,
            issue.title,
            issue.body,
            issue.state_id.to_string(),
            enum_str(&issue.priority)?,
            issue.assignee.map(|m| m.to_string()),
            issue.parent.map(|i| i.to_string()),
            issue.squad_id.map(|s| s.to_string()),
            issue.position,
            issue.due_at,
            issue.estimate,
            issue.updated_at,
            issue.closed_at,
            crate::b2i(issue.hidden),
            write_json(&issue.properties)?,
            issue.stage,
        ],
    )?;
    Ok(())
}

/// 用给定标签集合替换任务的标签关系。
pub(crate) fn replace_issue_labels(
    conn: &rusqlite::Connection,
    issue_id: IssueId,
    labels: &[LabelId],
) -> StoreResult<()> {
    conn.execute(
        "DELETE FROM issue_labels WHERE issue_id=?1",
        [issue_id.to_string()],
    )?;
    for label in labels {
        conn.execute(
            "INSERT OR IGNORE INTO issue_labels (issue_id,label_id) VALUES (?1,?2)",
            params![issue_id.to_string(), label.to_string()],
        )?;
    }
    Ok(())
}

/// 任务列表排序方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum IssueSort {
    /// 看板默认：状态列顺序、列内位置、编号
    #[default]
    Board,
    /// 优先级从高到低，再按看板顺序
    Priority,
    /// 有截止日期的在前，按日期升序；无截止日期的在后
    Due,
    /// 最近创建在前
    Created,
    /// 最近更新在前
    Updated,
    /// 按某个自定义属性排序；不可排序的类型降级为看板顺序。
    Property(IssuePropertyId),
}

impl IssueSort {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "board" | "default" => Some(Self::Board),
            "priority" => Some(Self::Priority),
            "due" | "due_at" | "due_date" => Some(Self::Due),
            "created" | "created_at" => Some(Self::Created),
            "updated" | "updated_at" => Some(Self::Updated),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Board => "board",
            Self::Priority => "priority",
            Self::Due => "due",
            Self::Created => "created",
            Self::Updated => "updated",
            Self::Property(_) => "property",
        }
    }

    pub fn property_id(&self) -> Option<IssuePropertyId> {
        match self {
            Self::Property(id) => Some(*id),
            _ => None,
        }
    }
}

/// 任务列表过滤条件。空条件 = 全部。
#[derive(Debug, Clone, Default)]
pub struct IssueFilter {
    pub project_id: Option<ProjectId>,
    /// 多个项目取并集（保存视图用）。
    pub projects: Vec<ProjectId>,
    /// 只看没有归属项目的任务。
    pub unprojected: bool,
    pub state_ids: Vec<StateId>,
    pub assignee: Option<MemberId>,
    /// 多个负责人取并集（保存视图用）。
    pub assignees: Vec<MemberId>,
    /// 按创建人过滤
    pub creator: Option<MemberId>,
    /// 多个创建人取并集（保存视图用）。
    pub creators: Vec<MemberId>,
    /// 只看某个父任务下的子任务
    pub parent: Option<IssueId>,
    /// 只看没有父任务的顶层任务。
    pub unparented: bool,
    /// 只看没有负责人的任务（与 `assignee` 互斥，优先于 assignee）。
    pub unassigned: bool,
    /// 只看没有任何标签的任务。
    pub unlabeled: bool,
    pub priority: Option<teamai_core::issue::IssuePriority>,
    /// 多个优先级取并集（保存视图用）。
    pub priorities: Vec<teamai_core::issue::IssuePriority>,
    /// 按标签过滤；多个标签需全部命中
    pub label_ids: Vec<LabelId>,
    pub squad_id: Option<SquadId>,
    /// 多个小队取并集（保存视图用）。
    pub squads: Vec<SquadId>,
    /// 只看没有挂小队的任务。
    pub unsquaded: bool,
    /// 标题或正文包含该子串（大小写不敏感）
    pub search: Option<String>,
    /// 只看未关闭的（Done / Cancelled 之外）
    pub open_only: bool,
    /// 只看已过截止日期且未关闭的任务
    pub overdue: bool,
    /// 只看存在未完成阻塞任务的被阻塞任务
    pub blocked: bool,
    /// 只看与某个成员有关的任务：指派给我、我创建或我评论过。
    pub involved: Option<MemberId>,
    /// 按负责人类型过滤（成员/智能体）；保存视图的 members/agents 范围用。
    pub assignee_kind: Option<MemberKind>,
    /// 只看当前有活跃运行的任务。
    pub running_only: bool,
    /// 只看没有截止日期的任务
    pub no_due: bool,
    /// 只看没有预估点数的任务
    pub no_estimate: bool,
    /// 只看截止日期不早于该时间（毫秒）的任务
    pub due_after: Option<i64>,
    /// 只看截止日期不晚于该时间（毫秒）的任务
    pub due_before: Option<i64>,
    /// 只看创建时间不早于该时间（毫秒）的任务
    pub created_after: Option<i64>,
    /// 只看创建时间不晚于该时间（毫秒）的任务
    pub created_before: Option<i64>,
    /// 只看更新时间不早于该时间（毫秒）的任务
    pub updated_after: Option<i64>,
    /// 只看更新时间不晚于该时间（毫秒）的任务
    pub updated_before: Option<i64>,
    /// 列表排序方式，默认看板顺序
    pub sort: IssueSort,
    /// 反转所选排序的默认方向。
    pub sort_desc: bool,
    /// 自定义属性筛选；同一属性多个备选 OR，不同属性 AND。
    pub property_filters: Vec<PropertyFilter>,
    pub limit: Option<usize>,
    /// 跳过前多少条（配合 limit 分页）
    pub offset: usize,
}

impl Store {
    // ------------------------------------------------------------ 状态列

    pub fn insert_state(&self, s: &WorkflowState) -> StoreResult<()> {
        self.db().execute(
            "INSERT INTO workflow_states (id,workspace_id,name,category,position,color)
             VALUES (?1,?2,?3,?4,?5,?6)",
            params![
                s.id.to_string(),
                s.workspace_id.to_string(),
                s.name,
                enum_str(&s.category)?,
                s.position,
                s.color,
            ],
        )?;
        Ok(())
    }

    pub fn update_state(&self, s: &WorkflowState) -> StoreResult<()> {
        self.db().execute(
            "UPDATE workflow_states SET name=?2, category=?3, position=?4, color=?5 WHERE id=?1",
            params![
                s.id.to_string(),
                s.name,
                enum_str(&s.category)?,
                s.position,
                s.color,
            ],
        )?;
        Ok(())
    }

    pub fn list_states(&self, workspace_id: WorkspaceId) -> StoreResult<Vec<WorkflowState>> {
        let conn = self.db();
        let mut stmt = conn.prepare(&format!(
            "SELECT {STATE_COLS} FROM workflow_states WHERE workspace_id=?1 ORDER BY position"
        ))?;
        let rows = stmt.query_map([workspace_id.to_string()], row_to_state)?;
        collect(rows)
    }

    /// 状态列上还有任务时不允许删，否则任务会失去状态。
    pub fn delete_state(&self, id: StateId) -> StoreResult<bool> {
        let conn = self.db();
        let used: i64 = conn.query_row(
            "SELECT COUNT(*) FROM issues WHERE state_id=?1",
            [id.to_string()],
            |r| r.get(0),
        )?;
        if used > 0 {
            return Ok(false);
        }
        let in_workflow: i64 = conn.query_row(
            "SELECT COUNT(*) FROM project_workflow_states WHERE state_id=?1",
            [id.to_string()],
            |r| r.get(0),
        )?;
        if in_workflow > 0 {
            return Ok(false);
        }
        let n = conn.execute(
            "DELETE FROM workflow_states WHERE id=?1",
            [id.to_string()],
        )?;
        Ok(n > 0)
    }

    // ------------------------------------------------------------ 任务

    /// 插入任务。`number` 为 0 时按「同项目内最大编号 + 1」分配，并回写到传入结构体。
    pub fn insert_issue(&self, issue: &mut Issue) -> StoreResult<()> {
        let conn = self.db();
        if issue.number <= 0 && !issue.hidden {
            issue.number = conn.query_row(
                "SELECT COALESCE(MAX(number),0)+1 FROM issues
                 WHERE workspace_id=?1 AND project_id IS ?2",
                params![
                    issue.workspace_id.to_string(),
                    issue.project_id.map(|p| p.to_string())
                ],
                |r| r.get(0),
            )?;
            issue.position = issue.number as f64;
        }
        conn.execute(
            "INSERT INTO issues
             (id,workspace_id,project_id,number,title,body,state_id,priority,assignee,creator,
              parent,squad_id,position,due_at,estimate,created_at,updated_at,closed_at,hidden,properties,stage)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21)",
            params![
                issue.id.to_string(),
                issue.workspace_id.to_string(),
                issue.project_id.map(|p| p.to_string()),
                issue.number,
                issue.title,
                issue.body,
                issue.state_id.to_string(),
                enum_str(&issue.priority)?,
                issue.assignee.map(|m| m.to_string()),
                issue.creator.map(|m| m.to_string()),
                issue.parent.map(|i| i.to_string()),
                issue.squad_id.map(|s| s.to_string()),
                issue.position,
                issue.due_at,
                issue.estimate,
                issue.created_at,
                issue.updated_at,
                issue.closed_at,
                crate::b2i(issue.hidden),
                write_json(&issue.properties)?,
                issue.stage,
            ],
        )?;
        for label in &issue.labels {
            conn.execute(
                "INSERT OR IGNORE INTO issue_labels (issue_id,label_id) VALUES (?1,?2)",
                params![issue.id.to_string(), label.to_string()],
            )?;
        }
        Ok(())
    }

    pub fn update_issue(&self, issue: &Issue) -> StoreResult<()> {
        let conn = self.db();
        update_issue_row(&conn, issue)
    }

    /// 下一个任务编号：按工作区 + 项目分别递增（未挂项目的任务共享一套编号）。
    pub fn next_issue_number(
        &self,
        workspace_id: WorkspaceId,
        project_id: Option<ProjectId>,
    ) -> StoreResult<i64> {
        let conn = self.db();
        let next = conn.query_row(
            "SELECT COALESCE(MAX(number),0)+1 FROM issues
             WHERE workspace_id=?1 AND project_id IS ?2",
            params![
                workspace_id.to_string(),
                project_id.map(|p| p.to_string())
            ],
            |r| r.get(0),
        )?;
        Ok(next)
    }

    /// 这个任务在当前截止日期下是否已经发过逾期提醒。
    pub fn due_reminder_sent(&self, issue_id: IssueId, due_at: i64) -> StoreResult<bool> {
        let conn = self.db();
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM issue_due_reminders WHERE issue_id=?1 AND due_at=?2",
            params![issue_id.to_string(), due_at],
            |r| r.get(0),
        )?;
        Ok(count > 0)
    }

    pub fn mark_due_reminder(
        &self,
        issue_id: IssueId,
        due_at: i64,
        reminded_at: i64,
    ) -> StoreResult<()> {
        self.db().execute(
            "INSERT INTO issue_due_reminders (issue_id, due_at, reminded_at)
             VALUES (?1,?2,?3)
             ON CONFLICT(issue_id) DO UPDATE SET due_at=excluded.due_at, reminded_at=excluded.reminded_at",
            params![issue_id.to_string(), due_at, reminded_at],
        )?;
        Ok(())
    }

    pub fn get_issue(&self, id: IssueId) -> StoreResult<Option<Issue>> {
        let conn = self.db();
        let mut issue = opt_one(
            &conn,
            &format!("SELECT {ISSUE_COLS} FROM issues i WHERE i.id=?1"),
            [id.to_string()],
            row_to_issue,
        )?;
        // 注意：必须在同一个 guard 内查标签，否则 `self.db()` 会二次加锁自锁死
        if let Some(ref mut i) = issue {
            i.labels = labels_of(&conn, i.id)?;
        }
        Ok(issue)
    }

    pub fn list_issues(
        &self,
        workspace_id: WorkspaceId,
        filter: &IssueFilter,
    ) -> StoreResult<Vec<Issue>> {
        let needs_property_pass =
            !filter.property_filters.is_empty() || matches!(filter.sort, IssueSort::Property(_));
        let mut query_filter = filter.clone();
        if needs_property_pass {
            query_filter.limit = None;
            query_filter.offset = 0;
        }
        let (sql, args) = build_issue_query(workspace_id, &query_filter);
        let conn = self.db();
        let mut out = {
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(rusqlite::params_from_iter(args), row_to_issue)?;
            collect(rows)?
        };
        hydrate_labels(&conn, &mut out)?;
        if needs_property_pass {
            let defs = crate::property_repo::load_properties(&conn, workspace_id, true)?;
            if !filter.property_filters.is_empty() {
                out.retain(|issue| {
                    filter.property_filters.iter().all(|filter| {
                        defs.iter()
                            .find(|d| d.id == filter.property_id)
                            .is_some_and(|def| {
                                property_filter_matches(&conn, issue, def, filter)
                            })
                    })
                });
            }
            if let IssueSort::Property(property_id) = filter.sort
                && let Some(def) = defs.iter().find(|d| d.id == property_id)
                && !def.archived
                && def.property_type.is_sortable()
            {
                sort_issues_by_property(&mut out, def);
                if filter.sort_desc {
                    out.reverse();
                }
            }
            let start = filter.offset.min(out.len());
            let end = match filter.limit {
                Some(limit) => (start + limit).min(out.len()),
                None => out.len(),
            };
            out = out.drain(start..end).collect();
        }
        Ok(out)
    }

    /// 等待认领的任务：处于「排队」列、且没有任何活跃运行。
    ///
    /// `NOT EXISTS` 保证一条任务同时只会被一个 agent 认领——认领的原子性靠这条 SQL，
    /// 不靠上层加锁。是否已经指派给 agent 由上层判断（这里不假设 assignee 的 kind）。
    pub fn claimable_issues(&self, workspace_id: WorkspaceId) -> StoreResult<Vec<Issue>> {
        let conn = self.db();
        let mut stmt = conn.prepare(&format!(
            "SELECT {ISSUE_COLS} FROM issues i
             JOIN workflow_states s ON s.id = i.state_id
             WHERE i.workspace_id=?1 AND s.category='todo'
               AND i.hidden=0
               AND NOT EXISTS (
                 SELECT 1 FROM runs r WHERE r.issue_id = i.id
                   AND r.status IN ('queued','preparing','running','waiting_permission'))
             ORDER BY i.position, i.created_at"
        ))?;
        let rows = stmt.query_map([workspace_id.to_string()], row_to_issue)?;
        let mut out = collect(rows)?;
        hydrate_labels(&conn, &mut out)?;
        Ok(out)
    }

    /// 同条件计数，分页头用。
    pub fn count_issues(&self, workspace_id: WorkspaceId, filter: &IssueFilter) -> StoreResult<i64> {
        if !filter.property_filters.is_empty() {
            let mut all = filter.clone();
            all.limit = None;
            all.offset = 0;
            return Ok(self.list_issues(workspace_id, &all)?.len() as i64);
        }
        let mut sql = String::from(
            "SELECT COUNT(*) FROM issues i
             LEFT JOIN workflow_states s ON s.id = i.state_id
             WHERE i.workspace_id = ? AND i.hidden = 0",
        );
        sql.push_str(&issue_conditions(filter));
        let args = issue_args(workspace_id, filter);
        let conn = self.db();
        Ok(conn.query_row(&sql, rusqlite::params_from_iter(args), |r| r.get(0))?)
    }

    pub fn delete_issue(&self, id: IssueId) -> StoreResult<bool> {
        let n = self
            .db()
            .execute("DELETE FROM issues WHERE id=?1", [id.to_string()])?;
        Ok(n > 0)
    }

    /// 某任务下直接子任务的数量，详情页用。
    pub fn child_issue_count(&self, parent: IssueId) -> StoreResult<i64> {
        let conn = self.db();
        Ok(conn.query_row(
            "SELECT COUNT(*) FROM issues WHERE parent=?1 AND hidden=0",
            [parent.to_string()],
            |r| r.get(0),
        )?)
    }

    /// 某任务下的直接子任务，按看板位置排序。
    pub fn list_child_issues(&self, parent: IssueId) -> StoreResult<Vec<Issue>> {
        let conn = self.db();
        let mut stmt = conn.prepare(&format!(
            "SELECT {ISSUE_COLS} FROM issues i WHERE i.parent=?1 AND i.hidden=0
             ORDER BY CASE WHEN i.stage IS NULL THEN 1 ELSE 0 END, i.stage,
                      i.position, i.created_at, i.id"
        ))?;
        let rows = stmt.query_map([parent.to_string()], row_to_issue)?;
        let mut out = collect(rows)?;
        hydrate_labels(&conn, &mut out)?;
        Ok(out)
    }

    // ------------------------------------------------------------ 标签

    pub fn insert_label(&self, l: &Label) -> StoreResult<()> {
        self.db().execute(
            "INSERT INTO labels (id,workspace_id,name,color) VALUES (?1,?2,?3,?4)",
            params![l.id.to_string(), l.workspace_id.to_string(), l.name, l.color],
        )?;
        Ok(())
    }

    pub fn list_labels(&self, workspace_id: WorkspaceId) -> StoreResult<Vec<Label>> {
        let conn = self.db();
        let mut stmt = conn.prepare(&format!(
            "SELECT {LABEL_COLS} FROM labels WHERE workspace_id=?1 ORDER BY name"
        ))?;
        let rows = stmt.query_map([workspace_id.to_string()], |row| {
            Ok(Label {
                id: read_id(&row.get::<_, String>(0)?, 0)?,
                workspace_id: read_id(&row.get::<_, String>(1)?, 1)?,
                name: row.get(2)?,
                color: row.get(3)?,
            })
        })?;
        collect(rows)
    }

    pub fn update_label(&self, l: &Label) -> StoreResult<()> {
        self.db().execute(
            "UPDATE labels SET name=?2, color=?3 WHERE id=?1",
            params![l.id.to_string(), l.name, l.color],
        )?;
        Ok(())
    }

    pub fn delete_label(&self, id: LabelId) -> StoreResult<bool> {
        let n = self
            .db()
            .execute("DELETE FROM labels WHERE id=?1", [id.to_string()])?;
        Ok(n > 0)
    }

    pub fn list_issue_labels(&self, issue_id: IssueId) -> StoreResult<Vec<LabelId>> {
        let conn = self.db();
        let mut stmt =
            conn.prepare("SELECT label_id FROM issue_labels WHERE issue_id=?1 ORDER BY rowid")?;
        let rows = stmt.query_map([issue_id.to_string()], |row| {
            read_id(&row.get::<_, String>(0)?, 0)
        })?;
        collect(rows)
    }

    pub fn add_issue_label(&self, issue_id: IssueId, label: LabelId) -> StoreResult<()> {
        self.db().execute(
            "INSERT OR IGNORE INTO issue_labels (issue_id,label_id) VALUES (?1,?2)",
            params![issue_id.to_string(), label.to_string()],
        )?;
        Ok(())
    }

    pub fn remove_issue_label(&self, issue_id: IssueId, label: LabelId) -> StoreResult<()> {
        self.db().execute(
            "DELETE FROM issue_labels WHERE issue_id=?1 AND label_id=?2",
            params![issue_id.to_string(), label.to_string()],
        )?;
        Ok(())
    }

    // ------------------------------------------------------------ 关系

    /// 双向写入：正向存一条，反向镜像一条，查询只需单向。
    pub fn add_relation(&self, from: IssueId, to: IssueId, kind: RelationKind) -> StoreResult<()> {
        let conn = self.db();
        conn.execute(
            "INSERT OR IGNORE INTO issue_relations (from_id,to_id,kind) VALUES (?1,?2,?3)",
            params![from.to_string(), to.to_string(), enum_str(&kind)?],
        )?;
        conn.execute(
            "INSERT OR IGNORE INTO issue_relations (from_id,to_id,kind) VALUES (?1,?2,?3)",
            params![to.to_string(), from.to_string(), enum_str(&kind.inverse())?],
        )?;
        Ok(())
    }

    pub fn remove_relation(
        &self,
        from: IssueId,
        to: IssueId,
        kind: RelationKind,
    ) -> StoreResult<()> {
        let conn = self.db();
        conn.execute(
            "DELETE FROM issue_relations WHERE from_id=?1 AND to_id=?2 AND kind=?3",
            params![from.to_string(), to.to_string(), enum_str(&kind)?],
        )?;
        conn.execute(
            "DELETE FROM issue_relations WHERE from_id=?1 AND to_id=?2 AND kind=?3",
            params![to.to_string(), from.to_string(), enum_str(&kind.inverse())?],
        )?;
        Ok(())
    }

    pub fn list_relations(&self, issue_id: IssueId) -> StoreResult<Vec<IssueRelation>> {
        let conn = self.db();
        let mut stmt =
            conn.prepare("SELECT from_id,to_id,kind FROM issue_relations WHERE from_id=?1")?;
        let rows = stmt.query_map([issue_id.to_string()], |row| {
            Ok(IssueRelation {
                from: read_id(&row.get::<_, String>(0)?, 0)?,
                to: read_id(&row.get::<_, String>(1)?, 1)?,
                kind: parse_enum::<RelationKind>(&row.get::<_, String>(2)?, 2)?,
            })
        })?;
        collect(rows)
    }

    /// 被哪些任务阻塞（用于「不能开始」提示）。
    pub fn blockers_of(&self, issue_id: IssueId) -> StoreResult<Vec<IssueId>> {
        let conn = self.db();
        let mut stmt = conn.prepare(
            "SELECT from_id FROM issue_relations WHERE to_id=?1 AND kind='blocks'",
        )?;
        let rows = stmt.query_map([issue_id.to_string()], |row| {
            read_id(&row.get::<_, String>(0)?, 0)
        })?;
        collect(rows)
    }

    // ------------------------------------------------------------ 评论

    pub fn insert_comment(&self, c: &Comment) -> StoreResult<()> {
        self.db().execute(
            "INSERT INTO comments (id,issue_id,author,body,created_at,updated_at)
             VALUES (?1,?2,?3,?4,?5,?6)",
            params![
                c.id.to_string(),
                c.issue_id.to_string(),
                c.author.map(|m| m.to_string()),
                c.body,
                c.created_at,
                c.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn list_comments(&self, issue_id: IssueId, limit: usize) -> StoreResult<Vec<Comment>> {
        let conn = self.db();
        let mut stmt = conn.prepare(&format!(
            "SELECT {COMMENT_COLS} FROM comments WHERE issue_id=?1
             ORDER BY created_at ASC, rowid ASC LIMIT ?2"
        ))?;
        let rows = stmt.query_map(params![issue_id.to_string(), limit as i64], row_to_comment)?;
        collect(rows)
    }

    pub fn delete_comment(&self, id: CommentId) -> StoreResult<bool> {
        let n = self
            .db()
            .execute("DELETE FROM comments WHERE id=?1", [id.to_string()])?;
        Ok(n > 0)
    }

    pub fn update_comment(&self, id: CommentId, body: &str, updated_at: i64) -> StoreResult<bool> {
        let n = self.db().execute(
            "UPDATE comments SET body=?2, updated_at=?3 WHERE id=?1",
            params![id.to_string(), body, updated_at],
        )?;
        Ok(n > 0)
    }

    // ------------------------------------------------------------ 活动流

    pub fn insert_activity(&self, a: &Activity) -> StoreResult<()> {
        self.db().execute(
            "INSERT INTO activities (id,issue_id,actor,at,kind) VALUES (?1,?2,?3,?4,?5)",
            params![
                a.id.to_string(),
                a.issue_id.to_string(),
                a.actor.map(|m| m.to_string()),
                a.at,
                write_json(&a.kind)?,
            ],
        )?;
        Ok(())
    }

    pub fn list_activities(&self, issue_id: IssueId, limit: usize) -> StoreResult<Vec<Activity>> {
        let conn = self.db();
        let mut stmt = conn.prepare(
            "SELECT id,issue_id,actor,at,kind FROM activities WHERE issue_id=?1
             ORDER BY at DESC, rowid DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![issue_id.to_string(), limit as i64], |row| {
            Ok(Activity {
                id: read_id::<ActivityId>(&row.get::<_, String>(0)?, 0)?,
                issue_id: read_id(&row.get::<_, String>(1)?, 1)?,
                actor: crate::read_opt_id(row.get(2)?, 2)?,
                at: row.get(3)?,
                kind: read_json::<ActivityKind>(&row.get::<_, String>(4)?, 4)?,
            })
        })?;
        let mut out = collect(rows)?;
        out.reverse();
        Ok(out)
    }
}

// ------------------------------------------------------------ 查询构造

fn issue_conditions(filter: &IssueFilter) -> String {
    // 内部隐藏任务（1:1 私聊的运行载体）永远不出现在任务列表与搜索里。
    let mut sql = String::from(" AND i.hidden = 0");
    if filter.project_id.is_some() {
        sql.push_str(" AND i.project_id = ?");
    }
    if filter.unprojected {
        sql.push_str(" AND i.project_id IS NULL");
    }
    if !filter.projects.is_empty() {
        let holes = std::iter::repeat_n("?", filter.projects.len())
            .collect::<Vec<_>>()
            .join(",");
        sql.push_str(&format!(" AND i.project_id IN ({holes})"));
    }
    if !filter.state_ids.is_empty() {
        let holes = std::iter::repeat_n("?", filter.state_ids.len())
            .collect::<Vec<_>>()
            .join(",");
        sql.push_str(&format!(" AND i.state_id IN ({holes})"));
    }
    if filter.unassigned {
        sql.push_str(" AND i.assignee IS NULL");
    } else if filter.assignee.is_some() {
        sql.push_str(" AND i.assignee = ?");
    }
    if !filter.assignees.is_empty() {
        let holes = std::iter::repeat_n("?", filter.assignees.len())
            .collect::<Vec<_>>()
            .join(",");
        sql.push_str(&format!(" AND i.assignee IN ({holes})"));
    }
    if filter.creator.is_some() {
        sql.push_str(" AND i.creator = ?");
    }
    if !filter.creators.is_empty() {
        let holes = std::iter::repeat_n("?", filter.creators.len())
            .collect::<Vec<_>>()
            .join(",");
        sql.push_str(&format!(" AND i.creator IN ({holes})"));
    }
    if filter.parent.is_some() {
        sql.push_str(" AND i.parent = ?");
    }
    if filter.unparented {
        sql.push_str(" AND i.parent IS NULL");
    }
    if filter.priority.is_some() {
        sql.push_str(" AND i.priority = ?");
    }
    if !filter.priorities.is_empty() {
        let holes = std::iter::repeat_n("?", filter.priorities.len())
            .collect::<Vec<_>>()
            .join(",");
        sql.push_str(&format!(" AND i.priority IN ({holes})"));
    }
    if filter.unlabeled {
        sql.push_str(
            " AND NOT EXISTS (SELECT 1 FROM issue_labels l WHERE l.issue_id = i.id)",
        );
    }
    for _ in &filter.label_ids {
        sql.push_str(
            " AND EXISTS (SELECT 1 FROM issue_labels l WHERE l.issue_id = i.id AND l.label_id = ?)",
        );
    }
    if filter.squad_id.is_some() {
        sql.push_str(" AND i.squad_id = ?");
    }
    if !filter.squads.is_empty() {
        let holes = std::iter::repeat_n("?", filter.squads.len())
            .collect::<Vec<_>>()
            .join(",");
        sql.push_str(&format!(" AND i.squad_id IN ({holes})"));
    }
    if filter.unsquaded {
        sql.push_str(" AND i.squad_id IS NULL");
    }
    if filter.involved.is_some() {
        sql.push_str(
            " AND (i.assignee = ? OR i.creator = ?
               OR EXISTS (SELECT 1 FROM comments c
                          WHERE c.issue_id = i.id AND c.author = ?))",
        );
    }
    if filter.assignee_kind.is_some() {
        sql.push_str(
            " AND EXISTS (SELECT 1 FROM members m
                          WHERE m.id = i.assignee AND m.kind = ?)",
        );
    }
    if filter.running_only {
        sql.push_str(
            " AND EXISTS (SELECT 1 FROM runs r
                          WHERE r.issue_id = i.id
                            AND r.status IN ('queued','preparing','running','waiting_permission'))",
        );
    }
    if filter.search.is_some() {
        sql.push_str(
            " AND (i.title LIKE ? OR i.body LIKE ? OR ('#' || i.number) LIKE ?
              OR EXISTS (SELECT 1 FROM projects p WHERE p.id = i.project_id
                         AND ((p.key || '-' || i.number) LIKE ? OR p.name LIKE ?))
              OR EXISTS (SELECT 1 FROM issue_labels il
                         JOIN labels lb ON lb.id = il.label_id
                         WHERE il.issue_id = i.id AND lb.name LIKE ?)
              OR EXISTS (SELECT 1 FROM members m
                         WHERE m.id = i.assignee AND m.name LIKE ?)
              OR EXISTS (SELECT 1 FROM squads sq
                         WHERE sq.id = i.squad_id AND sq.name LIKE ?))",
        );
    }
    if filter.overdue {
        sql.push_str(
            " AND i.due_at IS NOT NULL AND i.due_at < ? AND s.category NOT IN ('done','cancelled')",
        );
    }
    if filter.due_after.is_some() {
        sql.push_str(" AND i.due_at IS NOT NULL AND i.due_at >= ?");
    }
    if filter.due_before.is_some() {
        sql.push_str(" AND i.due_at IS NOT NULL AND i.due_at <= ?");
    }
    if filter.created_after.is_some() {
        sql.push_str(" AND i.created_at >= ?");
    }
    if filter.created_before.is_some() {
        sql.push_str(" AND i.created_at <= ?");
    }
    if filter.updated_after.is_some() {
        sql.push_str(" AND i.updated_at >= ?");
    }
    if filter.updated_before.is_some() {
        sql.push_str(" AND i.updated_at <= ?");
    }
    if filter.blocked {
        sql.push_str(
            " AND (EXISTS (SELECT 1 FROM issue_relations rel
                         JOIN issues blocker ON blocker.id = rel.from_id
                         JOIN workflow_states bst ON bst.id = blocker.state_id
                         WHERE rel.to_id = i.id AND rel.kind = 'blocks'
                           AND bst.category NOT IN ('done','cancelled'))"
        );
        sql.push_str(
            " OR (i.parent IS NOT NULL AND i.stage IS NOT NULL AND EXISTS (
                     SELECT 1 FROM issues sib
                     JOIN workflow_states sst ON sst.id = sib.state_id
                     WHERE sib.parent = i.parent AND sib.id != i.id
                       AND sib.hidden = 0 AND sib.stage IS NOT NULL
                       AND sib.stage < i.stage
                       AND sst.category NOT IN ('done','cancelled'))))",
        );
    }
    if filter.no_due {
        sql.push_str(" AND i.due_at IS NULL");
    }
    if filter.no_estimate {
        sql.push_str(" AND i.estimate IS NULL");
    }
    if filter.open_only {
        sql.push_str(" AND s.category NOT IN ('done','cancelled')");
    }
    sql
}

fn issue_args(workspace_id: WorkspaceId, filter: &IssueFilter) -> Vec<Value> {
    let mut args: Vec<Value> = vec![Value::Text(workspace_id.to_string())];
    if let Some(p) = filter.project_id {
        args.push(Value::Text(p.to_string()));
    }
    for p in &filter.projects {
        args.push(Value::Text(p.to_string()));
    }
    for s in &filter.state_ids {
        args.push(Value::Text(s.to_string()));
    }
    if filter.unassigned {
        // 不需要参数
    } else if let Some(a) = filter.assignee {
        args.push(Value::Text(a.to_string()));
    }
    for a in &filter.assignees {
        args.push(Value::Text(a.to_string()));
    }
    if let Some(c) = filter.creator {
        args.push(Value::Text(c.to_string()));
    }
    for c in &filter.creators {
        args.push(Value::Text(c.to_string()));
    }
    if let Some(p) = filter.parent {
        args.push(Value::Text(p.to_string()));
    }
    if let Some(p) = filter.priority {
        args.push(Value::Text(p.as_str().to_string()));
    }
    for p in &filter.priorities {
        args.push(Value::Text(p.as_str().to_string()));
    }
    for label in &filter.label_ids {
        args.push(Value::Text(label.to_string()));
    }
    if let Some(s) = filter.squad_id {
        args.push(Value::Text(s.to_string()));
    }
    for s in &filter.squads {
        args.push(Value::Text(s.to_string()));
    }
    if let Some(m) = filter.involved {
        let raw = m.to_string();
        args.push(Value::Text(raw.clone()));
        args.push(Value::Text(raw.clone()));
        args.push(Value::Text(raw));
    }
    if let Some(kind) = filter.assignee_kind {
        args.push(Value::Text(
            match kind {
                MemberKind::Human => "human",
                MemberKind::Agent => "agent",
            }
            .to_string(),
        ));
    }
    if let Some(q) = &filter.search {
        let like = format!("%{q}%");
        args.push(Value::Text(like.clone()));
        args.push(Value::Text(like.clone()));
        args.push(Value::Text(like.clone()));
        args.push(Value::Text(like.clone()));
        args.push(Value::Text(like.clone()));
        args.push(Value::Text(like.clone()));
        args.push(Value::Text(like.clone()));
        args.push(Value::Text(like));
    }
    if filter.overdue {
        args.push(Value::Integer(teamai_core::time::now_ms()));
    }
    if let Some(ts) = filter.due_after {
        args.push(Value::Integer(ts));
    }
    if let Some(ts) = filter.due_before {
        args.push(Value::Integer(ts));
    }
    if let Some(ts) = filter.created_after {
        args.push(Value::Integer(ts));
    }
    if let Some(ts) = filter.created_before {
        args.push(Value::Integer(ts));
    }
    if let Some(ts) = filter.updated_after {
        args.push(Value::Integer(ts));
    }
    if let Some(ts) = filter.updated_before {
        args.push(Value::Integer(ts));
    }
    args
}

fn build_issue_query(workspace_id: WorkspaceId, filter: &IssueFilter) -> (String, Vec<Value>) {
    let mut sql = format!(
        "SELECT {ISSUE_COLS} FROM issues i
         LEFT JOIN workflow_states s ON s.id = i.state_id
         WHERE i.workspace_id = ?"
    );
    sql.push_str(&issue_conditions(filter));
    let order = match (filter.sort, filter.sort_desc) {
        (IssueSort::Board, false) => {
            "COALESCE(s.position,999), i.position, i.number".to_string()
        }
        (IssueSort::Board, true) => {
            "COALESCE(s.position,999) DESC, i.position DESC, i.number DESC".to_string()
        }
        (IssueSort::Priority, false) => {
            "CASE i.priority WHEN 'urgent' THEN 0 WHEN 'high' THEN 1 WHEN 'medium' THEN 2 WHEN 'low' THEN 3 ELSE 4 END, COALESCE(s.position,999), i.position, i.number"
                .to_string()
        }
        (IssueSort::Priority, true) => {
            "CASE i.priority WHEN 'urgent' THEN 0 WHEN 'high' THEN 1 WHEN 'medium' THEN 2 WHEN 'low' THEN 3 ELSE 4 END DESC, COALESCE(s.position,999), i.position, i.number"
                .to_string()
        }
        (IssueSort::Due, false) => {
            "CASE WHEN i.due_at IS NULL THEN 1 ELSE 0 END, i.due_at, COALESCE(s.position,999), i.number"
                .to_string()
        }
        (IssueSort::Due, true) => {
            "CASE WHEN i.due_at IS NULL THEN 1 ELSE 0 END, i.due_at DESC, COALESCE(s.position,999), i.number"
                .to_string()
        }
        (IssueSort::Created, false) => "i.created_at DESC, i.number DESC".to_string(),
        (IssueSort::Created, true) => "i.created_at ASC, i.number ASC".to_string(),
        (IssueSort::Updated, false) => "i.updated_at DESC, i.number DESC".to_string(),
        (IssueSort::Updated, true) => "i.updated_at ASC, i.number ASC".to_string(),
        // 属性排序在取回后用 Rust 稳定排序，保留看板顺序作同级回退。
        (IssueSort::Property(_), false) => {
            "COALESCE(s.position,999), i.position, i.number".to_string()
        }
        (IssueSort::Property(_), true) => {
            "COALESCE(s.position,999) DESC, i.position DESC, i.number DESC".to_string()
        }
    };
    sql.push_str(" ORDER BY ");
    sql.push_str(&order);
    let mut args = issue_args(workspace_id, filter);
    if filter.limit.is_some() || filter.offset > 0 {
        sql.push_str(" LIMIT ?");
        args.push(Value::Integer(
            filter.limit.map(|l| l as i64).unwrap_or(-1),
        ));
        if filter.offset > 0 {
            sql.push_str(" OFFSET ?");
            args.push(Value::Integer(filter.offset as i64));
        }
    }
    (sql, args)
}

// ------------------------------------------------------------ 自定义属性筛选/排序

fn property_filter_matches(
    conn: &rusqlite::Connection,
    issue: &Issue,
    def: &IssueProperty,
    filter: &PropertyFilter,
) -> bool {
    if filter.alternatives.is_empty() {
        return true;
    }
    let stored = issue.properties.get(&def.id);
    filter.alternatives.iter().any(|alternative| match alternative {
        PropertyFilterValue::None => stored.is_none(),
        PropertyFilterValue::Equals(raw) => {
            property_equals_matches(conn, def, stored, raw)
        }
        PropertyFilterValue::Operator { op, value } => {
            property_operator_matches(def, stored, *op, value)
        }
    })
}

fn array_contains_string(value: &serde_json::Value, expected: &str) -> bool {
    value
        .as_array()
        .is_some_and(|items| items.iter().any(|v| v.as_str() == Some(expected)))
}

fn property_equals_matches(
    conn: &rusqlite::Connection,
    def: &IssueProperty,
    stored: Option<&serde_json::Value>,
    raw: &str,
) -> bool {
    let Some(stored) = stored else {
        return false;
    };
    match def.property_type {
        PropertyType::Select => {
            let expected = def.config.option(raw).map(|o| o.id.as_str()).unwrap_or(raw);
            stored.as_str() == Some(expected)
        }
        PropertyType::MultiSelect => {
            let expected = def.config.option(raw).map(|o| o.id.as_str()).unwrap_or(raw);
            array_contains_string(stored, expected)
        }
        PropertyType::Actor => resolve_actor_ref(conn, def.workspace_id, raw)
            .is_some_and(|reference| stored.as_str() == Some(reference.as_str())),
        PropertyType::MultiActor => resolve_actor_ref(conn, def.workspace_id, raw)
            .is_some_and(|reference| array_contains_string(stored, &reference)),
        PropertyType::Checkbox => raw
            .parse::<bool>()
            .ok()
            .zip(stored.as_bool())
            .is_some_and(|(expected, actual)| expected == actual),
        PropertyType::Number => raw
            .trim()
            .parse::<f64>()
            .ok()
            .zip(stored.as_f64())
            .is_some_and(|(expected, actual)| expected == actual),
        PropertyType::Text => stored.as_str() == Some(raw),
        PropertyType::Date | PropertyType::Url => {
            stored.as_str() == Some(raw.trim())
        }
        PropertyType::MultiText => array_contains_string(stored, raw),
        PropertyType::MultiUrl => array_contains_string(stored, raw.trim()),
    }
}

fn property_operator_matches(
    _def: &IssueProperty,
    stored: Option<&serde_json::Value>,
    op: PropertyFilterOp,
    raw: &str,
) -> bool {
    let Some(stored) = stored else {
        return false;
    };
    match op {
        PropertyFilterOp::Contains => {
            let needle = raw.to_lowercase();
            if let Some(s) = stored.as_str() {
                s.to_lowercase().contains(&needle)
            } else if let Some(items) = stored.as_array() {
                items.iter().filter_map(|v| v.as_str()).any(|s| {
                    s.to_lowercase().contains(&needle)
                })
            } else {
                false
            }
        }
        PropertyFilterOp::Gt
        | PropertyFilterOp::Gte
        | PropertyFilterOp::Lt
        | PropertyFilterOp::Lte => {
            let (Some(left), Ok(right)) = (stored.as_f64(), raw.trim().parse::<f64>()) else {
                return false;
            };
            match op {
                PropertyFilterOp::Gt => left > right,
                PropertyFilterOp::Gte => left >= right,
                PropertyFilterOp::Lt => left < right,
                PropertyFilterOp::Lte => left <= right,
                _ => unreachable!(),
            }
        }
        PropertyFilterOp::Before | PropertyFilterOp::After => {
            let Some(left) = stored.as_str() else {
                return false;
            };
            let right = raw.trim();
            match op {
                PropertyFilterOp::Before => left < right,
                PropertyFilterOp::After => left > right,
                _ => unreachable!(),
            }
        }
    }
}

fn resolve_actor_ref(
    conn: &rusqlite::Connection,
    workspace_id: WorkspaceId,
    raw: &str,
) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let explicit = raw.strip_prefix("member:").map(str::trim).unwrap_or(raw);
    if let Ok(id) = MemberId::parse(explicit) {
        let exists: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM members WHERE id=?1 AND workspace_id=?2 AND kind='human'",
                params![id.to_string(), workspace_id.to_string()],
                |r| r.get(0),
            )
            .ok()?;
        if exists > 0 {
            return Some(format_actor_ref(id));
        }
    }
    let found: Option<String> = conn
        .query_row(
            "SELECT id FROM members WHERE workspace_id=?1
             AND kind='human'
             AND (lower(name)=lower(?2) OR lower(coalesce(email,''))=lower(?2))
             ORDER BY created_at LIMIT 1",
            params![workspace_id.to_string(), raw],
            |r| r.get(0),
        )
        .optional()
        .ok()?;
    found
        .and_then(|s| MemberId::parse(&s).ok())
        .map(format_actor_ref)
}

fn cmp_option<T: PartialOrd>(left: Option<T>, right: Option<T>) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    match (left, right) {
        (Some(a), Some(b)) => a.partial_cmp(&b).unwrap_or(Ordering::Equal),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

fn sort_issues_by_property(issues: &mut [Issue], def: &IssueProperty) {
    match def.property_type {
        PropertyType::Number => issues.sort_by(|a, b| {
            cmp_option(
                a.properties.get(&def.id).and_then(serde_json::Value::as_f64),
                b.properties.get(&def.id).and_then(serde_json::Value::as_f64),
            )
        }),
        PropertyType::Select => issues.sort_by(|a, b| {
            let rank = |issue: &Issue| {
                issue
                    .properties
                    .get(&def.id)
                    .and_then(serde_json::Value::as_str)
                    .and_then(|id| def.config.option_index(id))
            };
            cmp_option(rank(a), rank(b))
        }),
        PropertyType::Date | PropertyType::Text | PropertyType::Url => {
            issues.sort_by(|a, b| {
                cmp_option(
                    a.properties
                        .get(&def.id)
                        .and_then(serde_json::Value::as_str),
                    b.properties
                        .get(&def.id)
                        .and_then(serde_json::Value::as_str),
                )
            })
        }
        _ => {}
    }
}

// ------------------------------------------------------------ 行映射

fn row_to_state(row: &rusqlite::Row<'_>) -> rusqlite::Result<WorkflowState> {
    Ok(WorkflowState {
        id: read_id(&row.get::<_, String>(0)?, 0)?,
        workspace_id: read_id(&row.get::<_, String>(1)?, 1)?,
        name: row.get(2)?,
        category: parse_enum::<StateCategory>(&row.get::<_, String>(3)?, 3)?,
        position: row.get(4)?,
        color: row.get(5)?,
    })
}

fn row_to_issue(row: &rusqlite::Row<'_>) -> rusqlite::Result<Issue> {
    Ok(Issue {
        id: read_id(&row.get::<_, String>(0)?, 0)?,
        workspace_id: read_id(&row.get::<_, String>(1)?, 1)?,
        project_id: crate::read_opt_id(row.get(2)?, 2)?,
        number: row.get(3)?,
        title: row.get(4)?,
        body: row.get(5)?,
        state_id: read_id(&row.get::<_, String>(6)?, 6)?,
        priority: parse_enum::<IssuePriority>(&row.get::<_, String>(7)?, 7)?,
        assignee: crate::read_opt_id(row.get(8)?, 8)?,
        creator: crate::read_opt_id(row.get(9)?, 9)?,
        parent: crate::read_opt_id(row.get(10)?, 10)?,
        labels: Vec::new(),
        squad_id: crate::read_opt_id(row.get(11)?, 11)?,
        position: row.get(12)?,
        due_at: row.get(13)?,
        estimate: row.get(14)?,
        created_at: row.get(15)?,
        updated_at: row.get(16)?,
        closed_at: row.get(17)?,
        hidden: row.get::<_, i64>(18)? != 0,
        properties: read_json::<std::collections::BTreeMap<IssuePropertyId, serde_json::Value>>(
            &row.get::<_, String>(19)?,
            19,
        )?,
        stage: row.get(20)?,
    })
}

fn row_to_comment(row: &rusqlite::Row<'_>) -> rusqlite::Result<Comment> {
    Ok(Comment {
        id: read_id(&row.get::<_, String>(0)?, 0)?,
        issue_id: read_id(&row.get::<_, String>(1)?, 1)?,
        author: crate::read_opt_id(row.get(2)?, 2)?,
        body: row.get(3)?,
        created_at: row.get(4)?,
        updated_at: row.get(5)?,
    })
}

// ------------------------------------------------------------ 标签回填（持锁调用）

/// 查某任务的标签。**必须**传入已持有的连接，不能在里面再 `self.db()`。
fn labels_of(conn: &rusqlite::Connection, issue_id: IssueId) -> rusqlite::Result<Vec<LabelId>> {
    let mut stmt =
        conn.prepare("SELECT label_id FROM issue_labels WHERE issue_id=?1 ORDER BY rowid")?;
    let rows = stmt.query_map([issue_id.to_string()], |row| {
        read_id(&row.get::<_, String>(0)?, 0)
    })?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

/// 一次查询批量回填标签，避免 N+1。
fn hydrate_labels(conn: &rusqlite::Connection, issues: &mut [Issue]) -> rusqlite::Result<()> {
    if issues.is_empty() {
        return Ok(());
    }
    let placeholders = std::iter::repeat_n("?", issues.len())
        .collect::<Vec<_>>()
        .join(",");
    let args: Vec<String> = issues.iter().map(|i| i.id.to_string()).collect();
    let sql = format!(
        "SELECT issue_id,label_id FROM issue_labels WHERE issue_id IN ({placeholders})"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(args), |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut map: std::collections::HashMap<String, Vec<LabelId>> = Default::default();
    for r in rows {
        let (issue, label) = r?;
        let label: LabelId = read_id(&label, 1)?;
        map.entry(issue).or_default().push(label);
    }
    for issue in issues.iter_mut() {
        if let Some(v) = map.get(&issue.id.to_string()) {
            issue.labels = v.clone();
        }
    }
    Ok(())
}
