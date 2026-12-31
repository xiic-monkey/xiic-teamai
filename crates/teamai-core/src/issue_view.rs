//! 保存的任务视图与布局。
//!
//! 视图的 `query` 是筛选条件，`display` 是布局/分组/排序等展示默认值。
//! 两者都存成 JSON 对象：服务端按当前工作区校验并解释，客户端可以保留
//! 自己认识的字段。这里给出的 [`IssueViewQuery`] / [`IssueViewDisplay`]
//! 是 teamai 当前解释的字段子集。

use crate::error::{CoreError, CoreResult};
use crate::ids::{IssueViewId, MemberId, ProjectId, WorkspaceId};
use crate::time::now_ms;
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub const ISSUE_VIEW_MODES: [&str; 5] = ["list", "board", "table", "gantt", "swimlane"];

fn deserialize_string_list<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    let items = match value {
        Value::String(text) => vec![Value::String(text)],
        Value::Array(items) => items,
        Value::Null => Vec::new(),
        other => {
            return Err(D::Error::custom(format!(
                "筛选值应为字符串或数组，实际为 {other}"
            )));
        }
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        match item {
            Value::String(text) => out.push(text),
            Value::Object(map) => {
                if let Some(Value::String(id)) = map.get("id") {
                    out.push(id.clone());
                } else if let Some(Value::String(name)) = map.get("name") {
                    out.push(name.clone());
                }
            }
            _ => {}
        }
    }
    Ok(out)
}

/// 保存视图的筛选条件。字段名沿用 Multica 的 camelCase。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct IssueViewQuery {
    #[serde(deserialize_with = "deserialize_string_list")]
    pub status_filters: Vec<String>,
    #[serde(deserialize_with = "deserialize_string_list")]
    pub priority_filters: Vec<String>,
    #[serde(deserialize_with = "deserialize_string_list")]
    pub assignee_filters: Vec<String>,
    #[serde(deserialize_with = "deserialize_string_list")]
    pub creator_filters: Vec<String>,
    #[serde(deserialize_with = "deserialize_string_list")]
    pub project_filters: Vec<String>,
    #[serde(deserialize_with = "deserialize_string_list")]
    pub label_filters: Vec<String>,
    #[serde(deserialize_with = "deserialize_string_list")]
    pub squad_filters: Vec<String>,
    pub include_no_assignee: bool,
    pub include_no_project: bool,
    pub unlabeled: bool,
    pub unparented: bool,
    pub unsquaded: bool,
    pub unprojected: bool,
    pub unassigned: bool,
    pub overdue: bool,
    pub blocked: bool,
    pub no_due: bool,
    pub no_estimate: bool,
    pub open_only: bool,
    pub running_only: bool,
    pub search: Option<String>,
    pub property_filters: BTreeMap<String, Value>,
    pub due_after: Option<String>,
    pub due_before: Option<String>,
    pub created_after: Option<String>,
    pub created_before: Option<String>,
    pub updated_after: Option<String>,
    pub updated_before: Option<String>,
}

impl IssueViewQuery {
    pub fn property_filters_value(&self) -> Value {
        Value::Object(
            self.property_filters
                .iter()
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect(),
        )
    }
}

/// 保存视图的展示默认值。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct IssueViewDisplay {
    pub view_mode: Option<String>,
    pub sort_by: Option<String>,
    pub sort_direction: Option<String>,
    pub grouping: Option<String>,
    pub swimlane_grouping: Option<String>,
    pub gantt_zoom: Option<String>,
    pub show_completed: Option<bool>,
    pub show_sub_issues: Option<bool>,
    pub card_properties: Vec<String>,
    pub table_columns: Vec<String>,
}

