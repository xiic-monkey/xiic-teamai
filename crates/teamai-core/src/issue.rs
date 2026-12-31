//! 任务（Issue）、标签、评论、活动流。
//!
//! 任务状态不直接存枚举，而是指向工作区的一条 [`WorkflowState`]；
//! 状态机校验走该列的 `category`，所以列名可以随便改而不破坏规则。

use crate::error::{CoreError, CoreResult};
use crate::exec::ReviewVerdict;
use crate::ids::{
    ActivityId, AutopilotId, BatchId, CommentId, IssueId, IssuePropertyId, LabelId, MemberId,
    ProjectId, ReviewId, RunId, SquadId, StateId, WorkspaceId,
};
use crate::time::now_ms;
use crate::workflow::{StateCategory, WorkflowState};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssuePriority {
    None,
    Low,
    Medium,
    High,
    Urgent,
}

impl Default for IssuePriority {
    fn default() -> Self {
        Self::None
    }
}

impl IssuePriority {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Urgent => "urgent",
        }
    }

    pub const ALL: [IssuePriority; 5] = [
        Self::None,
        Self::Low,
        Self::Medium,
        Self::High,
        Self::Urgent,
    ];

    pub fn label(&self) -> &'static str {
        match self {
            Self::None => "无",
            Self::Low => "低",
            Self::Medium => "中",
            Self::High => "高",
            Self::Urgent => "紧急",
        }
    }

    pub fn mark(&self) -> &'static str {
        match self {
            Self::None => "",
            Self::Low => "▽",
            Self::Medium => "◆",
            Self::High => "▲",
            Self::Urgent => "🔥",
        }
    }

    pub fn next(&self) -> Self {
        match self {
            Self::None => Self::Low,
            Self::Low => Self::Medium,
            Self::Medium => Self::High,
            Self::High => Self::Urgent,
            Self::Urgent => Self::None,
        }
    }
}

impl std::str::FromStr for IssuePriority {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "none" | "无" | "" => Ok(Self::None),
            "low" | "低" => Ok(Self::Low),
            "medium" | "mid" | "中" => Ok(Self::Medium),
            "high" | "高" => Ok(Self::High),
            "urgent" | "紧急" => Ok(Self::Urgent),
            other => Err(format!("未知优先级：{other}（none/low/medium/high/urgent）")),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Issue {
    pub id: IssueId,
    pub workspace_id: WorkspaceId,
    pub project_id: Option<ProjectId>,
    /// 项目内递增编号，用于 `KEY-123` 展示。
    pub number: i64,
    pub title: String,
    pub body: String,
    pub state_id: StateId,
    pub priority: IssuePriority,
    /// 负责人可以是人也可以是 Agent（Member 统一承载）。
    pub assignee: Option<MemberId>,
    pub creator: Option<MemberId>,
    /// 子任务指向父任务。
    pub parent: Option<IssueId>,
    pub labels: Vec<LabelId>,
    /// 指派给小队时，由 leader 再往下派。
    pub squad_id: Option<SquadId>,
    /// 看板排序用的小数，便于在任意两条之间插入。
    pub position: f64,
    pub due_at: Option<i64>,
    pub estimate: Option<i32>,
    pub created_at: i64,
    pub updated_at: i64,
    pub closed_at: Option<i64>,
    /// 内部隐藏任务：用于承载 1:1 私聊的运行，不进入任何任务列表或搜索。
    #[serde(default)]
    pub hidden: bool,
    /// 子任务阶段（1 起）；同一父任务下低阶段是高阶段的隐式前置。
    /// `None` 表示未分组，不作为 barrier；顶层任务上的值无实际作用。
    #[serde(default)]
    pub stage: Option<i32>,
    /// 自定义属性值；键是工作区属性定义编号，值按定义类型校验。
    #[serde(default)]
    pub properties: std::collections::BTreeMap<IssuePropertyId, serde_json::Value>,
}

impl Issue {
    pub fn new(
        workspace_id: WorkspaceId,
        project_id: Option<ProjectId>,
        number: i64,
        title: impl Into<String>,
        state_id: StateId,
    ) -> Self {
        let now = now_ms();
        Self {
            id: IssueId::new(),
            workspace_id,
            project_id,
            number,
            title: title.into(),
            body: String::new(),
            state_id,
            priority: IssuePriority::None,
            assignee: None,
            creator: None,
            parent: None,
            labels: Vec::new(),
            squad_id: None,
            position: number as f64,
            due_at: None,
            estimate: None,
            created_at: now,
            updated_at: now,
            closed_at: None,
            hidden: false,
            stage: None,
            properties: Default::default(),
        }
    }

