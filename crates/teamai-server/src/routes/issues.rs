//! 任务：列表、详情、创建、改字段、改列、评论、评审。

use axum::Json;
use axum::Extension;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderName, HeaderValue, StatusCode};
use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};
use teamai_core::exec::{Review, ReviewVerdict, Run};
use teamai_core::ids::{CommentId, IssueId, LabelId, MemberId, ProjectId, SquadId, StateId};
use teamai_core::issue::{Activity, Comment, Issue, IssuePriority};
use teamai_core::workflow::StateCategory;
use teamai_service::NewIssue;
use teamai_store::{IssueFilter, IssueSort};

use crate::error::{ApiError, parse_id};
use crate::auth::CurrentMember;
use crate::routes::{clamp_limit, double_option, flag, non_empty, non_empty_str};
use crate::state::AppState;

// ---------------------------------------------------------------- 列表

#[derive(Debug, Default, Deserialize)]
pub struct IssueQuery {
    /// 项目短码或编号；none 表示只看未归属项目的任务
    pub project: Option<String>,
    /// 状态列编号、名字或类别，逗号分隔可传多个
    pub state: Option<String>,
    /// 成员编号、名字或「我」；none / - 表示只看未指派
    pub assignee: Option<String>,
    /// 创建人编号、名字或「我」
    pub creator: Option<String>,
    /// 父任务编号或 KEY；none 表示只看顶层任务
    pub parent: Option<String>,
    pub priority: Option<String>,
    /// 标签名字或编号
    pub label: Option<String>,
    /// 小队名字或编号；none 表示只看未挂小队
    pub squad: Option<String>,
    /// 标题或正文包含该子串
    pub search: Option<String>,
    /// 1 / true / yes
    pub open_only: Option<String>,
    /// 只看已逾期且未关闭的任务
    pub overdue: Option<String>,
    /// 只看存在未完成阻塞任务的被阻塞任务
    pub blocked: Option<String>,
    /// 只看没有截止日期的任务
    pub no_due: Option<String>,
    /// 只看没有预估点数的任务
    pub no_estimate: Option<String>,
    /// 截止日期下限（YYYY-MM-DD 或毫秒时间戳）
    pub due_after: Option<String>,
    /// 截止日期上限（YYYY-MM-DD 或毫秒时间戳）
    pub due_before: Option<String>,
    /// 创建时间下限（YYYY-MM-DD 或毫秒时间戳）
    pub created_after: Option<String>,
    /// 创建时间上限（YYYY-MM-DD 或毫秒时间戳）
    pub created_before: Option<String>,
    /// 更新时间下限（YYYY-MM-DD 或毫秒时间戳）
    pub updated_after: Option<String>,
    /// 更新时间上限（YYYY-MM-DD 或毫秒时间戳）
    pub updated_before: Option<String>,
    /// 自定义属性筛选，JSON 对象 `{属性: [值...]}`，例如
    /// `{"Severity":["Critical"],"Score":[{"op":"gte","value":"3"}]}`
    pub properties: Option<String>,
    /// 只看没有任何标签的任务
    pub unlabeled: Option<String>,
    /// 排序：board（默认）/ priority / due / created / updated / property:<属性名或编号>
    pub sort: Option<String>,
    pub limit: Option<usize>,
    pub offset: Option<usize>,
}

impl IssueQuery {
    #[cfg(test)]
    fn to_filter(&self) -> Result<IssueFilter, ApiError> {
        self.resolve(None)
    }