impl IssueViewDisplay {
    pub fn validate(&self) -> CoreResult<()> {
        if let Some(mode) = &self.view_mode
            && !ISSUE_VIEW_MODES.contains(&mode.as_str())
        {
            return Err(CoreError::invalid(format!(
                "未知视图布局：{mode}（支持 list/board/table/gantt/swimlane）"
            )));
        }
        if let Some(direction) = &self.sort_direction
            && !matches!(direction.as_str(), "asc" | "desc")
        {
            return Err(CoreError::invalid(format!(
                "排序方向只能是 asc 或 desc：{direction}"
            )));
        }
        Ok(())
    }

    pub fn mode_or_default(&self) -> &str {
        self.view_mode.as_deref().unwrap_or("board")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueViewScopeType {
    Workspace,
    My,
    Project,
}

impl IssueViewScopeType {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Workspace => "workspace",
            Self::My => "my",
            Self::Project => "project",
        }
    }
}

impl std::str::FromStr for IssueViewScopeType {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "workspace" => Ok(Self::Workspace),
            "my" => Ok(Self::My),
            "project" => Ok(Self::Project),
            other => Err(format!("未知视图范围：{other}（支持 workspace/my/project）")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueViewVisibility {
    Private,
    Workspace,
}

impl IssueViewVisibility {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Private => "private",
            Self::Workspace => "workspace",
        }
    }
}

impl std::str::FromStr for IssueViewVisibility {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "private" => Ok(Self::Private),
            "workspace" | "shared" => Ok(Self::Workspace),
            other => Err(format!("未知视图可见范围：{other}（支持 private/workspace）")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueViewScopeVariant {
    Assigned,
    Created,
    Involved,
    Any,
    Members,
    Agents,
}

impl IssueViewScopeVariant {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Assigned => "assigned",
            Self::Created => "created",
            Self::Involved => "involved",
            Self::Any => "any",
            Self::Members => "members",
            Self::Agents => "agents",
        }
    }

    pub fn is_my_variant(&self) -> bool {
        matches!(
            self,
            Self::Assigned | Self::Created | Self::Involved | Self::Any
        )
    }
}

impl std::str::FromStr for IssueViewScopeVariant {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "assigned" => Ok(Self::Assigned),
            "created" => Ok(Self::Created),
            "involved" => Ok(Self::Involved),
            "any" => Ok(Self::Any),
            "members" => Ok(Self::Members),
            "agents" => Ok(Self::Agents),
            other => Err(format!(
                "未知视图范围变体：{other}（支持 assigned/created/involved/any/members/agents）"
            )),
        }
    }
}

/// 保存的任务视图。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IssueView {
    pub id: IssueViewId,
    pub workspace_id: WorkspaceId,
    pub owner_id: MemberId,
    pub name: String,
    pub scope_type: IssueViewScopeType,
    pub scope_id: Option<ProjectId>,
    pub scope_variant: Option<IssueViewScopeVariant>,
    pub visibility: IssueViewVisibility,
    pub definition_version: i32,
    pub query: Value,
    pub display: Value,
    pub revision: i64,
    pub created_at: i64,
    pub updated_at: i64,
}

impl IssueView {
    pub fn new(
        workspace_id: WorkspaceId,
        owner_id: MemberId,
        name: impl Into<String>,
        scope_type: IssueViewScopeType,
        scope_id: Option<ProjectId>,
    ) -> Self {
        let now = now_ms();
        Self {
            id: IssueViewId::new(),
            workspace_id,
            owner_id,
            name: name.into(),
            scope_type,
            scope_id,
            scope_variant: None,
            visibility: IssueViewVisibility::Private,
            definition_version: 1,
            query: json!({}),
            display: json!({}),
            revision: 1,
            created_at: now,
            updated_at: now,
        }
    }

    pub fn query_struct(&self) -> CoreResult<IssueViewQuery> {
        serde_json::from_value(self.query.clone())
            .map_err(|e| CoreError::invalid(format!("视图 query 不是合法的筛选对象：{e}")))
    }

