//! Autopilot：到点自动开任务交给智能体。
//!
//! 三种触发：
//! - `Manual`：只能手动点（UI 上的「立即运行」）；
//! - `Cron`：调度循环每 30 秒扫一次到点的；
//! - `Webhook`：外部系统 POST 触发（由 CLI/未来 API 调 `fire_autopilot`）。
//!
//! 触发后走的是和手动派发完全一样的链路，唯一区别是任务由它自己创建。

use crate::{NewIssue, ServiceError, ServiceResult, Team};
use std::sync::Arc;
use std::time::Duration;
use teamai_core::automation::{Autopilot, AutopilotFire, TriggerKind, parse_cron};
use teamai_core::event::{DomainEvent, EventKind};
use teamai_core::ids::{AutopilotId, IssueId};
use tokio::sync::watch;

impl Team {
    pub fn create_autopilot(&self, mut autopilot: Autopilot) -> ServiceResult<Autopilot> {
        autopilot.workspace_id = self.workspace().id;
        normalize_webhook(&mut autopilot)?;
        autopilot.validate()?;
        if let Some(squad) = autopilot.squad_id {
            let _ = self.squad(squad)?;
        }
        autopilot.next_run_at = next_run(&autopilot, teamai_core::time::now_ms())?;
        self.store().insert_autopilot(&autopilot)?;
        Ok(autopilot)
    }

    pub fn update_autopilot(&self, mut autopilot: Autopilot) -> ServiceResult<Autopilot> {
        normalize_webhook(&mut autopilot)?;
        autopilot.validate()?;
        if let Some(squad) = autopilot.squad_id {
            let _ = self.squad(squad)?;
        }
        autopilot.next_run_at = next_run(&autopilot, teamai_core::time::now_ms())?;
        autopilot.updated_at = teamai_core::time::now_ms();
        self.store().update_autopilot(&autopilot)?;
        Ok(autopilot)
    }

    /// 为 webhook 触发的 Autopilot 生成并保存一个新的 webhook 密钥。
    pub fn rotate_autopilot_secret(&self, id: AutopilotId) -> ServiceResult<Autopilot> {
        let mut autopilot = self
            .store()
            .get_autopilot(id)?
            .ok_or_else(|| ServiceError::not_found("Autopilot", id))?;
        if autopilot.workspace_id != self.workspace().id {
            return Err(ServiceError::not_found("Autopilot", id));
        }
        if autopilot.trigger != TriggerKind::Webhook {
            return Err(ServiceError::invalid("只有 webhook 触发的 Autopilot 才有密钥"));
        }
        autopilot.rotate_webhook_secret();
        autopilot.updated_at = teamai_core::time::now_ms();
        self.store().update_autopilot(&autopilot)?;
        Ok(autopilot)
    }

    pub fn delete_autopilot(&self, id: AutopilotId) -> ServiceResult<()> {
        if !self.store().delete_autopilot(id)? {
            return Err(ServiceError::not_found("Autopilot", id));
        }
        Ok(())
    }

    pub fn autopilot_fires(
        &self,
        id: AutopilotId,
        limit: usize,
    ) -> ServiceResult<Vec<AutopilotFire>> {
        let autopilot = self
            .store()
            .get_autopilot(id)?
            .ok_or_else(|| ServiceError::not_found("Autopilot", id))?;
        if autopilot.workspace_id != self.workspace().id {
            return Err(ServiceError::not_found("Autopilot", id));
        }
        Ok(self.store().list_autopilot_fires(id, limit.clamp(1, 200))?)
    }

    /// 立刻触发一次。返回新建的任务（没有配项目/标题时也会建）。
    pub fn fire_autopilot(self: &Arc<Self>, id: AutopilotId) -> ServiceResult<Option<IssueId>> {
        let mut autopilot = self
            .store()
            .get_autopilot(id)?
            .ok_or_else(|| ServiceError::not_found("Autopilot", id))?;
        if !autopilot.enabled {
            return Err(ServiceError::invalid(format!("{} 已停用", autopilot.name)));
        }

        let now = teamai_core::time::now_ms();
        let mut new = NewIssue::new(autopilot.issue_title()).body(autopilot.prompt.clone());
        new.project_id = autopilot.project_id;
        new.assignee = autopilot.assignee;
        new.squad_id = autopilot.squad_id;
        let issue = self.create_issue(new)?;

        let mut ok = true;
        let mut detail = None;
        if let Some(agent_id) = autopilot.agent_id {
            match self.dispatch(issue.id, agent_id) {
                Ok(run) => detail = Some(format!("已派发给智能体，运行 {run}")),
                Err(e) => {
                    ok = false;
                    detail = Some(format!("派发失败：{e}"));
                }
            }
        }

        self.store().record_autopilot_fire(&AutopilotFire {
            autopilot_id: id,
            issue_id: Some(issue.id),
            at: now,
            ok,
            detail,
        })?;

        autopilot.last_run_at = Some(now);
        autopilot.next_run_at = next_run(&autopilot, now)?;
        autopilot.updated_at = now;
        self.store().update_autopilot(&autopilot)?;

        self.store().publish(
            DomainEvent::new(
                self.workspace().id,
                EventKind::AutopilotFired {
                    autopilot: id,
                    issue: Some(issue.id),
                },
            )
            .with_issue(issue.id),
        )?;
        Ok(Some(issue.id))
    }

