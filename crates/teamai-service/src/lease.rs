//! 租约：自动认领 + 心跳超时回收。
//!
//! Multica 的核心机制之一：agent 周期性发心跳声明「我还在干这件活」；
//! 心跳断了（进程崩了、机器睡了），租约过期，任务退回待办被重新认领。
//! 这样任务不会因为某个 agent 失联就永远卡在「执行中」。
//!
//! 两条规则：
//! - 认领：只认「排队中、无活跃运行、且指派给 agent 成员」的任务。
//!   指派给人的任务不碰——那是人要自己做的，agent 不抢。
//! - 回收：活跃运行心跳超过 `lease_ttl` 没更新，判失联，运行标失败、
//!   agent 复位、任务退回排队等下一次认领。

use crate::Team;
use std::sync::Arc;
use teamai_core::agent::AgentStatus;
use teamai_core::event::{DomainEvent, EventKind};
use teamai_core::exec::RunStatus;
use teamai_core::ids::IssueId;
use teamai_core::issue::Issue;
use teamai_core::org::Member;
use teamai_core::workflow::StateCategory;

impl Team {
    /// 扫一遍超时租约并回收。返回回收了几条运行。
    pub fn reclaim_stale_runs(self: &Arc<Self>) -> usize {
        let now = teamai_core::time::now_ms();
        let before = now - self.lease_ttl().as_millis() as i64;
        let stale = match self.store().stale_active_runs(self.workspace().id, before) {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(error = %e, "读取超时运行失败");
                return 0;
            }
        };

        let mut reclaimed = 0;
        for run in stale {
            // 后台执行体可能还在（只是心跳停了）：先发取消，让它尽快收手
            self.cancel_run(run.id);

            let mut r = run.clone();
            if !r.status.is_terminal() {
                r.transition(RunStatus::Failed);
            }
            r.error = Some("agent 心跳超时，判定失联并回收".into());
            r.ended_at = Some(now);
            if let Err(e) = self.store().update_run(&r) {
                tracing::warn!(run = %run.id, error = %e, "回收运行时写库失败");
                continue;
            }

            // agent 只有在这条是它最后一个活跃运行时才复位，避免误清仍忙碌的 agent
            if self.store().active_run_count(r.agent_id).unwrap_or(1) == 0 {
                let _ = self.store().set_agent_status(r.agent_id, AgentStatus::Idle);
            }

            // 任务退回排队，等下一次 claim 重新派；这一步必须过状态机
            if let Ok(issue) = self.issue(r.issue_id)
                && self
                    .state(issue.state_id)
                    .map(|s| s.category == StateCategory::InProgress)
                    .unwrap_or(false)
            {
                if let Err(e) = self.move_issue_to(r.issue_id, StateCategory::Todo) {
                    tracing::warn!(issue = %r.issue_id, error = %e, "回收后任务退回排队失败");
                }
            }

            let _ = self.store().publish(
                DomainEvent::new(
                    self.workspace().id,
                    EventKind::System {
                        message: format!("运行 {} 心跳超时，任务已退回排队", run.id),
                    },
                )
                .with_issue(run.issue_id)
                .with_run(run.id),
            );
            reclaimed += 1;
        }
        reclaimed
    }

    /// 扫一遍待认领任务并派给对应的空闲 agent。返回认领了几条。
    pub fn claim_ready_issues(self: &Arc<Self>) -> usize {
        let candidates = match self.store().claimable_issues(self.workspace().id) {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(error = %e, "读取待认领任务失败");
                return 0;
            }
        };
        let members = self.members().unwrap_or_default();
        let mut claimed = 0;

        for issue in candidates {
            if self.claim_one(&issue, &members) {
                claimed += 1;
            }
        }
        claimed
    }

    /// 立刻尝试把一条任务派给负责人（仅限排队中、无活跃运行、负责人是智能体成员）。
    /// 返回是否真的派出去了。建任务或改挂小队后调用，不用等下一轮调度器。
    pub fn claim_issue(self: &Arc<Self>, issue_id: IssueId) -> bool {
        let Ok(issue) = self.issue(issue_id) else {
            return false;
        };
        let queued = self
            .state(issue.state_id)
            .map(|s| s.category == StateCategory::Todo)
            .unwrap_or(false);
        if !queued {
            return false;
        }
        let busy = self
            .store()
            .list_runs(issue.id, 50)
            .map(|rs| rs.iter().any(|r| r.status.is_active()))
            .unwrap_or(true);
        if busy {
            return false;
        }
        let members = self.members().unwrap_or_default();
        self.claim_one(&issue, &members)
    }

    /// 认领单条任务：默认归小队队长，只认指派给 agent 成员的任务。
    fn claim_one(self: &Arc<Self>, issue: &Issue, members: &[Member]) -> bool {
        // 没指派但挂了小队：交给队长接活。
        // 队长是智能体成员时落到下面「指派给 agent 成员」的认领；
        // 队长是人时任务记在他名下，从这里起不再自动派，等人自己处理。
        let assignee = match issue.assignee {
            Some(assignee) => Some(assignee),
            None => match issue.squad_id {
                Some(squad_id) => {
                    let leader = self
                        .store()
                        .get_squad(squad_id)
                        .ok()
                        .flatten()
                        .and_then(|s| s.leader_id);
                    match leader {
                        Some(leader) => match self.assign(issue.id, Some(leader)) {
                            Ok(updated) => updated.assignee,
                            Err(e) => {
                                tracing::warn!(issue = %issue.id, error = %e, "小队任务交给队长失败");
                                None
                            }
                        },
                        None => None,
                    }
                }
                None => None,
            },
        };
        let Some(assignee) = assignee else {
            return false;
        };
        // 只认领指派给 agent 的任务；指派给人的不抢
        let Some(member) = members.iter().find(|m| m.id == assignee) else {
            return false;
        };
        if !member.is_agent() {
            return false;
        }
        let Some(agent_id) = member.agent_id else {
            return false;
        };
        let Ok(Some(agent)) = self.store().get_agent(agent_id) else {
            return false;
        };
        if matches!(agent.status, AgentStatus::Disabled | AgentStatus::Offline) {
            return false;
        }
        if self.store().active_run_count(agent_id).unwrap_or(i64::MAX)
            >= agent.max_concurrency as i64
        {
            return false;
        }

        match self.dispatch(issue.id, agent_id) {
            Ok(_) => true,
            Err(e) => {
                tracing::warn!(issue = %issue.id, error = %e, "自动认领派活失败");
                false
            }
        }
    }
}
