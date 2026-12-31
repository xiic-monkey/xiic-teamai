//! 派发：把任务交给智能体去跑，并负责收尾。
//!
//! 生命周期：建 Run → 起 runner → 事件流 → 收尾（任务状态、智能体状态、
//! 用量、收件箱）。UI 只是旁观者，不参与这条链路。

use crate::{ServiceError, ServiceResult, Team};
use std::sync::Arc;
use std::time::Duration;
use teamai_core::agent::{Agent, AgentStatus};
use teamai_core::collab::{InboxItem, InboxKind};
use teamai_core::event::{DomainEvent, EventKind, PermissionPrompt};
use teamai_core::exec::{FollowUp, FollowUpStatus, Run, RunStatus};
use teamai_core::issue::Comment;
use teamai_core::ids::{AgentId, IssueId, RunId};
use teamai_core::org::SkillContext;
use teamai_core::workflow::StateCategory;
use teamai_runner::{PermissionFuture, Runner, RunSpec};
use tokio::sync::watch;

/// 一次派发最多尝试几次（含首次）。
///
/// 内部自用三条上限够了：偶发失败（进程被抢占、网络抖动）重试两次基本能过，
/// 真坏了也早点停下来等人看，而不是无限重试烧 token。
const MAX_ATTEMPTS: u32 = 3;

/// 评论里的 `@` 处理结果：哪些立刻派了出去，哪些因为 Agent 还在忙先排了队。
#[derive(Debug, Default, Clone)]
pub struct RelayReport {
    pub dispatched: Vec<String>,
    pub queued: Vec<String>,
}

/// 第 n 次失败后等多久再试。
///
/// 退避而不是立刻重试：ACP 子进程刚退出时端口、锁文件、worktree 都可能还没释放。
/// 基数由 [`crate::TeamConfig::retry_base_backoff`] 给出，四倍递增、封顶八倍。
fn backoff(base: Duration, attempt: u32) -> Duration {
    let factor = 4u32.saturating_pow(attempt.saturating_sub(1)).min(8);
    base * factor
}

