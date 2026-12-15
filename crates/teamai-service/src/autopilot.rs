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
        autopilot.validate()?;
        if let Some(squad) = autopilot.squad_id {
            let _ = self.squad(squad)?;
        }
        autopilot.next_run_at = next_run(&autopilot, teamai_core::time::now_ms())?;
        self.store().insert_autopilot(&autopilot)?;
        Ok(autopilot)
    }

    pub fn update_autopilot(&self, mut autopilot: Autopilot) -> ServiceResult<Autopilot> {
        autopilot.validate()?;
        if let Some(squad) = autopilot.squad_id {
            let _ = self.squad(squad)?;
        }
        autopilot.next_run_at = next_run(&autopilot, teamai_core::time::now_ms())?;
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
