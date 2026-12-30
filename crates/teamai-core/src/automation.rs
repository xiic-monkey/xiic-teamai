//! 自动化与会话：Autopilot（定时 / webhook 巡检）与 Chat。

use crate::error::{CoreError, CoreResult};
use crate::ids::{
    AgentId, AutopilotId, ChatMessageId, ChatThreadId, IssueId, MemberId, ProjectId, SquadId,
    WorkspaceId,
};
use crate::time::now_ms;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriggerKind {
    /// 只能手动点
    Manual,
    /// cron 表达式
    Cron,
    /// 外部系统 POST 触发
    Webhook,
}

impl TriggerKind {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Manual => "手动",
            Self::Cron => "定时",
            Self::Webhook => "Webhook",
        }
    }
}

/// Autopilot = 一条带触发器的固定提示词，到点就自动开任务交给 Agent 跑。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Autopilot {
    pub id: AutopilotId,
    pub workspace_id: WorkspaceId,
    pub project_id: Option<ProjectId>,
    pub name: String,
    pub prompt: String,
    pub trigger: TriggerKind,
    /// 5 段 cron（分 时 日 月 周），本地时区。
    pub cron_expr: Option<String>,
    /// webhook 校验用，不放数据库也能跑，但放了便于轮换。
    pub webhook_secret: Option<String>,
    pub agent_id: Option<AgentId>,
    pub assignee: Option<MemberId>,
    /// 触发出来的任务挂给哪个小队；没指定负责人时由队长接活。
    #[serde(default)]
    pub squad_id: Option<SquadId>,
    pub enabled: bool,
    pub last_run_at: Option<i64>,
    pub next_run_at: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl Autopilot {
    pub fn new(workspace_id: WorkspaceId, name: impl Into<String>, prompt: impl Into<String>) -> Self {
        let now = now_ms();
        Self {
            id: AutopilotId::new(),
            workspace_id,
            project_id: None,
            name: name.into(),
            prompt: prompt.into(),
            trigger: TriggerKind::Manual,
            cron_expr: None,
            webhook_secret: None,
            agent_id: None,
            assignee: None,
            squad_id: None,
            enabled: true,
            last_run_at: None,
            next_run_at: None,
            created_at: now,
            updated_at: now,
        }
    }

    pub fn validate(&self) -> CoreResult<()> {
        if self.name.trim().is_empty() {
            return Err(CoreError::invalid("Autopilot 名称不能为空"));
        }
        if self.prompt.trim().is_empty() {
            return Err(CoreError::invalid("Autopilot 提示词不能为空"));
        }
        if self.trigger == TriggerKind::Cron {
            let expr = self
                .cron_expr
                .as_deref()
                .ok_or_else(|| CoreError::invalid("定时触发必须填 cron 表达式"))?;
            parse_cron(expr)?;
        }
        Ok(())
    }

    /// 生成并保存一个新的 webhook 密钥。返回明文供配置/展示。
    pub fn rotate_webhook_secret(&mut self) -> String {
        let secret = format!("whsec_{}", uuid::Uuid::new_v4().simple());
        self.webhook_secret = Some(secret.clone());
        secret
    }

    /// 这次触发生成的任务标题。
    pub fn issue_title(&self) -> String {
        format!("{} · {}", self.name, crate::time::format_datetime(now_ms()))
    }
}

/// 一次触发记录。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutopilotFire {
    pub autopilot_id: AutopilotId,
    pub issue_id: Option<IssueId>,
    pub at: i64,
    pub ok: bool,
    pub detail: Option<String>,
}

// ---------------------------------------------------------------- cron

/// 5 段 cron：分 时 日 月 周。支持 `*`、数字、`a,b`、`a-b`、`*/n`、`a-b/n`。
///
/// 没有字典序依赖，纯手写解析，够覆盖定时巡检场景。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CronExpr {
    pub minutes: Vec<u32>,
    pub hours: Vec<u32>,
    pub days: Vec<u32>,
    pub months: Vec<u32>,
    pub weekdays: Vec<u32>,
}

impl CronExpr {
    /// 下一次触发时间（毫秒，按本机时区 UTC+8 计算）。
    pub fn next_after(&self, from_ms: i64) -> Option<i64> {
        // 粗粒度：从下一分钟开始逐分钟推进，最多推 366 天。
        let start = from_ms.div_euclid(60_000) * 60_000 + 60_000;
        let mut t = start;
        for _ in 0..(366 * 24 * 60) {
            if self.matches(t) {
                return Some(t);
            }
            t += 60_000;
        }
        None
    }

    fn matches(&self, ms: i64) -> bool {
        let shifted = ms + 8 * 3_600_000;
        let days = shifted.div_euclid(86_400_000);
        let rest = shifted.rem_euclid(86_400_000);
        let minute = ((rest % 3_600_000) / 60_000) as u32;
        let hour = (rest / 3_600_000) as u32;
        let (_, month, day) = crate::time::ymd(shifted);
        // 1970-01-01 是周四
        let weekday = ((days % 7 + 7 + 4) % 7) as u32;

        self.minutes.contains(&minute)
            && self.hours.contains(&hour)
            && self.days.contains(&day)
            && self.months.contains(&month)
            && (self.weekdays.contains(&weekday) || self.weekdays.len() == 7)
    }
}

pub fn parse_cron(expr: &str) -> CoreResult<CronExpr> {
    let parts: Vec<&str> = expr.split_whitespace().collect();
    if parts.len() != 5 {
        return Err(CoreError::invalid("cron 表达式必须是 5 段"));
    }
    Ok(CronExpr {
        minutes: parse_field(parts[0], 0, 59)?,
        hours: parse_field(parts[1], 0, 23)?,
        days: parse_field(parts[2], 1, 31)?,
        months: parse_field(parts[3], 1, 12)?,
        weekdays: parse_field(parts[4], 0, 6)?,
    })
}