impl Team {
    /// 把任务派给智能体，立刻返回运行编号；实际执行在后台任务里。
    pub fn dispatch(self: &Arc<Self>, issue_id: IssueId, agent_id: AgentId) -> ServiceResult<RunId> {
        let issue = self.issue(issue_id)?;
        let agent = self
            .store()
            .get_agent(agent_id)?
            .ok_or_else(|| ServiceError::not_found("智能体", agent_id))?;

        if agent.status == AgentStatus::Disabled {
            return Err(ServiceError::invalid(format!("{} 已停用", agent.name)));
        }
        let active = self.store().active_run_count(agent_id)?;
        if active >= agent.max_concurrency as i64 {
            return Err(ServiceError::Busy);
        }

        let blockers = self.open_blocker_keys(issue_id)?;
        if !blockers.is_empty() {
            return Err(ServiceError::invalid(format!(
                "任务被未完成的任务阻塞：{}",
                blockers.join("、")
            )));
        }

        // 智能体绑定了别的 runtime：把运行交给服务端注入的远程派发器。
        let local = self.store().ensure_local_runtime(self.workspace().id)?;
        if let Some(runtime_id) = agent.runtime_id
            && runtime_id != local.id
        {
            let request = self.prepare_remote_run(issue_id, agent_id, runtime_id)?;
            let run_id = request.run_id;
            if !self.send_remote_run(runtime_id, request) {
                let _ = self.fail_pending_run(
                    run_id,
                    "远程运行时未连接或不能跑这个 provider，任务未发出",
                );
                if let Ok(issue) = self.issue(issue_id)
                    && self
                        .state(issue.state_id)
                        .map(|s| s.category == StateCategory::InProgress)
                        .unwrap_or(false)
                {
                    let _ = self.move_issue_to(issue_id, StateCategory::Todo);
                }
                return Err(ServiceError::invalid(format!(
                    "运行时 {runtime_id} 未连接或不能跑 provider「{}」",
                    agent.provider
                )));
            }
            return Ok(run_id);
        }

        // 任务进入「执行中」：还在待办/排队的先迁移，否则保持原状
        let states = self.states()?;
        let current = states
            .iter()
            .find(|s| s.id == issue.state_id)
            .ok_or_else(|| ServiceError::not_found("状态列", issue.state_id))?;
        if current.category != StateCategory::InProgress {
            self.move_issue_to(issue_id, StateCategory::InProgress)?;
        }

        let mut run = Run::new(self.workspace().id, issue_id, agent_id);
        run.runtime_id = Some(self.store().ensure_local_runtime(self.workspace().id)?.id);
        self.store().insert_run(&run)?;
        self.store().publish(
            DomainEvent::new(
                self.workspace().id,
                EventKind::RunQueued { run: run.id },
            )
            .with_issue(issue_id)
            .with_run(run.id),
        )?;
        self.store().set_agent_status(agent_id, AgentStatus::Busy)?;

        let (cancel_tx, cancel_rx) = watch::channel(false);
        self.running_lock().insert(run.id, cancel_tx);

        let worker = Arc::clone(self);
        let cleanup = Arc::clone(self);
        let run_id = run.id;
        let issue_id = run.issue_id;

        // 心跳：执行体活着就定期续约，证明 agent 没有失联。
        // 按任务续而不是按 run——重试会换 run_id，但任务还在跑。
        // 原 run 从 running_lock 移除即表示整条链（含重试）结束，心跳随之停。
        let hb = Arc::clone(self);
        let hb_interval = hb.heartbeat_interval();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(hb_interval);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                ticker.tick().await;
                if !hb.is_running(run_id) {
                    break;
                }
                let _ = hb
                    .store()
                    .touch_active_runs(issue_id, teamai_core::time::now_ms());
            }
        });

        tokio::spawn(async move {
            worker.execute(run, agent, cancel_rx).await;
            cleanup.running_lock().remove(&run_id);
        });
        Ok(run_id)
    }

    /// 评论里 `@` 到的智能体立刻接手这条任务。
    ///
    /// 这是 Multica「评论即协议、Agent 自己接力」的核心：评论不是给人看的备注，
    /// 写 `@小码` 就等于把球传给了小码。返回真正派出去的名字，供调用方给人一句回执。
    pub fn relay_mentions(
        self: &Arc<Self>,
        issue_id: IssueId,
        comment: &Comment,
    ) -> ServiceResult<Vec<String>> {
        Ok(self.relay_mentions_report(issue_id, comment)?.dispatched)
    }

    /// 评论 `@` 接力的详细结果：运行中追加的消息不静默丢弃，而是排队等下一轮。
    pub fn relay_mentions_report(
        self: &Arc<Self>,
        issue_id: IssueId,
        comment: &Comment,
    ) -> ServiceResult<RelayReport> {
        let issue = self.issue(issue_id)?;
        let members = self.members()?;
        let mut report = RelayReport::default();

        for member_id in self.agent_mentions(comment)? {
            let Some(member) = members.iter().find(|m| m.id == member_id) else {
                continue;
            };
            let Some(agent_id) = member.agent_id else {
                continue;
            };

            // 同一条评论可能被 GUI、HTTP、MCP 多个入口重复处理；
            // 只要已经给它派过或排过队，就跳过。
            if self
                .store()
                .followup_by_comment(comment.id, agent_id)?
                .is_some()
            {
                continue;
            }

            // 同一任务上这个 agent 还在跑：把它排进运行中追加队列，
            // 当前运行成功后由收尾逻辑自动排下一轮。
            let already = self
                .store()
                .list_runs(issue_id, 50)?
                .iter()
                .any(|r| r.agent_id == agent_id && r.status.is_active());
            if already {
                let followup = FollowUp::new(
                    self.workspace().id,
                    issue_id,
                    agent_id,
                    Some(comment.id),
                    comment.body.clone(),
                );
                self.store().insert_followup(&followup)?;
                report.queued.push(member.name.clone());
                continue;
            }

            // Backlog 按状态机不能直接进执行中，先推到排队
            if self
                .state(issue.state_id)
                .map(|s| s.category == StateCategory::Backlog)
                .unwrap_or(false)
            {
                self.move_issue_to(issue_id, StateCategory::Todo)?;
            }

            match self.dispatch(issue_id, agent_id) {
                Ok(run_id) => {
                    // 记一条已兑现标记；重复处理同一条评论时用它去重。
                    let mut marker = FollowUp::new(
                        self.workspace().id,
                        issue_id,
                        agent_id,
                        Some(comment.id),
                        comment.body.clone(),
                    );
                    marker.status = FollowUpStatus::Consumed;
                    marker.run_id = Some(run_id);
                    marker.consumed_at = Some(teamai_core::time::now_ms());
                    self.store().insert_followup(&marker)?;
                    report.dispatched.push(member.name.clone());
                }
                Err(ServiceError::Busy) => {
                    // 智能体正忙在别的任务上：先排队，等它腾出手再自动接力。
                    let followup = FollowUp::new(
                        self.workspace().id,
                        issue_id,
                        agent_id,
                        Some(comment.id),
                        comment.body.clone(),
                    );
                    self.store().insert_followup(&followup)?;
                    report.queued.push(member.name.clone());
                }
                Err(e) => tracing::warn!(agent = %member.name, error = %e, "评论接力派活失败"),
            }
        }
        Ok(report)
    }

    /// 请求取消一次运行。返回是否真的找到了活着的运行。
    pub fn cancel_run(&self, run_id: RunId) -> bool {
        let guard = self.running_lock();
        match guard.get(&run_id) {
            Some(tx) => tx.send(true).is_ok(),
            None => false,
        }
    }

    pub fn is_running(&self, run_id: RunId) -> bool {
        self.running_lock().contains_key(&run_id)
    }

    /// 手动重试一次失败或已取消的运行。
    ///
    /// 重试会按同任务、同智能体新开一条运行，而不是复用旧运行编号：
    /// 每次尝试的日志、diff 与用量都独立保存。超时不会自动重试，
    /// 但人可以在这里显式再来一次。
    pub fn retry_run(self: &Arc<Self>, run_id: RunId) -> ServiceResult<RunId> {
        let run = self
            .store()
            .get_run(run_id)?
            .ok_or_else(|| ServiceError::not_found("运行", run_id))?;
        if !matches!(run.status, RunStatus::Failed | RunStatus::Cancelled) {
            return Err(ServiceError::invalid(
                "只有失败或已取消的运行可以重试",
            ));
        }
        let issue = self.issue(run.issue_id)?;
        let _agent = self
            .store()
            .get_agent(run.agent_id)?
            .ok_or_else(|| ServiceError::not_found("智能体", run.agent_id))?;

        let already = self
            .store()
            .list_runs(run.issue_id, 50)?
            .iter()
            .any(|r| r.agent_id == run.agent_id && r.status.is_active());
        if already {
            return Err(ServiceError::invalid(
                "这个任务下该智能体已有运行在进行中，先等它结束或取消",
            ));
        }

        // Backlog 不能直接进执行中，先推到排队，沿用评论接力的做法。
        if self
            .state(issue.state_id)
            .map(|s| s.category == StateCategory::Backlog)
            .unwrap_or(false)
        {
            self.move_issue_to(issue.id, StateCategory::Todo)?;
        }
        self.dispatch(run.issue_id, run.agent_id)
    }

    /// 后台执行体。所有错误都在这里消化成状态与事件，不向上抛。
    ///
    /// 失败的运行会自动重试：每次重试新建一条 `Run`（`attempt + 1`），
    /// 而不是复用旧的，这样每次尝试的日志、diff、用量都能独立回放。
    async fn execute(self: Arc<Self>, mut run: Run, agent: Agent, cancel: watch::Receiver<bool>) {
        loop {
            let outcome = self.attempt_once(&run, &agent, cancel.clone()).await;

            let status = match &outcome {
                Ok(o) => o.run.status,
                Err(_) => RunStatus::Failed,
            };
            // 超时往往意味着任务本身过大或 Agent 卡住，自动重试只会再烧一遍
            // 同样的时长；交给人在界面上显式重试。
            let timed_out = matches!(&outcome, Ok(o) if o.stop_reason == "timeout");
            let can_retry = status == RunStatus::Failed
                && !*cancel.borrow()
                && run.attempt < MAX_ATTEMPTS
                && !timed_out;

            if !can_retry {
                let _ = self.store().set_agent_status(agent.id, AgentStatus::Idle);
                match outcome {
                    Ok(o) => {
                        let ok = o.run.status == RunStatus::Succeeded;
                        self.finalize(o).await;
                        self.settle_followups(run.agent_id, run.id, ok);
                    }
                    Err(e) => {
                        self.finalize_error(run.clone(), &e).await;
                        self.settle_followups(run.agent_id, run.id, false);
                    }
                }
                return;
            }

            let reason = match &outcome {
                Ok(o) => o.error.clone().unwrap_or_else(|| "未知原因".into()),
                Err(e) => e.clone(),
            };
            tracing::warn!(
                run = %run.id,
                attempt = run.attempt,
                %reason,
                "运行失败，准备自动重试"
            );

            match self.next_attempt(&run, &agent, &cancel, &reason).await {
                Some(next) => run = next,
                None => {
                    // 退避期间被取消，或者建不出下一次运行：就此收手，不再打扰人
                    let _ = self.store().set_agent_status(agent.id, AgentStatus::Idle);
                    let _ = self.store().release_followups(run.id);
                    return;
                }
            }
        }
    }

    /// 跑一次。返回 runner 的结果，不负责任务状态与通知。
    async fn attempt_once(
        &self,
        run: &Run,
        agent: &Agent,
        cancel: watch::Receiver<bool>,
    ) -> Result<teamai_runner::RunOutcome, String> {
        let spec = match self.build_spec(run, agent, cancel) {
            Ok(spec) => spec,
            Err(e) => {
                // 连启动配置都不对：把运行落成失败，别让它占着并发额度
                self.mark_failed(run.id, &e.to_string());
                return Err(e.to_string());
            }
        };

        let runner = Runner::new(self.store().clone());
        let perms = self.perms().clone();
        let hook = move |prompt: &PermissionPrompt| -> (i64, PermissionFuture) {
            let (entry_id, rx) = perms.offer(prompt);
            (
                entry_id,
                Box::pin(async move {
                    rx.await
                        .unwrap_or(teamai_acp::PermissionDecision::Cancel)
                }),
            )
        };

        let outcome = runner.run(spec, hook).await;
        self.perms().discard_run(run.id);

        match outcome {
            Ok(outcome) => Ok(outcome),
            Err(e) => {
                // runner 自身出错（数据库写不进去之类）：至少别把运行留在活跃态
                self.mark_failed(run.id, &e.to_string());
                Err(e.to_string())
            }
        }
    }

    /// 把一条运行落成失败态，保留原有错误信息。
    fn mark_failed(&self, run_id: RunId, message: &str) {
        if let Ok(Some(mut run)) = self.store().get_run(run_id) {
            if !run.status.is_terminal() {
                run.transition(RunStatus::Failed);
            }
            run.error = Some(message.to_string());
            let _ = self.store().update_run(&run);
        }
    }

    /// 退避之后建下一条运行。返回 `None` 表示退避期间被取消或建不出来。
    async fn next_attempt(
        &self,
        prev: &Run,
        agent: &Agent,
        cancel: &watch::Receiver<bool>,
        reason: &str,
    ) -> Option<Run> {
        // 退避用短步长轮询而不是 `select!` 等整个 sleep：
        // 取消要能在一瞬间被看见，否则人在界面上点了取消还得干等退避走完。
        let wait = backoff(self.retry_base_backoff, prev.attempt);
        let deadline = tokio::time::Instant::now() + wait;
        while tokio::time::Instant::now() < deadline {
            if *cancel.borrow() {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        if *cancel.borrow() {
            return None;
        }

        let mut run = Run::new(self.workspace().id, prev.issue_id, agent.id);
        run.attempt = prev.attempt + 1;
        run.runtime_id = prev.runtime_id;
        if let Err(e) = self.store().insert_run(&run) {
            tracing::error!(run = %run.id, error = %e, "重试时建不出新运行");
            return None;
        }
        let _ = self.store().publish(
            DomainEvent::new(
                self.workspace().id,
                EventKind::System {
                    message: format!(
                        "第 {} 次尝试失败（{reason}），{} 秒后自动重试",
                        prev.attempt,
                        wait.as_secs()
                    ),
                },
            )
            .with_issue(prev.issue_id)
            .with_run(run.id),
        );
        tracing::info!(run = %run.id, attempt = run.attempt, "已排入重试");
        Some(run)
    }

    fn build_spec(
        &self,
        run: &Run,
        agent: &Agent,
        cancel: watch::Receiver<bool>,
    ) -> ServiceResult<RunSpec> {
        let issue = self.issue(run.issue_id)?;
        let branch_key = self.branch_key(&issue);
        let provider = teamai_acp::ProviderSpec::resolve(&agent.provider).ok_or_else(|| {
                ServiceError::invalid(format!(
                    "找不到 provider「{}」的启动配置（可设环境变量 TEAMAI_PROVIDER_{}）",
                    agent.provider,
                    agent.provider.to_uppercase().replace('-', "_")
                ))
        })?;
        provider
            .require_acp()
            .map_err(ServiceError::invalid)?;

        // 交接评论与技能片段：远程派发用的是同一份素材，见 `remote.rs`
        let (handoff, skills, docs) = self.prompt_context(&issue)?;
        let resume_session = self.resume_session_for(run.issue_id, run.agent_id, run.id)?;
        let handoff =
            self.attach_followups(run.issue_id, run.agent_id, run.id, handoff)?;

        Ok(RunSpec {
            run_id: run.id,
            workspace_id: self.workspace().id,
            issue_id: issue.id,
            branch_key,
            title: issue.title.clone(),
            body: issue.body.clone(),
            handoff,
            skills,
            docs,
            squad: self.squad_context(&issue),
            system_prompt: Some(agent.system_prompt.clone()).filter(|s| !s.trim().is_empty()),
            provider,
            model: agent.model.clone(),
            thinking_level: agent.thinking_level.clone(),
            mcp_config: agent.mcp_config.clone(),
            repo: self.repo().to_path_buf(),
            worktree_root: self.worktree_root().to_path_buf(),
            permission_timeout: self.permission_timeout(),
            run_timeout: Some(self.run_timeout()),
            resume_session,
            cancel: Some(cancel),
        })
    }

    /// 把还没兑现的运行中追加消息拼到交接上下文里，并标记为本轮已携带。
    /// 已出现在交接评论里的正文不重复拼，避免同一句话在提示词里出现两次。
    pub(crate) fn attach_followups(
        &self,
        issue_id: IssueId,
        agent_id: AgentId,
        run_id: RunId,
        handoff: Option<String>,
    ) -> ServiceResult<Option<String>> {
        let pending = self.store().pending_followups(issue_id, agent_id)?;
        if pending.is_empty() {
            return Ok(handoff);
        }
        let existing = handoff.clone().unwrap_or_default();
        let mut extra: Vec<String> = Vec::new();
        for followup in &pending {
            let body = followup.body.trim();
            if body.is_empty()
                || existing.contains(body)
                || extra.iter().any(|x| x.contains(body))
            {
                continue;
            }
            extra.push(format!("【运行中追加的指令】\n{body}"));
        }
        let mut combined = existing;
        if !extra.is_empty() {
            if !combined.trim().is_empty() {
                combined.push_str("\n\n");
            }
            combined.push_str(&extra.join("\n\n"));
        }
        self.store()
            .mark_followups_included(issue_id, agent_id, run_id)?;
        Ok(if combined.trim().is_empty() {
            None
        } else {
            Some(combined)
        })
    }

    /// 运行收尾后结算追加消息：成功则兑现并继续排下一轮；
    /// 失败/取消则放回队列，等下一次运行（例如手动重试）重新带上。
    pub(crate) fn settle_followups(
        self: &Arc<Self>,
        agent_id: AgentId,
        run_id: RunId,
        ok: bool,
    ) {
        if ok {
            if let Err(e) = self
                .store()
                .consume_followups(run_id, teamai_core::time::now_ms())
            {
                tracing::warn!(run = %run_id, error = %e, "兑现追加消息失败");
            }
            self.drain_agent_followups(agent_id);
        } else if let Err(e) = self.store().release_followups(run_id) {
            tracing::warn!(run = %run_id, error = %e, "释放追加消息失败");
        }
    }

    /// 智能体有空后，把所有还有排队追加消息的任务接起来。
    pub(crate) fn drain_agent_followups(self: &Arc<Self>, agent_id: AgentId) {
        let issues = match self.store().issues_with_queued_followups(agent_id) {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(agent = %agent_id, error = %e, "读取追加消息队列失败");
                return;
            }
        };
        for issue_id in issues {
            let Ok(issue) = self.issue(issue_id) else {
                continue;
            };
            let closed = self
                .state(issue.state_id)
                .map(|s| s.category.is_closed())
                .unwrap_or(true);
            if closed {
                continue;
            }
            let active = self
                .store()
                .list_runs(issue_id, 50)
                .map(|runs| {
                    runs.iter()
                        .any(|r| r.agent_id == agent_id && r.status.is_active())
                })
                .unwrap_or(true);
            if active {
                continue;
            }
            if let Err(e) = self.dispatch(issue_id, agent_id) {
                tracing::warn!(issue = %issue_id, agent = %agent_id, error = %e, "追加消息排队接力失败");
            }
        }
    }

    /// 最近一次同一任务、同一智能体留下的 ACP 会话编号。调用方按需尝试续接。
    pub(crate) fn resume_session_for(
        &self,
        issue_id: IssueId,
        agent_id: AgentId,
        exclude_run: RunId,
    ) -> ServiceResult<Option<String>> {
        Ok(self
            .store()
            .list_runs(issue_id, 50)?
            .into_iter()
            .find(|r| r.id != exclude_run && r.agent_id == agent_id && r.session_id.is_some())
            .and_then(|r| r.session_id))
    }

    /// 启用的技能上下文（由运行时写成 provider 原生 SKILL.md）。
    pub fn render_skills(&self) -> ServiceResult<Vec<SkillContext>> {
        Ok(self
            .skills()?
            .into_iter()
            .filter(|s| s.enabled)
            .map(|s| SkillContext {
                name: s.name,
                description: s.description,
                body: s.body,
            })
            .collect())
    }

    /// 收尾：任务状态、通知、事件。
    async fn finalize(&self, outcome: teamai_runner::RunOutcome) {
        let issue_id = outcome.issue_id;
        let ok = outcome.run.status == RunStatus::Succeeded;
        let hidden = self
            .issue(issue_id)
            .map(|issue| issue.hidden)
            .unwrap_or(false);

        if hidden {
            if let Err(e) = self.finish_chat_run(
                issue_id,
                &outcome.run,
                ok,
                outcome.error.as_deref(),
            ) {
                tracing::warn!(issue = %issue_id, error = %e, "私聊回复落库失败");
            }
            return;
        }

        // 成功 → 待评审（评审关卡是 Multica 的核心约束）；
        // 失败/取消 → 留在执行中，人可以改完再派一次。
        if ok {
            let _ = self.move_issue_to(issue_id, StateCategory::InReview);
        }

        self.notify_result(issue_id, outcome.run.id, ok, outcome.error.as_deref());

        // 交付物挂到活动流
        if let Some(stat) = &outcome.diff_stat
            && !stat.is_empty()
        {
            let _ = self.store().insert_activity(&teamai_core::issue::Activity::new(
                issue_id,
                None,
                teamai_core::issue::ActivityKind::RunFinished {
                    run: outcome.run.id,
                    ok,
                },
            ));
            let _ = self.store().publish(
                DomainEvent::new(
                    self.workspace().id,
                    EventKind::System {
                        message: format!("改动摘要：{stat}"),
                    },
                )
                .with_issue(issue_id)
                .with_run(outcome.run.id),
            );
        }
    }

    /// 把这次运行的结果告诉人。
    ///
    /// 成功和失败都要说，但失败尤其不能静悄悄：`finalize_error`（连启动都失败）
    /// 和 `finalize`（跑完但没成功）两条路都必须走到这里。
    pub(crate) fn notify_result(&self, issue_id: IssueId, run_id: RunId, ok: bool, error: Option<&str>) {
        let Ok(issue) = self.issue(issue_id) else {
            return;
        };
        // 私聊的回复已经直接写回会话，不再给任务收件箱发「等你评审」。
        if issue.hidden {
            return;
        }
        let mut targets: Vec<teamai_core::ids::MemberId> = Vec::new();
        if let Some(a) = issue.assignee {
            targets.push(a);
        }
        if let Some(c) = issue.creator
            && !targets.contains(&c)
        {
            targets.push(c);
        }
        // 内部自用：收件箱只投给「人」，不投给 agent 成员
        let humans: Vec<_> = targets
            .into_iter()
            .filter(|id| self.me().id == *id || !self.is_agent_member(*id))
            .collect();
        for who in humans {
            let title = if ok {
                format!("「{}」跑完了，等你评审", issue.title)
            } else {
                format!(
                    "「{}」执行失败：{}",
                    issue.title,
                    error.unwrap_or("未知原因")
                )
            };
            let _ = self.deliver_inbox(
                InboxItem::new(
                    self.workspace().id,
                    who,
                    if ok {
                        InboxKind::ReviewRequested
                    } else {
                        InboxKind::RunFinished
                    },
                    title,
                )
                .with_issue(issue_id)
                .with_run(run_id),
            );
        }
    }

    async fn finalize_error(&self, mut run: Run, message: &str) {
        if !run.status.is_terminal() {
            run.transition(RunStatus::Failed);
        }
        run.error = Some(message.to_string());
        let _ = self.store().update_run(&run);
        if self
            .issue(run.issue_id)
            .map(|issue| issue.hidden)
            .unwrap_or(false)
        {
            if let Err(e) =
                self.finish_chat_run(run.issue_id, &run, false, Some(message))
            {
                tracing::warn!(issue = %run.issue_id, error = %e, "私聊错误回复落库失败");
            }
            return;
        }
        let _ = self.store().publish(
            DomainEvent::new(
                self.workspace().id,
                EventKind::Error {
                    message: message.to_string(),
                },
            )
            .with_issue(run.issue_id)
            .with_run(run.id),
        );
        // 自动重试已经试到底了，再不通知人这条就彻底失踪
        self.notify_result(run.issue_id, run.id, false, Some(message));
    }

    fn is_agent_member(&self, member: teamai_core::ids::MemberId) -> bool {
        self.members()
            .map(|ms| ms.iter().any(|m| m.id == member && m.is_agent()))
            .unwrap_or(false)
    }
}