    pub fn display_struct(&self) -> CoreResult<IssueViewDisplay> {
        serde_json::from_value(self.display.clone())
            .map_err(|e| CoreError::invalid(format!("视图 display 不是合法的展示对象：{e}")))
    }

    pub fn validate(&self) -> CoreResult<()> {
        let name = self.name.trim();
        if name.is_empty() {
            return Err(CoreError::invalid("视图名称不能为空"));
        }
        if self.name.chars().count() > 80 {
            return Err(CoreError::invalid("视图名称最多 80 个字"));
        }
        if !(1..=1).contains(&self.definition_version) {
            return Err(CoreError::invalid(format!(
                "不支持的视图定义版本：{}（当前为 1）",
                self.definition_version
            )));
        }
        if self.revision < 1 {
            return Err(CoreError::invalid("视图 revision 必须大于 0"));
        }
        if !self.query.is_object() {
            return Err(CoreError::invalid("视图 query 必须是 JSON 对象"));
        }
        if !self.display.is_object() {
            return Err(CoreError::invalid("视图 display 必须是 JSON 对象"));
        }
        match self.scope_type {
            IssueViewScopeType::Project if self.scope_id.is_none() => {
                return Err(CoreError::invalid("项目视图必须指定项目"));
            }
            IssueViewScopeType::Workspace | IssueViewScopeType::My
                if self.scope_id.is_some() =>
            {
                return Err(CoreError::invalid(
                    "只有项目视图可以指定 scope_id",
                ));
            }
            _ => {}
        }
        if self.scope_type == IssueViewScopeType::My
            && self.visibility != IssueViewVisibility::Private
        {
            return Err(CoreError::invalid("我的视图只能私有，不能共享"));
        }
        match (self.scope_type, self.scope_variant) {
            (IssueViewScopeType::My, Some(variant)) if variant.is_my_variant() => {}
            (IssueViewScopeType::My, _) => {
                return Err(CoreError::invalid(
                    "我的视图必须指定 assigned/created/involved/any 之一",
                ));
            }
            (
                IssueViewScopeType::Workspace | IssueViewScopeType::Project,
                Some(IssueViewScopeVariant::Members | IssueViewScopeVariant::Agents),
            ) => {}
            (
                IssueViewScopeType::Workspace | IssueViewScopeType::Project,
                Some(_),
            ) => {
                return Err(CoreError::invalid(
                    "工作区/项目视图的 scope_variant 只能是 members/agents 或留空",
                ));
            }
            _ => {}
        }
        self.query_struct()?;
        self.display_struct()?.validate()?;
        Ok(())
    }
}

/// 不落库的内置视图。它们用固定 id 打开，并像保存视图一样解析 query/display。
#[derive(Debug, Clone)]
pub struct BuiltinIssueView {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub query: Value,
    pub display: Value,
}

impl BuiltinIssueView {
    pub fn query_struct(&self) -> CoreResult<IssueViewQuery> {
        serde_json::from_value(self.query.clone())
            .map_err(|e| CoreError::invalid(format!("内置视图 query 无效：{e}")))
    }

    pub fn display_struct(&self) -> CoreResult<IssueViewDisplay> {
        serde_json::from_value(self.display.clone())
            .map_err(|e| CoreError::invalid(format!("内置视图 display 无效：{e}")))
    }
}