fn parse_field(field: &str, min: u32, max: u32) -> CoreResult<Vec<u32>> {
    let mut out = Vec::new();
    for piece in field.split(',') {
        let (range, step) = match piece.split_once('/') {
            Some((r, s)) => (
                r,
                s.parse::<u32>()
                    .map_err(|_| CoreError::invalid(format!("cron 步长非法: {piece}")))?,
            ),
            None => (piece, 1),
        };
        if step == 0 {
            return Err(CoreError::invalid("cron 步长不能为 0"));
        }
        let (lo, hi) = if range == "*" {
            (min, max)
        } else if let Some((a, b)) = range.split_once('-') {
            (
                a.parse::<u32>()
                    .map_err(|_| CoreError::invalid(format!("cron 数值非法: {range}")))?,
                b.parse::<u32>()
                    .map_err(|_| CoreError::invalid(format!("cron 数值非法: {range}")))?,
            )
        } else {
            let v = range
                .parse::<u32>()
                .map_err(|_| CoreError::invalid(format!("cron 数值非法: {range}")))?;
            (v, v)
        };
        if lo < min || hi > max || lo > hi {
            return Err(CoreError::invalid(format!(
                "cron 取值超出范围 {min}-{max}: {range}"
            )));
        }
        let mut v = lo;
        while v <= hi {
            if !out.contains(&v) {
                out.push(v);
            }
            v += step;
        }
    }
    out.sort_unstable();
    Ok(out)
}

// ---------------------------------------------------------------- 会话

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatThread {
    pub id: ChatThreadId,
    pub workspace_id: WorkspaceId,
    pub title: String,
    pub participants: Vec<MemberId>,
    /// 1:1 私聊的拥有者。`None` 表示工作区共享会话，所有人都能看。
    #[serde(default)]
    pub owner: Option<MemberId>,
    /// 1:1 私聊的对端智能体。设置后这条会话就是「私聊」，消息会直接触发回复。
    #[serde(default)]
    pub agent_id: Option<AgentId>,
    /// 私聊内部用来复用运行链路的隐藏任务，不进入任务列表。
    #[serde(default)]
    pub issue_id: Option<IssueId>,
    /// 会话默认使用的项目上下文。
    #[serde(default)]
    pub project_id: Option<ProjectId>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl ChatThread {
    pub fn new(workspace_id: WorkspaceId, title: impl Into<String>) -> Self {
        let now = now_ms();
        Self {
            id: ChatThreadId::new(),
            workspace_id,
            title: title.into(),
            participants: Vec::new(),
            owner: None,
            agent_id: None,
            issue_id: None,
            project_id: None,
            created_at: now,
            updated_at: now,
        }
    }

    /// 是否是仅创建者可见的 1:1 私聊。
    pub fn is_direct(&self) -> bool {
        self.agent_id.is_some()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub id: ChatMessageId,
    pub thread_id: ChatThreadId,
    pub author: Option<MemberId>,
    pub body: String,
    pub created_at: i64,
}

impl ChatMessage {
    pub fn new(thread_id: ChatThreadId, author: Option<MemberId>, body: impl Into<String>) -> Self {
        Self {
            id: ChatMessageId::new(),
            thread_id,
            author,
            body: body.into(),
            created_at: now_ms(),
        }
    }

    /// 消息里 `@` 到的成员，按成员表顺序返回。
    ///
    /// 与评论同一套规则：名字完全匹配、不区分顺序、同一个人只算一次。
    pub fn mentions(&self, members: &[crate::org::Member]) -> Vec<MemberId> {
        let mut out: Vec<MemberId> = Vec::new();
        for m in members {
            if self.body.contains(&format!("@{}", m.name)) && !out.contains(&m.id) {
                out.push(m.id);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cron_minutes_and_hours() {
        let c = parse_cron("30 9 * * *").unwrap();
        assert_eq!(c.minutes, vec![30]);
        assert_eq!(c.hours, vec![9]);
    }

    #[test]
    fn cron_step_and_list() {
        let c = parse_cron("*/15 0,12 * * *").unwrap();
        assert_eq!(c.minutes, vec![0, 15, 30, 45]);
        assert_eq!(c.hours, vec![0, 12]);
    }

    #[test]
    fn cron_rejects_wrong_segment_count() {
        assert!(parse_cron("* * * *").is_err());
    }

    #[test]
    fn cron_rejects_out_of_range() {
        assert!(parse_cron("60 * * * *").is_err());
        assert!(parse_cron("* 24 * * *").is_err());
    }

    #[test]
    fn cron_next_after_advances_at_least_one_minute() {
        let c = parse_cron("0 0 * * *").unwrap();
        let now = 1_700_000_000_000;
        let next = c.next_after(now).unwrap();
        assert!(next > now);
    }

    #[test]
    fn cron_next_after_finds_next_morning_for_current_time() {
        let c = parse_cron("0 9 * * *").unwrap();
        let now = now_ms();
        let next = c.next_after(now).expect("通配日/月的每天早上 9 点应能算出下次时间");
        assert!(next > now);
    }

    #[test]
    fn autopilot_requires_cron_expr_when_cron_trigger() {
        let mut a = Autopilot::new(WorkspaceId::new(), "巡检", "看看有没有坏掉的构建");
        a.trigger = TriggerKind::Cron;
        assert!(a.validate().is_err());
        a.cron_expr = Some("0 * * * *".into());
        assert!(a.validate().is_ok());
    }
}