    fn resolve(&self, team: Option<&teamai_service::Team>) -> Result<IssueFilter, ApiError> {
        let mut filter = IssueFilter::default();
        if let Some(p) = non_empty(&self.project) {
            let lower = p.to_ascii_lowercase();
            if lower == "none" || lower == "-" || lower == "0" || lower == "null" {
                filter.unprojected = true;
            } else {
                filter.project_id = Some(match team {
                    Some(team) => resolve_project(team, p)?,
                    None => parse_id::<ProjectId>(p, "项目")?,
                });
            }
        }
        if let Some(s) = non_empty(&self.state) {
            for part in s.split(',') {
                let part = part.trim();
                if !part.is_empty() {
                    filter.state_ids.push(match team {
                        Some(team) => resolve_state(team, part)?,
                        None => parse_id::<StateId>(part, "状态列")?,
                    });
                }
            }
        }
        if let Some(a) = non_empty(&self.assignee) {
            if a == "none" || a == "-" || a == "unassigned" {
                filter.unassigned = true;
            } else {
                filter.assignee = Some(match team {
                    Some(team) => resolve_member(team, a)?,
                    None => parse_id::<MemberId>(a, "成员")?,
                });
            }
        }
        if let Some(c) = non_empty(&self.creator) {
            filter.creator = Some(match team {
                Some(team) => resolve_member(team, c)?,
                None => parse_id::<MemberId>(c, "成员")?,
            });
        }
        if let Some(p) = non_empty(&self.parent) {
            let lower = p.to_ascii_lowercase();
            if lower == "none" || lower == "-" || lower == "0" || lower == "null" {
                filter.unparented = true;
            } else {
                filter.parent = Some(match team {
                    Some(team) => resolve_issue(team, p)?,
                    None => parse_id::<IssueId>(p, "父任务")?,
                });
            }
        }
        if let Some(p) = non_empty(&self.priority) {
            filter.priority = Some(
                p.parse::<IssuePriority>()
                    .map_err(|e| ApiError::bad_request(format!("优先级无效：{e}")))?,
            );
        }
        if let Some(l) = non_empty(&self.label) {
            for part in l.split(',').map(str::trim).filter(|p| !p.is_empty()) {
                filter.label_ids.push(match team {
                    Some(team) => resolve_label(team, part)?,
                    None => parse_id::<LabelId>(part, "标签")?,
                });
            }
        }
        if let Some(s) = non_empty(&self.squad) {
            let lower = s.to_ascii_lowercase();
            if lower == "none" || lower == "-" || lower == "0" || lower == "null" {
                filter.unsquaded = true;
            } else {
                filter.squad_id = Some(match team {
                    Some(team) => resolve_squad(team, s)?,
                    None => parse_id::<SquadId>(s, "小队")?,
                });
            }
        }
        filter.search = non_empty(&self.search).map(|s| s.to_string());
        filter.open_only = flag(self.open_only.as_deref());
        filter.overdue = flag(self.overdue.as_deref());
        filter.blocked = flag(self.blocked.as_deref());
        filter.no_due = flag(self.no_due.as_deref());
        filter.no_estimate = flag(self.no_estimate.as_deref());
        filter.due_after = parse_time_bound(self.due_after.as_deref(), "due_after")?;
        filter.due_before = parse_time_bound(self.due_before.as_deref(), "due_before")?;
        filter.created_after =
            parse_time_bound(self.created_after.as_deref(), "created_after")?;
        filter.created_before =
            parse_time_bound(self.created_before.as_deref(), "created_before")?;
        filter.updated_after =
            parse_time_bound(self.updated_after.as_deref(), "updated_after")?;
        filter.updated_before =
            parse_time_bound(self.updated_before.as_deref(), "updated_before")?;
        if let Some(raw) = non_empty(&self.properties) {
            let value: Value = serde_json::from_str(raw).map_err(|e| {
                ApiError::bad_request(format!(
                    "properties 必须是 JSON 对象 {{属性: [值...]}}：{e}"
                ))
            })?;
            let team = team.ok_or_else(|| {
                ApiError::bad_request("解析属性筛选需要工作区上下文")
            })?;
            filter.property_filters = team.property_filters_from_json(&value)?;
        }
        filter.unlabeled = flag(self.unlabeled.as_deref());
        if let Some(raw) = non_empty(&self.sort) {
            filter.sort = match team {
                Some(team) => team.resolve_issue_sort(raw)?,
                None => IssueSort::parse(raw).ok_or_else(|| {
                    ApiError::bad_request(format!(
                        "排序方式无效：{raw}（支持 board/priority/due/created/updated）"
                    ))
                })?,
            };
        }
        filter.limit = self.limit;
        if let Some(offset) = self.offset {
            filter.offset = offset.min(100_000);
        }
        Ok(filter)
    }
}