    /// 按 webhook 方式触发一次：校验触发类型与每台 Autopilot 的密钥。
    /// 外部系统 POST 进来时用这条路，不需要主令牌。
    pub fn fire_autopilot_webhook(
        self: &Arc<Self>,
        id: AutopilotId,
        secret: &str,
    ) -> ServiceResult<Option<IssueId>> {
        let autopilot = self
            .store()
            .get_autopilot(id)?
            .ok_or_else(|| ServiceError::not_found("Autopilot", id))?;
        if autopilot.trigger != TriggerKind::Webhook {
            return Err(ServiceError::invalid(format!(
                "{} 不是 webhook 触发的 Autopilot",
                autopilot.name
            )));
        }
        let want = autopilot.webhook_secret.as_deref().unwrap_or("");
        if want.is_empty() || !secret_matches(want, secret.trim()) {
            return Err(ServiceError::Forbidden("webhook 密钥无效".into()));
        }
        if !autopilot.enabled {
            return Err(ServiceError::invalid(format!("{} 已停用", autopilot.name)));
        }
        self.fire_autopilot(id)
    }

    /// 调度循环。`stop` 收到 true 或通道关闭时退出。
    ///
    /// 单进程内跑，用轮询而不是精确定时器：cron 精度到分钟，
    /// 每 30 秒扫一次足够，也不怕系统休眠后错过整点。
    pub async fn scheduler_loop(
        self: Arc<Self>,
        interval: Duration,
        mut stop: watch::Receiver<bool>,
    ) {
        let mut ticker = tokio::time::interval(interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = ticker.tick() => {
                    self.tick_scheduler();
                }
                changed = stop.changed() => {
                    if changed.is_err() || *stop.borrow() {
                        break;
                    }
                }
            }
        }
    }

    /// 扫一次调度：先回收失联租约，再让空闲 agent 认领排队任务，最后触发到期 autopilot。
    /// 顺序有意为之——回收把任务退回排队后，同一 tick 就能被认领，不必多等一轮。
    /// 公开出来是为了让测试不依赖时间。
    pub fn tick_scheduler(self: &Arc<Self>) {
        let reclaimed = self.reclaim_stale_runs();
        let claimed = self.claim_ready_issues();
        if reclaimed > 0 || claimed > 0 {
            tracing::info!(reclaimed, claimed, "租约调度完成");
        }

        let now = teamai_core::time::now_ms();
        let due = match self.store().due_autopilots(now) {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(error = %e, "读取到期 Autopilot 失败");
                return;
            }
        };
        for autopilot in due {
            let id = autopilot.id;
            let team = Arc::clone(self);
            // 逐个跑，避免一次触发把并发打满
            if let Err(e) = team.fire_autopilot(id) {
                tracing::warn!(autopilot = %id, error = %e, "Autopilot 触发失败");
            }
        }
    }
}

/// 校验并规范化 webhook 密钥：webhook 触发器必须有一个；留空自动生成。
fn normalize_webhook(autopilot: &mut Autopilot) -> ServiceResult<()> {
    let secret = autopilot
        .webhook_secret
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    if let Some(secret) = &secret {
        if secret.len() < 8 {
            return Err(ServiceError::invalid("webhook 密钥至少 8 个字符"));
        }
    }
    autopilot.webhook_secret = secret;
    if autopilot.trigger == TriggerKind::Webhook && autopilot.webhook_secret.is_none() {
        autopilot.rotate_webhook_secret();
    }
    Ok(())
}

/// 常量时间比较，避免按字节早退泄露密钥前缀。
fn secret_matches(want: &str, got: &str) -> bool {
    let want = want.as_bytes();
    let got = got.as_bytes();
    if want.len() != got.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in want.iter().zip(got) {
        diff |= a ^ b;
    }
    diff == 0
}

/// 算出下一次触发时间。undefined 的配置返回 None 而不是报错，
/// 这样建任务时不会因为 cron 还没填好就存不进去。
fn next_run(autopilot: &Autopilot, now: i64) -> ServiceResult<Option<i64>> {
    match autopilot.trigger {
        TriggerKind::Cron => match autopilot.cron_expr.as_deref() {
            Some(expr) => {
                let cron = parse_cron(expr)?;
                Ok(cron.next_after(now))
            }
            None => Ok(None),
        },
        _ => Ok(None),
    }
}