/// 工作区内置视图。`all_issues` 是全局默认，其余各有固定筛选。
pub fn builtin_issue_views() -> Vec<BuiltinIssueView> {
    vec![
        BuiltinIssueView {
            id: "all_issues",
            name: "全部任务",
            description: "工作区内所有任务",
            query: json!({}),
            display: json!({"viewMode": "board"}),
        },
        BuiltinIssueView {
            id: "my_work",
            name: "我的任务",
            description: "指派给我的任务",
            query: json!({"assigneeFilters": ["me"]}),
            display: json!({"viewMode": "board"}),
        },
        BuiltinIssueView {
            id: "working",
            name: "执行中",
            description: "当前有智能体在运行的任务",
            query: json!({"runningOnly": true}),
            display: json!({"viewMode": "list"}),
        },
        BuiltinIssueView {
            id: "overdue",
            name: "逾期",
            description: "已过截止日期且未关闭的任务",
            query: json!({"overdue": true}),
            display: json!({"viewMode": "list", "sortBy": "due_date"}),
        },
        BuiltinIssueView {
            id: "blocked",
            name: "被阻塞",
            description: "存在未完成前置任务或隐式阶段阻塞的任务",
            query: json!({"blocked": true}),
            display: json!({"viewMode": "list"}),
        },
    ]
}

pub fn builtin_issue_view(key: &str) -> Option<BuiltinIssueView> {
    builtin_issue_views()
        .into_iter()
        .find(|view| view.id == key.trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(scope: IssueViewScopeType) -> IssueView {
        let mut view = IssueView::new(
            WorkspaceId::new(),
            MemberId::new(),
            "巡检",
            scope,
            None,
        );
        if scope == IssueViewScopeType::My {
            view.scope_variant = Some(IssueViewScopeVariant::Assigned);
        }
        view
    }

    #[test]
    fn saved_view_validation_enforces_scope_and_name() {
        let mut view = fixture(IssueViewScopeType::Workspace);
        assert!(view.validate().is_ok());
        view.name = " ".into();
        assert!(view.validate().is_err());
        view.name = "x".repeat(81);
        assert!(view.validate().is_err());

        let mut project = fixture(IssueViewScopeType::Project);
        assert!(project.validate().is_err());
        project.scope_id = Some(ProjectId::new());
        assert!(project.validate().is_ok());
        project.scope_variant = Some(IssueViewScopeVariant::Assigned);
        assert!(project.validate().is_err());
        project.scope_variant = Some(IssueViewScopeVariant::Agents);
        assert!(project.validate().is_ok());

        let mut mine = fixture(IssueViewScopeType::My);
        mine.visibility = IssueViewVisibility::Workspace;
        assert!(mine.validate().is_err());
        mine.visibility = IssueViewVisibility::Private;
        mine.scope_variant = None;
        assert!(mine.validate().is_err());
        mine.scope_variant = Some(IssueViewScopeVariant::Involved);
        assert!(mine.validate().is_ok());
    }

    #[test]
    fn display_modes_and_query_aliases_are_understood() {
        let display: IssueViewDisplay =
            serde_json::from_value(json!({"viewMode": "swimlane", "sortDirection": "desc"}))
                .unwrap();
        assert!(display.validate().is_ok());
        assert_eq!(display.mode_or_default(), "swimlane");
        let bad: IssueViewDisplay =
            serde_json::from_value(json!({"viewMode": "calendar"})).unwrap();
        assert!(bad.validate().is_err());

        let query: IssueViewQuery = serde_json::from_value(json!({
            "assigneeFilters": ["me", {"type": "member", "id": "mbr_1"}],
            "statusFilters": "todo",
            "overdue": true,
            "propertyFilters": {"严重程度": ["高"]}
        }))
        .unwrap();
        assert_eq!(query.assignee_filters, vec!["me", "mbr_1"]);
        assert_eq!(query.status_filters, vec!["todo"]);
        assert!(query.overdue);
        assert!(query.property_filters_value()["严重程度"].is_array());
    }

    #[test]
    fn builtin_views_parse_and_have_unique_keys() {
        let views = builtin_issue_views();
        let mut ids = std::collections::HashSet::new();
        for view in &views {
            assert!(ids.insert(view.id));
            assert!(view.query_struct().is_ok(), "{}", view.id);
            assert!(view.display_struct().is_ok(), "{}", view.id);
        }
        assert!(builtin_issue_view("my_work").is_some());
        assert!(builtin_issue_view("missing").is_none());
    }
}