pub(crate) fn resolve_project(team: &teamai_service::Team, raw: &str) -> Result<ProjectId, ApiError> {
    let projects = team.projects()?;
    if let Ok(id) = raw.parse::<ProjectId>()
        && projects.iter().any(|p| p.id == id)
    {
        return Ok(id);
    }
    projects
        .into_iter()
        .find(|p| {
            p.key.eq_ignore_ascii_case(raw) || p.name == raw || p.id.to_string() == raw
        })
        .map(|p| p.id)
        .ok_or_else(|| ApiError::bad_request(format!("找不到项目：{raw}")))
}

pub(crate) fn resolve_issue(team: &teamai_service::Team, raw: &str) -> Result<IssueId, ApiError> {
    if let Ok(id) = raw.parse::<IssueId>()
        && team.issue(id).is_ok()
    {
        return Ok(id);
    }
    team.issue_by_key(raw)?
        .map(|i| i.id)
        .ok_or_else(|| ApiError::bad_request(format!("找不到任务：{raw}")))
}

fn parse_time_bound(raw: Option<&str>, name: &str) -> Result<Option<i64>, ApiError> {
    let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if let Ok(ms) = raw.parse::<i64>() {
        return Ok(Some(ms));
    }
    teamai_core::time::parse_date_ms(raw)
        .map(Some)
        .ok_or_else(|| ApiError::bad_request(format!("{name} 日期格式应为 YYYY-MM-DD：{raw}")))
}