    /// 状态迁移：`states` 是本工作区的全部列。
    ///
    /// 返回 `(旧列, 新列)`，调用方拿去写活动流。
    pub fn transition(
        &mut self,
        states: &[WorkflowState],
        target: StateId,
    ) -> CoreResult<(WorkflowState, WorkflowState)> {
        let find = |id: StateId| {
            states
                .iter()
                .find(|s| s.id == id)
                .cloned()
                .ok_or_else(|| CoreError::not_found("状态列", id))
        };
        let from = find(self.state_id)?;
        let to = find(target)?;
        from.category.check_transition(to.category)?;

        self.state_id = to.id;
        self.updated_at = now_ms();
        if to.is_closed() {
            self.closed_at = Some(self.updated_at);
        } else {
            self.closed_at = None;
        }
        Ok((from, to))
    }

    /// 直接按 category 迁移到该工作区的第一个匹配列。
    pub fn transition_to_category(
        &mut self,
        states: &[WorkflowState],
        category: StateCategory,
    ) -> CoreResult<(WorkflowState, WorkflowState)> {
        let target = states
            .iter()
            .find(|s| s.category == category)
            .map(|s| s.id)
            .ok_or_else(|| CoreError::invalid(format!("工作区缺少 {category} 状态列")))?;
        self.transition(states, target)
    }

    pub fn validate(&self) -> CoreResult<()> {
        if self.title.trim().is_empty() {
            return Err(CoreError::invalid("任务标题不能为空"));
        }
        if self.title.chars().count() > 200 {
            return Err(CoreError::invalid("任务标题最多 200 个字"));
        }
        if let Some(stage) = self.stage
            && stage < 1
        {
            return Err(CoreError::invalid("任务阶段必须是大于 0 的整数"));
        }
        Ok(())
    }

    /// 看板排序：插到 `after` 之前，取两邻居的中点；没有邻居就顺延。
    pub fn position_between(after: Option<f64>, before: Option<f64>, fallback: f64) -> f64 {
        match (after, before) {
            (Some(a), Some(b)) => (a + b) / 2.0,
            (Some(a), None) => a + 1.0,
            (None, Some(b)) => b - 1.0,
            (None, None) => fallback,
        }
    }
}

/// 阶段选择器默认展示的连续阶段数量。
pub const DEFAULT_STAGES: i32 = 10;
/// 超过这个上限就不再按稀疏阶段号连续展开，避免分配过大数组。
pub const CONTIGUOUS_STAGE_LIMIT: i32 = 100;
/// API/数据库存储的是正整数 int32。
pub const MAX_STAGE: i32 = i32::MAX;

/// 某个父任务下已有兄弟子任务使用的最大阶段号；没有任何已分阶段子任务时为 0。
pub fn max_sibling_stage(children: &[Issue]) -> i32 {
    children
        .iter()
        .filter_map(|child| child.stage)
        .max()
        .unwrap_or(0)
}

/// 生成阶段选择器的候选项：默认 1..10；已有更大的阶段时至少覆盖到 max+1；
/// 稀疏的大阶段号只补当前值、最高值和最高值+1，不展开中间空洞。
pub fn stage_options(current: Option<i32>, max_stage: i32) -> Vec<i32> {
    let current = current.filter(|stage| *stage >= 1);
    let highest = current.unwrap_or(0).max(max_stage.max(0));
    let end = if highest > CONTIGUOUS_STAGE_LIMIT {
        DEFAULT_STAGES
    } else {
        DEFAULT_STAGES.max(highest.saturating_add(1))
    };
    let mut options: Vec<i32> = (1..=end).collect();
    if highest > CONTIGUOUS_STAGE_LIMIT {
        if let Some(stage) = current
            && stage > end
            && stage < highest
        {
            options.push(stage);
        }
        if highest > end {
            options.push(highest);
        }
        if highest < MAX_STAGE {
            options.push(highest + 1);
        }
    }
    options
}

/// 列表视图投影，不带 body / labels，省内存。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IssueSummary {
    pub id: IssueId,
    pub project_id: Option<ProjectId>,
    pub number: i64,
    pub title: String,
    pub state_id: StateId,
    pub priority: IssuePriority,
    pub assignee: Option<MemberId>,
    pub updated_at: i64,
}