pub(crate) fn resolve_state(team: &teamai_service::Team, raw: &str) -> Result<StateId, ApiError> {
    let states = team.states()?;
    if let Ok(id) = raw.parse::<StateId>()
        && states.iter().any(|s| s.id == id)
    {
        return Ok(id);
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
    states
        .into_iter()
        .find(|s| {
            s.name == raw
                || s.name.eq_ignore_ascii_case(raw)
                || category.is_some_and(|c| s.category == c)
        })
        .map(|s| s.id)
        .ok_or_else(|| ApiError::bad_request(format!("找不到状态列：{raw}")))
}

pub(crate) fn resolve_member(team: &teamai_service::Team, raw: &str) -> Result<MemberId, ApiError> {
    if raw == "我" || raw.eq_ignore_ascii_case("me") {
        return Ok(team.me().id);
    }
    let members = team.members()?;
    if let Ok(id) = raw.parse::<MemberId>()
        && members.iter().any(|m| m.id == id)
    {
        return Ok(id);
    }
    members
        .into_iter()
        .find(|m| m.name == raw || m.name.eq_ignore_ascii_case(raw))
        .map(|m| m.id)
        .ok_or_else(|| ApiError::bad_request(format!("找不到成员：{raw}")))
}

pub(crate) fn resolve_label(team: &teamai_service::Team, raw: &str) -> Result<LabelId, ApiError> {
    let labels = team.labels()?;
    if let Ok(id) = raw.parse::<LabelId>()
        && labels.iter().any(|l| l.id == id)
    {
        return Ok(id);
    }
    labels
        .into_iter()
        .find(|l| l.name == raw || l.name.eq_ignore_ascii_case(raw))
        .map(|l| l.id)
        .ok_or_else(|| ApiError::bad_request(format!("找不到标签：{raw}")))
}

pub(crate) fn resolve_squad(team: &teamai_service::Team, raw: &str) -> Result<SquadId, ApiError> {
    let squads = team.squads()?;
    if let Ok(id) = raw.parse::<SquadId>()
        && squads.iter().any(|s| s.id == id)
    {
        return Ok(id);
    }
    squads
        .into_iter()
        .find(|s| s.name == raw || s.name.eq_ignore_ascii_case(raw))
        .map(|s| s.id)
        .ok_or_else(|| ApiError::bad_request(format!("找不到小队：{raw}")))
}

pub async fn list(
    State(st): State<AppState>,
    Extension(actor): Extension<CurrentMember>,
    Query(q): Query<IssueQuery>,
) -> Result<([(HeaderName, HeaderValue); 1], Json<Vec<Issue>>), ApiError> {
    let filter = q.resolve(Some(&st.team))?;
    let mut count_filter = filter.clone();
    count_filter.limit = None;
    count_filter.offset = 0;
    let total = st
        .team
        .issues(&count_filter)?
        .into_iter()
        .filter(|i| match i.project_id {
            Some(pid) => st
                .team
                .member_can_access_project(&actor.0, pid, false)
                .unwrap_or(false),
            None => true,
        })
        .count();
    let issues = st
        .team
        .issues(&filter)?
        .into_iter()
        .filter(|i| match i.project_id {
            Some(pid) => st
                .team
                .member_can_access_project(&actor.0, pid, false)
                .unwrap_or(false),
            None => true,
        })
        .collect();
    Ok((
        [(
            HeaderName::from_static("x-total-count"),
            HeaderValue::from_str(&total.to_string())
                .map_err(|e| ApiError::bad_request(format!("总数头无效：{e}")))?,
        )],
        Json(issues),
    ))
}

// ---------------------------------------------------------------- 单条

pub async fn get(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Issue>, ApiError> {
    let id: IssueId = parse_id(&id, "任务")?;
    Ok(Json(st.team.issue(id)?))
}

/// 按 `PROJ-12` 这类短号查。查不到返回 `null` 而不是 404：
/// 客户端（CLI 的 `teamai issue show`）要区分「编号非法」和「没有这条」。
pub async fn by_key(
    State(st): State<AppState>,
    Path(key): Path<String>,
) -> Result<Json<Option<Issue>>, ApiError> {
    Ok(Json(st.team.issue_by_key(&key)?))
}

#[derive(Debug, Deserialize)]
pub struct CreateIssue {
    pub title: String,
    #[serde(default)]
    pub body: String,
    pub project_id: Option<String>,
    pub state_id: Option<String>,
    #[serde(default)]
    pub priority: IssuePriority,
    pub assignee: Option<String>,
    pub parent: Option<String>,
    pub squad_id: Option<String>,
    #[serde(default)]
    pub labels: Vec<String>,
    pub due_at: Option<i64>,
    pub estimate: Option<i32>,
    /// 子任务阶段（1 起）；不传为未分组。
    pub stage: Option<i32>,
}

pub async fn create(
    State(st): State<AppState>,
    Extension(actor): Extension<CurrentMember>,
    Json(req): Json<CreateIssue>,
) -> Result<(StatusCode, Json<Issue>), ApiError> {
    let mut new = NewIssue::new(req.title).body(req.body);
    new.priority = req.priority;
    if let Some(p) = non_empty(&req.project_id) {
        new.project_id = Some(resolve_project(&st.team, p)?);
    }
    if let Some(pid) = new.project_id
        && !st
            .team
            .member_can_access_project(&actor.0, pid, true)?
    {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "没有在该项目下创建任务的权限",
        ));
    }
    if let Some(s) = non_empty(&req.state_id) {
        new.state_id = Some(resolve_state(&st.team, s)?);
    }
    if let Some(a) = non_empty(&req.assignee) {
        new.assignee = if a == "none" || a == "-" || a == "unassigned" {
            None
        } else {
            Some(resolve_member(&st.team, a)?)
        };
    }
    if let Some(p) = non_empty(&req.parent) {
        new.parent = Some(resolve_issue(&st.team, p)?);
    }
    if let Some(s) = non_empty(&req.squad_id) {
        new.squad_id = Some(resolve_squad(&st.team, s)?);
    }
    for raw in &req.labels {
        if let Some(l) = non_empty_str(raw) {
            new.labels.push(resolve_label(&st.team, l)?);
        }
    }
    new.due_at = req.due_at;
    new.estimate = req.estimate;
    new.stage = req.stage;

    let issue = st.team.create_issue(new)?;
    Ok((StatusCode::CREATED, Json(issue)))
}

/// 局部更新。字段缺省 = 不动；显式传 `null` = 清空（assignee / squad_id / due_at / estimate）。
#[derive(Debug, Default, Deserialize)]
pub struct PatchIssue {
    pub title: Option<String>,
    pub body: Option<String>,
    pub priority: Option<IssuePriority>,
    #[serde(default, deserialize_with = "double_option")]
    pub assignee: Option<Option<String>>,
    #[serde(default, deserialize_with = "double_option")]
    pub squad_id: Option<Option<String>>,
    #[serde(default, deserialize_with = "double_option_date")]
    pub due_at: Option<Option<i64>>,
    #[serde(default, deserialize_with = "double_option")]
    pub estimate: Option<Option<i32>>,
    #[serde(default, deserialize_with = "double_option")]
    pub parent: Option<Option<String>>,
    #[serde(default, deserialize_with = "double_option")]
    pub project_id: Option<Option<String>>,
    /// 传正整数设置阶段，传 null / 0 / none 清除，不传则不变。
    #[serde(default, deserialize_with = "double_option_stage")]
    pub stage: Option<Option<i32>>,
}

/// `stage` 接受正整数、数字字符串、null/none 或空字符串（清除）。
pub(crate) fn double_option_stage<'de, D>(deserializer: D) -> Result<Option<Option<i32>>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    match value {
        Value::Null => Ok(Some(None)),
        Value::Number(n) => {
            let n = n
                .as_i64()
                .ok_or_else(|| serde::de::Error::custom("stage 必须是正整数"))?;
            if n < 1 || n > i32::MAX as i64 {
                return Err(serde::de::Error::custom("stage 必须是 1..2147483647 的整数"));
            }
            Ok(Some(Some(n as i32)))
        }
        Value::String(s) => {
            let s = s.trim();
            if s.is_empty() || s == "none" || s == "-" || s == "null" || s == "0" {
                return Ok(Some(None));
            }
            let n: i64 = s
                .parse()
                .map_err(|_| serde::de::Error::custom("stage 必须是正整数"))?;
            if n < 1 || n > i32::MAX as i64 {
                return Err(serde::de::Error::custom("stage 必须是 1..2147483647 的整数"));
            }
            Ok(Some(Some(n as i32)))
        }
        _ => Err(serde::de::Error::custom(
            "stage 必须是正整数、null 或 none",
        )),
    }
}

/// `due_at` 接受毫秒时间戳、`YYYY-MM-DD` 字符串或 `null`（清空）。
fn double_option_date<'de, D>(deserializer: D) -> Result<Option<Option<i64>>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    match value {
        Value::Null => Ok(Some(None)),
        Value::Number(n) => n
            .as_i64()
            .map(|ms| Some(Some(ms)))
            .ok_or_else(|| serde::de::Error::custom("due_at 必须是整数毫秒")),
        Value::String(s) => {
            let s = s.trim();
            if s.is_empty() || s == "none" || s == "-" {
                Ok(Some(None))
            } else {
                teamai_core::time::parse_date_ms(s)
                    .map(|ms| Some(Some(ms)))
                    .ok_or_else(|| serde::de::Error::custom("due_at 日期格式应为 YYYY-MM-DD"))
            }
        }
        _ => Err(serde::de::Error::custom(
            "due_at 必须是毫秒时间戳、YYYY-MM-DD 或 null",
        )),
    }
}