impl From<&Issue> for IssueSummary {
    fn from(i: &Issue) -> Self {
        Self {
            id: i.id,
            project_id: i.project_id,
            number: i.number,
            title: i.title.clone(),
            state_id: i.state_id,
            priority: i.priority,
            assignee: i.assignee,
            updated_at: i.updated_at,
        }
    }
}

// ---------------------------------------------------------------- 标签

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Label {
    pub id: LabelId,
    pub workspace_id: WorkspaceId,
    pub name: String,
    pub color: String,
}

impl Label {
    pub fn new(workspace_id: WorkspaceId, name: impl Into<String>, color: impl Into<String>) -> Self {
        Self {
            id: LabelId::new(),
            workspace_id,
            name: name.into(),
            color: color.into(),
        }
    }
}

// ---------------------------------------------------------------- 关系

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelationKind {
    Blocks,
    BlockedBy,
    Relates,
    Duplicates,
}

impl RelationKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Blocks => "blocks",
            Self::BlockedBy => "blocked_by",
            Self::Relates => "relates",
            Self::Duplicates => "duplicates",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Blocks => "阻塞",
            Self::BlockedBy => "被阻塞",
            Self::Relates => "相关",
            Self::Duplicates => "重复",
        }
    }

    /// 反向关系的镜像，写入时两侧都存一条，查询只需单向。
    pub fn inverse(&self) -> Self {
        match self {
            Self::Blocks => Self::BlockedBy,
            Self::BlockedBy => Self::Blocks,
            Self::Relates => Self::Relates,
            Self::Duplicates => Self::Duplicates,
        }
    }
}

impl std::str::FromStr for RelationKind {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "blocks" | "blocking" | "阻塞" => Ok(Self::Blocks),
            "blocked_by" | "blockedby" | "blocked" | "被阻塞" => Ok(Self::BlockedBy),
            "relates" | "relate" | "related" | "相关" => Ok(Self::Relates),
            "duplicates" | "duplicate" | "dups" | "重复" => Ok(Self::Duplicates),
            other => Err(format!(
                "未知任务关系：{other}（blocks/blocked_by/relates/duplicates）"
            )),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IssueRelation {
    pub from: IssueId,
    pub to: IssueId,
    pub kind: RelationKind,
}

// ---------------------------------------------------------------- 评论

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Comment {
    pub id: CommentId,
    pub issue_id: IssueId,
    pub author: Option<MemberId>,
    pub body: String,
    pub created_at: i64,
    pub updated_at: i64,
}

impl Comment {
    pub fn new(issue_id: IssueId, author: Option<MemberId>, body: impl Into<String>) -> Self {
        let now = now_ms();
        Self {
            id: CommentId::new(),
            issue_id,
            author,
            body: body.into(),
            created_at: now,
            updated_at: now,
        }
    }