pub async fn patch(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<PatchIssue>,
) -> Result<Json<Issue>, ApiError> {
    let id: IssueId = parse_id(&id, "任务")?;
    let team = &st.team;
    if let Some(title) = req.title {
        team.set_title(id, title)?;
    }
    if let Some(body) = req.body {
        team.set_body(id, body)?;
    }
    if let Some(priority) = req.priority {
        team.set_priority(id, priority)?;
    }
    if let Some(assignee) = req.assignee {
        let assignee = match assignee.as_deref().and_then(non_empty_str) {
            Some(raw) if raw == "none" || raw == "-" || raw == "unassigned" => None,
            Some(raw) => Some(resolve_member(team, raw)?),
            None => None,
        };
        team.assign(id, assignee)?;
    }
    if let Some(squad) = req.squad_id {
        let squad = match squad.as_deref().and_then(non_empty_str) {
            Some(raw) if raw == "none" || raw == "-" => None,
            Some(raw) => Some(resolve_squad(team, raw)?),
            None => None,
        };
        team.assign_squad(id, squad)?;
    }
    if let Some(due) = req.due_at {
        team.set_due(id, due)?;
    }
    if let Some(estimate) = req.estimate {
        team.set_estimate(id, estimate)?;
    }
    if let Some(parent) = req.parent {
        let parent = match parent.as_deref().and_then(non_empty_str) {
            Some(raw) if raw == "none" || raw == "-" || raw == "0" => None,
            Some(raw) => Some(resolve_issue(team, raw)?),
            None => None,
        };
        team.set_parent(id, parent)?;
    }
    if let Some(project) = req.project_id {
        let project = match project.as_deref().and_then(non_empty_str) {
            Some(raw) if raw == "none" || raw == "-" || raw == "0" => None,
            Some(raw) => Some(resolve_project(team, raw)?),
            None => None,
        };
        team.set_project(id, project)?;
    }
    if let Some(stage) = req.stage {
        team.set_stage(id, stage)?;
    }
    Ok(Json(team.issue(id)?))
}

pub async fn subtasks(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Vec<Issue>>, ApiError> {
    let id: IssueId = parse_id(&id, "任务")?;
    Ok(Json(st.team.issue_children(id)?))
}

pub async fn delete(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let id: IssueId = parse_id(&id, "任务")?;
    st.team.delete_issue(id)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Default, Deserialize)]
pub struct CloneIssueBody {
    pub title: Option<String>,
}

/// 复制一个任务（内容照抄，新任务回到排队列）。
pub async fn clone_issue(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<CloneIssueBody>,
) -> Result<(StatusCode, Json<Issue>), ApiError> {
    let id: IssueId = parse_id(&id, "任务")?;
    let issue = st.team.clone_issue(id, req.title.as_deref())?;
    Ok((StatusCode::CREATED, Json(issue)))
}

#[derive(Debug, Deserialize)]
pub struct MoveReq {
    pub state_id: Option<String>,
    pub category: Option<StateCategory>,
}

pub async fn move_to(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<MoveReq>,
) -> Result<Json<Issue>, ApiError> {
    let id: IssueId = parse_id(&id, "任务")?;
    if let Some(raw) = non_empty(&req.state_id) {
        let target: StateId = resolve_state(&st.team, raw)?;
        return Ok(Json(st.team.move_issue(id, target)?));
    }
    if let Some(category) = req.category {
        return Ok(Json(st.team.move_issue_to(id, category)?));
    }
    Err(ApiError::bad_request("需要 state_id 或 category 之一"))
}

// ---------------------------------------------------------------- 评论

#[derive(Debug, Default, Deserialize)]
pub struct CommentQuery {
    pub limit: Option<usize>,
}

pub async fn comments(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<CommentQuery>,
) -> Result<Json<Vec<Comment>>, ApiError> {
    let id: IssueId = parse_id(&id, "任务")?;
    let limit = clamp_limit(q.limit, 100, 1000);
    Ok(Json(st.team.comments(id, limit)?))
}

#[derive(Debug, Deserialize)]
pub struct NewComment {
    pub body: String,
}