    /// 找出正文里 `@名字` 提及的成员。返回成员 ID 列表（去重、保序）。
    pub fn mentions(&self, members: &[crate::org::Member]) -> Vec<MemberId> {
        let mut out: Vec<MemberId> = Vec::new();
        for m in members {
            let needle = format!("@{}", m.name);
            if self.body.contains(&needle) && !out.contains(&m.id) {
                out.push(m.id);
            }
        }
        out
    }
}

// ---------------------------------------------------------------- 活动流

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ActivityKind {
    Created,
    StateChanged {
        from: StateId,
        to: StateId,
    },
    Assigned {
        to: Option<MemberId>,
    },
    PriorityChanged {
        to: IssuePriority,
    },
    TitleChanged {
        title: String,
    },
    BodyChanged,
    LabelAdded {
        label: LabelId,
    },
    LabelRemoved {
        label: LabelId,
    },
    Commented {
        comment: CommentId,
    },
    ParentChanged {
        parent: Option<IssueId>,
    },
    /// 挂到小队或移出小队。
    SquadChanged {
        squad: Option<SquadId>,
    },
    /// 换到另一个项目或移出项目（编号会按目标项目重新分配）。
    ProjectChanged {
        project: Option<ProjectId>,
    },
    /// 设置或清除了子任务阶段。
    StageChanged {
        stage: Option<i32>,
    },
    /// 设置或清除了自定义属性值。
    PropertyChanged {
        property: IssuePropertyId,
        name: String,
        cleared: bool,
    },
    RunStarted {
        run: RunId,
    },
    RunFinished {
        run: RunId,
        ok: bool,
    },
    ReviewSubmitted {
        review: ReviewId,
        verdict: ReviewVerdict,
    },
    AutopilotFired {
        autopilot: AutopilotId,
    },
    /// 一次批量编辑（每个受影响任务记一条）。
    BatchEdited {
        batch: BatchId,
        summary: String,
    },
    /// 撤销一次批量编辑。
    BatchUndone {
        batch: BatchId,
    },
}

impl ActivityKind {
    /// 变更摘要里的一段话，UI 与 CLI 共用。
    pub fn summary(&self, state_name: impl Fn(StateId) -> String) -> String {
        match self {
            Self::Created => "创建了任务".into(),
            Self::StateChanged { from, to } => {
                format!("状态 {} → {}", state_name(*from), state_name(*to))
            }
            Self::Assigned { to } => match to {
                Some(_) => "变更了负责人".into(),
                None => "取消了负责人".into(),
            },
            Self::PriorityChanged { to } => format!("优先级改为 {}", to.label()),
            Self::TitleChanged { title } => format!("标题改为「{title}」"),
            Self::BodyChanged => "更新了描述".into(),
            Self::LabelAdded { .. } => "加了标签".into(),
            Self::LabelRemoved { .. } => "移除了标签".into(),
            Self::Commented { .. } => "评论了".into(),
            Self::ParentChanged { .. } => "变更了父任务".into(),
            Self::SquadChanged { squad: Some(_) } => "挂到了小队".into(),
            Self::SquadChanged { squad: None } => "移出了小队".into(),
            Self::ProjectChanged { project: Some(_) } => "变更了项目".into(),
            Self::ProjectChanged { project: None } => "移出了项目".into(),
            Self::StageChanged { stage: Some(stage) } => format!("阶段改为 {stage}"),
            Self::StageChanged { stage: None } => "清除了阶段".into(),
            Self::PropertyChanged { name, cleared, .. } => {
                if *cleared {
                    format!("清除了属性「{name}」")
                } else {
                    format!("更新了属性「{name}」")
                }
            }
            Self::RunStarted { .. } => "开始执行".into(),
            Self::RunFinished { ok, .. } => {
                if *ok {
                    "执行完成".into()
                } else {
                    "执行失败".into()
                }
            }
            Self::ReviewSubmitted { verdict, .. } => match verdict {
                ReviewVerdict::Approved => "通过评审".into(),
                ReviewVerdict::ChangesRequested => "要求修改".into(),
                ReviewVerdict::Commented => "留下评审意见".into(),
            },
            Self::AutopilotFired { .. } => "由自动驾驶创建".into(),
            Self::BatchEdited { summary, .. } => summary.clone(),
            Self::BatchUndone { .. } => "撤销了批量编辑".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Activity {
    pub id: ActivityId,
    pub issue_id: IssueId,
    pub actor: Option<MemberId>,
    pub at: i64,
    pub kind: ActivityKind,
}

impl Activity {
    pub fn new(issue_id: IssueId, actor: Option<MemberId>, kind: ActivityKind) -> Self {
        Self {
            id: ActivityId::new(),
            issue_id,
            actor,
            at: now_ms(),
            kind,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workflow::default_states;

    fn fixture() -> (Issue, Vec<WorkflowState>) {
        let ws = WorkspaceId::new();
        let states = default_states(ws);
        let issue = Issue::new(ws, None, 1, "写文档", states[1].id);
        (issue, states)
    }

    #[test]
    fn transition_updates_closed_at() {
        let (mut issue, states) = fixture();
        let (from, to) = issue
            .transition_to_category(&states, StateCategory::InProgress)
            .unwrap();
        assert_eq!(from.category, StateCategory::Todo);
        assert_eq!(to.category, StateCategory::InProgress);
        assert!(issue.closed_at.is_none());

        issue
            .transition_to_category(&states, StateCategory::Done)
            .unwrap();
        assert!(issue.closed_at.is_some());
    }

    #[test]
    fn reopening_clears_closed_at() {
        let (mut issue, states) = fixture();
        issue
            .transition_to_category(&states, StateCategory::Done)
            .unwrap();
        assert!(issue.closed_at.is_some());
        issue
            .transition_to_category(&states, StateCategory::InProgress)
            .unwrap();
        assert!(issue.closed_at.is_none());
    }

    #[test]
    fn illegal_transition_is_rejected() {
        let (mut issue, states) = fixture();
        // 排队中的任务不能直接跳进「待评审」，必须先执行
        let err = issue
            .transition_to_category(&states, StateCategory::InReview)
            .unwrap_err();
        assert!(matches!(err, CoreError::IllegalTransition { .. }));
    }

    #[test]
    fn unknown_state_id_is_not_found() {
        let (mut issue, states) = fixture();
        let err = issue.transition(&states, StateId::new()).unwrap_err();
        assert!(matches!(err, CoreError::NotFound { .. }));
    }

    #[test]
    fn position_between_midpoints() {
        assert_eq!(Issue::position_between(Some(1.0), Some(2.0), 0.0), 1.5);
        assert_eq!(Issue::position_between(Some(3.0), None, 0.0), 4.0);
        assert_eq!(Issue::position_between(None, Some(3.0), 0.0), 2.0);
        assert_eq!(Issue::position_between(None, None, 7.0), 7.0);
    }

    #[test]
    fn mentions_match_member_names() {
        let ws = WorkspaceId::new();
        let alice = crate::org::Member::human(ws, "alice", None, crate::org::Role::Member);
        let bob = crate::org::Member::human(ws, "bob", None, crate::org::Role::Member);
        let issue_id = IssueId::new();
        let c = Comment::new(issue_id, Some(alice.id), "@bob 这个你来看下");
        let found = c.mentions(&[alice.clone(), bob.clone()]);
        assert_eq!(found, vec![bob.id]);
    }

    #[test]
    fn relation_inverse_is_symmetric() {
        for k in [
            RelationKind::Blocks,
            RelationKind::BlockedBy,
            RelationKind::Relates,
            RelationKind::Duplicates,
        ] {
            assert_eq!(k.inverse().inverse(), k);
        }
    }

    #[test]
    fn stage_validation_rejects_non_positive() {
        let (mut issue, _) = fixture();
        issue.stage = Some(0);
        assert!(issue.validate().is_err());
        issue.stage = Some(-1);
        assert!(issue.validate().is_err());
        issue.stage = Some(1);
        assert!(issue.validate().is_ok());
        issue.stage = None;
        assert!(issue.validate().is_ok());
    }

    #[test]
    fn stage_options_follow_contiguous_and_sparse_rules() {
        let defaults: Vec<i32> = (1..=10).collect();
        assert_eq!(stage_options(None, 0), defaults);
        assert_eq!(stage_options(Some(1), 5), defaults);
        assert_eq!(stage_options(Some(10), 0), (1..=11).collect::<Vec<_>>());
        assert_eq!(stage_options(None, 25), (1..=26).collect::<Vec<_>>());
        assert_eq!(stage_options(None, 100).len(), 101);
        assert_eq!(
            stage_options(None, 101),
            [defaults.clone(), vec![101, 102]].concat()
        );
        assert_eq!(
            stage_options(None, 3_000_001),
            [defaults.clone(), vec![3_000_001, 3_000_002]].concat()
        );
        assert_eq!(
            stage_options(Some(21), 3_000_001),
            [defaults.clone(), vec![21, 3_000_001, 3_000_002]].concat()
        );
        assert_eq!(
            stage_options(None, MAX_STAGE - 1),
            [defaults.clone(), vec![MAX_STAGE - 1, MAX_STAGE]].concat()
        );
        assert_eq!(
            stage_options(Some(MAX_STAGE), MAX_STAGE),
            [defaults, vec![MAX_STAGE]].concat()
        );
    }
}