/// 发评论。`@智能体` 会立刻接力派活——与 CLI、MCP 两个入口的行为一致，
/// 否则「评论即协议」在服务端就不成立了。
pub async fn add_comment(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<NewComment>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let id: IssueId = parse_id(&id, "任务")?;
    let comment = st.team.comment(id, req.body)?;
    let report = st.team.relay_mentions_report(id, &comment)?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "comment": comment,
            "relayed_to": report.dispatched,
            "queued_to": report.queued,
        })),
    ))
}

pub async fn delete_comment(
    State(st): State<AppState>,
    Path((id, comment)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    let id: IssueId = parse_id(&id, "任务")?;
    let comment: CommentId = parse_id(&comment, "评论")?;
    st.team.delete_comment(id, comment)?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn update_comment(
    State(st): State<AppState>,
    Path((id, comment)): Path<(String, String)>,
    Json(req): Json<NewComment>,
) -> Result<Json<Comment>, ApiError> {
    let id: IssueId = parse_id(&id, "任务")?;
    let comment: CommentId = parse_id(&comment, "评论")?;
    let updated = st.team.update_comment(id, comment, req.body)?;
    Ok(Json(updated))
}

// ---------------------------------------------------------------- 运行与评审

pub async fn runs(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<CommentQuery>,
) -> Result<Json<Vec<Run>>, ApiError> {
    let id: IssueId = parse_id(&id, "任务")?;
    let limit = clamp_limit(q.limit, 20, 200);
    Ok(Json(st.team.runs(id, limit)?))
}

/// 任务的动态流水。CLI 的 `issue show` 会打印，远程模式下也得有同样的东西。
pub async fn activities(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<CommentQuery>,
) -> Result<Json<Vec<Activity>>, ApiError> {
    let id: IssueId = parse_id(&id, "任务")?;
    let limit = clamp_limit(q.limit, 20, 200);
    Ok(Json(st.team.store().list_activities(id, limit)?))
}

pub async fn reviews(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Vec<Review>>, ApiError> {
    let id: IssueId = parse_id(&id, "任务")?;
    Ok(Json(st.team.reviews(id)?))
}

#[derive(Debug, Deserialize)]
pub struct NewReview {
    pub verdict: ReviewVerdict,
    #[serde(default)]
    pub body: String,
}

pub async fn review(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<NewReview>,
) -> Result<(StatusCode, Json<Review>), ApiError> {
    let id: IssueId = parse_id(&id, "任务")?;
    let review = st.team.submit_review(id, req.verdict, req.body)?;
    Ok((StatusCode::CREATED, Json(review)))
}

// ---------------------------------------------------------------- 小工具

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_parses_comma_separated_states() {
        let id1 = StateId::new();
        let id2 = StateId::new();
        let q = IssueQuery {
            state: Some(format!("{},{}", id1, id2)),
            open_only: Some("1".into()),
            ..Default::default()
        };
        let f = q.to_filter().unwrap();
        assert_eq!(f.state_ids, vec![id1, id2]);
        assert!(f.open_only);
    }

    #[test]
    fn bad_project_id_is_a_400() {
        let q = IssueQuery {
            project: Some("not-an-id".into()),
            ..Default::default()
        };
        assert!(q.to_filter().is_err());
    }

    #[test]
    fn blank_filters_are_ignored() {
        let q = IssueQuery {
            search: Some("   ".into()),
            project: Some("".into()),
            ..Default::default()
        };
        let f = q.to_filter().unwrap();
        assert!(f.search.is_none());
        assert!(f.project_id.is_none());
    }

    #[test]
    fn double_option_distinguishes_absent_and_null() {
        #[derive(Deserialize)]
        struct T {
            #[serde(default, deserialize_with = "double_option")]
            v: Option<Option<i32>>,
        }
        let absent: T = serde_json::from_str("{}").unwrap();
        assert!(absent.v.is_none());
        let null: T = serde_json::from_str(r#"{"v":null}"#).unwrap();
        assert_eq!(null.v, Some(None));
        let value: T = serde_json::from_str(r#"{"v":7}"#).unwrap();
        assert_eq!(value.v, Some(Some(7)));
    }
}
