//! teamai-runner：驱动**一次运行**，从建隔离工作区到收尾。
//!
//! 分层：runner 只负责「跑」——建 worktree、起 ACP 会话、把输出/工具调用/权限
//! 变成领域事件与运行日志、收尾时填用量与状态。**它不改任务状态**，那是 service
//! 的事。这样 runner 能脱离业务状态机单独测试。
//!
//! 进程清理原则：**不 kill -9**。ACP crate 负责关 stdin → SIGTERM → SIGKILL，
//! 并按进程组处理，避免留下孤儿进程。

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use teamai_acp::{
    AcpError, AcpEvent, AcpSessionOptions, PermissionDecision, ProviderSpec,
};
use teamai_core::event::{DomainEvent, EventKind, PermissionChoice, PermissionChoiceKind, PermissionPrompt};
use teamai_core::exec::{Run, RunLogKind, RunStatus, ToolCallRecord, ToolCallStatus};
use teamai_core::ids::{IssueId, RunId, WorkspaceId};
use teamai_core::org::SkillContext;
use teamai_core::usage::Usage;
use teamai_store::Store;

mod skills;
pub mod worktree;

pub use worktree::{Worktree, WorktreeError};

#[derive(Debug, thiserror::Error)]
pub enum RunnerError {
    #[error("存储错误: {0}")]
    Store(#[from] teamai_store::StoreError),
    #[error("ACP 错误: {0}")]
    Acp(#[from] AcpError),
    #[error("工作区错误: {0}")]
    Worktree(#[from] WorktreeError),
    #[error("运行不存在: {0}")]
    RunNotFound(String),
}

pub type RunnerResult<T> = Result<T, RunnerError>;

/// 跑一次运行所需的全部输入。`run_id` 对应的 [`Run`] 必须已经落库。
#[derive(Debug, Clone)]
pub struct RunSpec {
    pub run_id: RunId,
    pub workspace_id: WorkspaceId,
    pub issue_id: IssueId,
    /// 分支名与 worktree 目录名用的短标识，通常是任务对外编号（`TEAM-12`）。
    pub branch_key: String,
    pub title: String,
    pub body: String,
    /// 接力上下文：任务评论里最近有人说过的话。
    ///
    /// Multica 的「评论即协议」——接手的 Agent 必须看见上一个 Agent 的交接，
    /// 否则同一条任务上多人接力时，后一个人看不到前一个人留下的线索。
    pub handoff: Option<String>,
    /// 启用的技能；运行时写成 provider 原生 SKILL.md，提示词里只列清单。
    pub skills: Vec<SkillContext>,
    /// 项目文档正文（带标题），按顺序注入提示词。
    pub docs: Vec<String>,
    /// 小队上下文：任务挂了小队时由服务端拼好（小队名、队长、成员）。
    pub squad: Option<String>,
    pub system_prompt: Option<String>,
    pub provider: ProviderSpec,
    /// 要切换到的模型；None 表示沿用 provider/CLI 默认。
    pub model: Option<String>,
    /// 要切换到的思考/推理级别；None 表示沿用 provider/CLI 默认。
    pub thinking_level: Option<String>,
    /// Agent 级 MCP 配置；None 表示不向 ACP 会话注入 MCP server。
    pub mcp_config: Option<serde_json::Value>,
    /// 仓库根目录（用于建 worktree）
    pub repo: PathBuf,
    /// worktree 存放目录的父目录
    pub worktree_root: PathBuf,
    /// 等待用户确认权限的上限。超时按取消收尾，避免任务永久停在「执行中」。
    pub permission_timeout: Duration,
    /// 单次运行的最长时长。超时按失败收尾，不会自动重试。
    ///
    /// `None` 表示不限制，通常留给测试或显式关掉超时的场景。
    pub run_timeout: Option<Duration>,
    /// 上一次同一任务、同一智能体留下的 ACP 会话编号；有就尝试续接。
    pub resume_session: Option<String>,
    /// 取消信号。`None` 表示这次运行不可取消。
    ///
    /// 用 watch 而不是 abort：abort 会打断 await 点，ACP 子进程的
    /// 「关 stdin → SIGTERM → SIGKILL」清理就未必跑得到，容易留孤儿。
    pub cancel: Option<tokio::sync::watch::Receiver<bool>>,
}

/// 一次运行的产出。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunOutcome {
    /// 收尾后的运行快照，service 可直接写回。
    pub run: Run,
    pub issue_id: IssueId,
    pub branch: Option<String>,
    pub worktree: Option<PathBuf>,
    pub usage: Usage,
    pub stop_reason: String,
    /// diff 摘要（行数），非 git 仓库时为 None
    pub diff_stat: Option<String>,
    pub error: Option<String>,
}

impl RunOutcome {
    pub fn succeeded(&self) -> bool {
        self.run.status == RunStatus::Succeeded
    }
}

/// 权限决策的异步返回类型。
///
/// 设计成 future 而不是同步返回值，是为了让上层能把 Agent **挂起**
/// 等用户点确认（Zed 就是这样：请求内联在界面上，Agent 一直等）。
/// 同步闭包只能自动批准或自动拒绝，做不出「等人」这件事。
pub type PermissionFuture = Pin<Box<dyn Future<Output = PermissionDecision> + Send>>;

/// 权限钩子的返回值：本轮全局编号 + 等用户决定的 future。
///
/// `entry_id` 由上层分配（不能用 ACP 的 per-session request_id，
/// 并发运行时会撞号），UI 靠它把「用户点的按钮」与「这条请求」对上。
pub type PermissionHookResult = (i64, PermissionFuture);

/// Runner：负责执行与落库，不关心 UI。
pub struct Runner {
    store: Arc<Store>,
}

impl Runner {
    pub fn new(store: Arc<Store>) -> Self {
        Self { store }
    }

    pub fn store(&self) -> &Arc<Store> {
        &self.store
    }

    /// 执行一次运行直到 Agent 结束。
    ///
    /// `on_permission` 对每个权限请求返回 `(entry_id, future)`，runner 会 await
    /// 该 future 再回复 Agent。**必须**给出明确决策，否则 Agent 会一直等待。
    pub async fn run<F>(&self, spec: RunSpec, mut on_permission: F) -> RunnerResult<RunOutcome>
    where
        F: FnMut(&PermissionPrompt) -> PermissionHookResult,
    {
        let mut run = self
            .store
            .get_run(spec.run_id)?
            .ok_or_else(|| RunnerError::RunNotFound(spec.run_id.to_string()))?;

        // 1) 准备隔离工作区
        let worktree = Worktree::create(&spec.repo, &spec.worktree_root, &spec.branch_key, &spec.title)?;
        run.workspace_path = worktree.as_ref().map(|w| w.path.to_string_lossy().to_string());
        run.branch = worktree.as_ref().map(|w| w.branch.clone());
        self.advance(&mut run, RunStatus::Preparing)?;

        // 2) 起 ACP 会话
        let cwd = worktree
            .as_ref()
            .map(|w| w.path.clone())
            .unwrap_or_else(|| spec.repo.clone());
        let native_skills = match skills::MaterializedSkills::materialize(
            &cwd,
            &spec.provider.name,
            &spec.skills,
        ) {
            Ok(materialized) => Some(materialized),
            Err(e) => {
                self.emit(
                    DomainEvent::new(
                        spec.workspace_id,
                        EventKind::System {
                            message: format!("⚠ 技能原生注入失败，已回退到提示词注入：{e}"),
                        },
                    )
                    .with_issue(spec.issue_id)
                    .with_run(spec.run_id),
                )?;
                None
            }
        };
        let prompt = build_prompt(&spec, native_skills.as_ref());
        let run_deadline = spec
            .run_timeout
            .map(|limit| tokio::time::Instant::now() + limit);

        let start = teamai_acp::start_with_options(
            spec.provider,
            cwd,
            prompt,
            spec.resume_session.clone(),
            AcpSessionOptions {
                model: spec.model.clone(),
                thinking_level: spec.thinking_level.clone(),
                mcp_config: spec.mcp_config.clone(),
            },
        );
        tokio::pin!(start);
        let mut session = tokio::select! {
            res = &mut start => match res {
                Ok(s) => s,
                Err(e) => {
                    // Agent 根本起不来：直接收尾成失败，不留下「执行中」的僵尸运行
                    let outcome = self.finish(
                        run,
                        Usage::default(),
                        "spawn_failed",
                        worktree.as_ref(),
                        Some(e.to_string()),
                    )?;
                    return Ok(outcome);
                }
            },
            _ = wait_for_deadline(run_deadline) => {
                let message = timeout_message(spec.run_timeout);
                self.emit(
                    DomainEvent::new(
                        spec.workspace_id,
                        EventKind::System {
                            message: format!("⚠ {message}"),
                        },
                    )
                    .with_issue(spec.issue_id)
                    .with_run(run.id),
                )?;
                return self.finish(
                    run,
                    Usage::default(),
                    "timeout",
                    worktree.as_ref(),
                    Some(message),
                );
            }
        };
        let closed = session.closed.clone();
        self.advance(&mut run, RunStatus::Running)?;

        let mut usage = Usage::default();
        // 输出合并缓冲：ACP 按词/字符切片推流，逐条落库会刷屏，
        // 这里攒够一段或遇到非文本事件再落一条。普通输出与「思考」分开缓冲，
        // 避免两类文本交错成乱码。
        let mut buf = String::new();
        let mut thought_buf = String::new();
        let mut stop_reason = String::new();

        // 取消信号：没有 channel 时退化为永不就绪
        let mut cancel_rx = spec.cancel.clone();
        let mut cancel_fut = Box::pin(async move {
            match cancel_rx.as_mut() {
                Some(rx) => {
                    let _ = rx.changed().await;
                }
                None => std::future::pending::<()>().await,
            }
        });

        loop {
            tokio::select! {
                // 收尾前先把已经到达的事件排空，避免 done 与事件同时就绪时
                // 随机选中 done，丢掉本轮最后的文本输出。
                biased;
                Some(ev) = session.events.recv() => {
                    match ev {
                        AcpEvent::SessionStarted { session_id: sid, resumed } => {
                            run.session_id = Some(sid);
                            self.store.update_run(&run)?;
                            if resumed {
                                self.emit(
                                    DomainEvent::new(
                                        spec.workspace_id,
                                        EventKind::System {
                                            message: "已续接上一次的 Agent 会话".into(),
                                        },
                                    )
                                    .with_issue(spec.issue_id)
                                    .with_run(run.id),
                                )?;
                            }
                        }
                        AcpEvent::Output { text } => {
                            buf.push_str(&text);
                            if buf.chars().count() >= FLUSH_CHARS {
                                self.flush(&run, &mut buf, false)?;
                            }
                        }
                        AcpEvent::Thought { text } => {
                            thought_buf.push_str(&text);
                            if thought_buf.chars().count() >= FLUSH_CHARS {
                                self.flush(&run, &mut thought_buf, true)?;
                            }
                        }
                        AcpEvent::ToolCall { id, title, kind, status } => {
                            self.flush(&run, &mut buf, false)?;
                            self.flush(&run, &mut thought_buf, true)?;
                            let status = parse_tool_status(&status);
                            self.store.upsert_tool_call(&ToolCallRecord {
                                run_id: run.id,
                                call_id: id.clone(),
                                title: title.clone(),
                                tool_kind: kind.clone(),
                                status,
                                input: None,
                                output: None,
                            })?;
                            run.usage = usage;
                            self.emit(
                                DomainEvent::new(
                                    spec.workspace_id,
                                    EventKind::ToolCall { call_id: id, title, tool_kind: kind, status },
                                )
                                .with_issue(spec.issue_id)
                                .with_run(run.id),
                            )?;
                        }
                        AcpEvent::Usage { used, size, cost_usd } => {
                            // used/size 是「上下文占用 / 上下文窗口」，不是本轮 token
                            usage.context_tokens = used as i64;
                            usage.context_window = size as i64;
                            if let Some(c) = cost_usd {
                                usage.cost_ticks = Usage::ticks_from_usd(c);
                            }
                            run.usage = usage;
                            self.store.update_run(&run)?;
                            self.emit(
                                DomainEvent::new(spec.workspace_id, EventKind::UsageUpdated { usage })
                                    .with_issue(spec.issue_id)
                                    .with_run(run.id),
                            )?;
                        }
                        AcpEvent::Warning { message } => {
                            self.flush(&run, &mut buf, false)?;
                            self.flush(&run, &mut thought_buf, true)?;
                            self.emit(
                                DomainEvent::new(
                                    spec.workspace_id,
                                    EventKind::System {
                                        message: format!("⚠ {message}"),
                                    },
                                )
                                .with_issue(spec.issue_id)
                                .with_run(run.id),
                            )?;
                        }
                        AcpEvent::Finished { stop_reason: r } => {
                            self.flush(&run, &mut buf, false)?;
                            self.flush(&run, &mut thought_buf, true)?;
                            stop_reason = r;
                        }
                    }
                }
                Some(ask) = session.permissions.recv() => {
                    self.flush(&run, &mut buf, false)?;
                    self.flush(&run, &mut thought_buf, true)?;

                    let choices: Vec<PermissionChoice> = ask
                        .options
                        .iter()
                        .map(|o| PermissionChoice {
                            id: o.id.clone(),
                            label: o.name.clone(),
                            kind: map_choice_kind(&o.kind),
                        })
                        .collect();
                    // 先把「待确认」播出去，UI 才能立刻显示卡片
                    self.advance(&mut run, RunStatus::WaitingPermission)?;
                    let (entry_id, future) = {
                        let prompt = PermissionPrompt {
                            entry_id: 0, // 占位，稍后回填
                            request_id: ask.id.to_string(),
                            run_id: run.id,
                            issue_id: spec.issue_id,
                            title: ask.title.clone(),
                            detail: (!ask.tool_call_id.is_empty()).then(|| ask.tool_call_id.clone()),
                            options: choices.clone(),
                        };
                        on_permission(&prompt)
                    };
                    self.emit(
                        DomainEvent::new(
                            spec.workspace_id,
                            EventKind::PermissionRequested {
                                prompt: PermissionPrompt {
                                    entry_id,
                                    request_id: ask.id.to_string(),
                                    run_id: run.id,
                                    issue_id: spec.issue_id,
                                    title: ask.title.clone(),
                                    detail: (!ask.tool_call_id.is_empty()).then(|| ask.tool_call_id.clone()),
                                    options: choices,
                                },
                            },
                        )
                        .with_issue(spec.issue_id)
                        .with_run(run.id),
                    )?;

                    // 这里会 await：人工确认模式下 Agent 就挂在这里等用户点。
                    // 三条路都会给出决策：
                    // 1) 用户点了；2) Agent 退出（连接关闭）；3) 等太久超时。
                    // 后两条是兜底：没有它们，Agent 一挂就再也没人回复这个请求，
                    // 运行会永久停在「待确认」。
                    let mut closed_rx = closed.clone();
                    let mut timed_out = false;
                    let mut run_timed_out = false;
                    let decision = tokio::select! {
                        d = future => d,
                        _ = closed_rx.changed() => PermissionDecision::Cancel,
                        _ = tokio::time::sleep(spec.permission_timeout) => {
                            timed_out = true;
                            PermissionDecision::Cancel
                        }
                        _ = wait_for_deadline(run_deadline) => {
                            run_timed_out = true;
                            PermissionDecision::Cancel
                        }
                    };
                    ask.decide(decision.clone());
                    // 「拒绝一次」在 ACP 里也是选项，不能只看是不是 Select，
                    // 得回查选项 kind 才知道用户到底是批了还是拒了。
                    let approved = decision.is_allow(&ask.options);
                    self.emit(
                        DomainEvent::new(
                            spec.workspace_id,
                            EventKind::PermissionResolved {
                                entry_id,
                                approved,
                                remember: false,
                            },
                        )
                        .with_issue(spec.issue_id)
                        .with_run(run.id),
                    )?;

                    if timed_out {
                        self.emit(
                            DomainEvent::new(
                                spec.workspace_id,
                                EventKind::System {
                                    message: format!(
                                        "⚠ 等待权限确认超时（{}s），本轮按取消收尾",
                                        spec.permission_timeout.as_secs()
                                    ),
                                },
                            )
                            .with_issue(spec.issue_id)
                            .with_run(run.id),
                        )?;
                        return self.finish(
                            run,
                            usage,
                            "cancelled",
                            worktree.as_ref(),
                            Some("权限确认超时".into()),
                        );
                    }
                    if run_timed_out {
                        let message = timeout_message(spec.run_timeout);
                        self.emit(
                            DomainEvent::new(
                                spec.workspace_id,
                                EventKind::System {
                                    message: format!("⚠ {message}"),
                                },
                            )
                            .with_issue(spec.issue_id)
                            .with_run(run.id),
                        )?;
                        return self.finish(
                            run,
                            usage,
                            "timeout",
                            worktree.as_ref(),
                            Some(message),
                        );
                    }
                    self.advance(&mut run, RunStatus::Running)?;
                }
                _ = &mut cancel_fut => {
                    self.flush(&run, &mut buf, false)?;
                    self.flush(&run, &mut thought_buf, true)?;
                    // 直接返回，`session` 在这里被 drop：
                    // ACP 的 Drop 负责关 stdin → SIGTERM → SIGKILL（按进程组），
                    // 所以不需要（也不能）在这里 kill -9。
                    return self.finish(
                        run,
                        usage,
                        "cancelled",
                        worktree.as_ref(),
                        Some("用户取消".into()),
                    );
                }
                _ = wait_for_deadline(run_deadline) => {
                    self.flush(&run, &mut buf, false)?;
                    self.flush(&run, &mut thought_buf, true)?;
                    let message = timeout_message(spec.run_timeout);
                    self.emit(
                        DomainEvent::new(
                            spec.workspace_id,
                            EventKind::System {
                                message: format!("⚠ {message}"),
                            },
                        )
                        .with_issue(spec.issue_id)
                        .with_run(run.id),
                    )?;
                    return self.finish(
                        run,
                        usage,
                        "timeout",
                        worktree.as_ref(),
                        Some(message),
                    );
                }
                res = &mut session.done => {
                    self.flush(&run, &mut buf, false)?;
                    self.flush(&run, &mut thought_buf, true)?;
                    // done 是 Result<Result<AcpOutcome, AcpError>, JoinError>
                    match res {
                        Ok(Ok(outcome)) => {
                            let reason = if stop_reason.is_empty() {
                                outcome.stop_reason
                            } else {
                                stop_reason
                            };
                            run.session_id = Some(outcome.session_id);
                            return self.finish(run, usage, &reason, worktree.as_ref(), None);
                        }
                        Ok(Err(e)) => {
                            return self.finish(
                                run,
                                usage,
                                "agent_exited",
                                worktree.as_ref(),
                                Some(e.to_string()),
                            );
                        }
                        Err(e) => {
                            // JoinError 的原始文案是 tokio 内部的「task N was cancelled」，
                            // 对用户毫无意义。翻成人话，再说清楚下一步该怎么办。
                            let message = if e.is_panic() {
                                "Agent 进程内部崩溃，看运行日志确认现场".to_string()
                            } else {
                                "Agent 进程提前退出，没留下结果（检查启动命令是否可用）"
                                    .to_string()
                            };
                            return self.finish(
                                run,
                                usage,
                                "session_lost",
                                worktree.as_ref(),
                                Some(message),
                            );
                        }
                    }
                }
                else => {
                    self.flush(&run, &mut buf, false)?;
                    self.flush(&run, &mut thought_buf, true)?;
                    return self.finish(
                        run,
                        usage,
                        "session_lost",
                        worktree.as_ref(),
                        Some("会话意外结束".into()),
                    );
                }
            }
        }
    }

    /// 推进运行状态并落库 + 广播。
    fn advance(&self, run: &mut Run, next: RunStatus) -> RunnerResult<()> {
        let from = run.status;
        if !run.transition(next) {
            return Ok(()); // 已经是目标态或非法迁移，静默跳过
        }
        self.store.update_run(run)?;
        self.emit(
            DomainEvent::new(
                run.workspace_id,
                EventKind::RunStatusChanged { run: run.id, from, to: next },
            )
            .with_issue(run.issue_id)
            .with_run(run.id),
        )?;
        Ok(())
    }

    /// 把缓冲里的文本作为一条输出事件落库；缓冲为空时什么都不做。
    fn flush(&self, run: &Run, buf: &mut String, thought: bool) -> RunnerResult<()> {
        if buf.is_empty() {
            return Ok(());
        }
        let text = std::mem::take(buf);
        let kind = if thought {
            EventKind::Thought { text }
        } else {
            EventKind::Output { text }
        };
        self.emit(
            DomainEvent::new(run.workspace_id, kind)
                .with_issue(run.issue_id)
                .with_run(run.id),
        )
    }

    /// 广播事件，并按事件类型顺带写一条运行日志。
    fn emit(&self, event: DomainEvent) -> RunnerResult<()> {
        let log = log_payload(&event.kind);
        let run_id = event.run_id;
        self.store.publish(event)?;
        if let (Some(run_id), Some((kind, payload))) = (run_id, log) {
            self.store.append_log(run_id, kind, &payload)?;
        }
        Ok(())
    }

    fn finish(
        &self,
        mut run: Run,
        usage: Usage,
        stop_reason: &str,
        worktree: Option<&Worktree>,
        error: Option<String>,
    ) -> RunnerResult<RunOutcome> {
        run.usage = usage;
        let diff_stat = worktree.and_then(|w| w.diff_stat().ok());
        let next = match stop_reason {
            "end_turn" => RunStatus::Succeeded,
            // 只有「人主动叫停」才是取消。Agent 崩溃、会话丢失、启动失败
            // 都是失败：混成取消会让人以为是自己的操作，也会让自动重试不触发。
            "cancelled" => RunStatus::Cancelled,
            _ => RunStatus::Failed,
        };
        // 从待确认也可能直接收尾
        if !run.transition(next) {
            let _ = run.transition(RunStatus::Failed);
        }
        if next != RunStatus::Succeeded && error.is_none() {
            run.error = Some(format!("停止原因: {stop_reason}"));
        } else {
            run.error = error;
        }
        self.store.update_run(&run)?;

        self.emit(
            DomainEvent::new(
                run.workspace_id,
                EventKind::RunFinished {
                    ok: run.status == RunStatus::Succeeded,
                    usage,
                    error: run.error.clone(),
                },
            )
            .with_issue(run.issue_id)
            .with_run(run.id),
        )?;

        Ok(RunOutcome {
            issue_id: run.issue_id,
            branch: run.branch.clone(),
            worktree: worktree.map(|w| w.path.clone()),
            usage,
            stop_reason: stop_reason.to_string(),
            diff_stat,
            error: run.error.clone(),
            run,
        })
    }
}

// ------------------------------------------------------------ 辅助

/// 事件 → 运行日志（类型 + 载荷）。不需要进日志的返回 None。
fn log_payload(kind: &EventKind) -> Option<(RunLogKind, Value)> {
    let log_kind = kind.as_log_kind()?;
    let payload = match kind {
        EventKind::Output { text } | EventKind::Thought { text } | EventKind::System { message: text } => {
            json!({ "text": text })
        }
        EventKind::Error { message } => json!({ "text": message }),
        EventKind::ToolCall { call_id, title, tool_kind, status } => json!({
            "call_id": call_id,
            "title": title,
            "kind": tool_kind,
            "status": status,
        }),
        EventKind::PermissionRequested { prompt } => json!({
            "entry_id": prompt.entry_id,
            "title": prompt.title,
            "detail": prompt.detail,
        }),
        EventKind::PermissionResolved { entry_id, approved, remember } => json!({
            "entry_id": entry_id,
            "approved": approved,
            "remember": remember,
        }),
        EventKind::UsageUpdated { usage } => json!({
            "context_tokens": usage.context_tokens,
            "context_window": usage.context_window,
            "cost_ticks": usage.cost_ticks,
        }),
        _ => Value::Null,
    };
    Some((log_kind, payload))
}

fn map_choice_kind(k: &teamai_acp::PermissionOptionKind) -> PermissionChoiceKind {
    use teamai_acp::PermissionOptionKind as K;
    match k {
        K::AllowOnce => PermissionChoiceKind::AllowOnce,
        K::AllowAlways => PermissionChoiceKind::AllowAlways,
        K::RejectOnce => PermissionChoiceKind::RejectOnce,
        K::RejectAlways => PermissionChoiceKind::RejectAlways,
    }
}

fn parse_tool_status(s: &str) -> ToolCallStatus {
    match s.to_ascii_lowercase().replace(['-', ' '], "_").as_str() {
        "pending" => ToolCallStatus::Pending,
        "completed" | "done" | "success" => ToolCallStatus::Completed,
        "failed" | "error" | "cancelled" | "canceled" => ToolCallStatus::Failed,
        _ => ToolCallStatus::InProgress,
    }
}

/// 等到运行截止时间；没设超时就永远不醒。
async fn wait_for_deadline(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending::<()>().await,
    }
}

/// 超时提示文案。默认 3600 秒显示成「60 分钟」之类的人话。
fn timeout_message(limit: Option<Duration>) -> String {
    let Some(limit) = limit else {
        return "运行超时，已停止".into();
    };
    let secs = limit.as_secs();
    let label = if secs >= 3600 && secs % 3600 == 0 {
        format!("{} 小时", secs / 3600)
    } else if secs >= 60 && secs % 60 == 0 {
        format!("{} 分钟", secs / 60)
    } else {
        format!("{secs} 秒")
    };
    format!("运行超过 {label} 未结束，已超时停止")
}

/// 提示词 = 技能清单 + 系统提示 + 任务标题正文。
///
/// 技能成功写成原生 `SKILL.md` 时只列技能名、描述与路径；写入失败则回退到
/// 整段正文注入，保证技能仍然可用。
fn build_prompt(spec: &RunSpec, native_skills: Option<&skills::MaterializedSkills>) -> String {
    let mut p = String::new();
    if !spec.skills.is_empty() {
        match native_skills {
            Some(native) if !native.files.is_empty() => p.push_str(&native.prompt_block()),
            _ => {
                p.push_str("# 技能\n\n");
                for skill in &spec.skills {
                    p.push_str(&format!("## {}\n\n{}\n\n---\n\n", skill.name, skill.body.trim()));
                }
            }
        }
    }
    if !spec.docs.is_empty() {
        p.push_str("# 项目文档\n\n");
        for doc in &spec.docs {
            p.push_str(doc.trim());
            p.push_str("\n\n---\n\n");
        }
    }
    if let Some(s) = spec.system_prompt.as_deref() {
        let s = s.trim();
        if !s.is_empty() {
            p.push_str(s);
            p.push_str("\n\n");
        }
    }
    p.push_str("# 任务\n\n");
    p.push_str(spec.title.trim());
    if !spec.body.trim().is_empty() {
        p.push_str("\n\n## 需求\n\n");
        p.push_str(spec.body.trim());
    }
    if let Some(h) = spec.handoff.as_deref() {
        let h = h.trim();
        if !h.is_empty() {
            p.push_str("\n\n## 接力上下文（任务评论）\n\n");
            p.push_str(h);
        }
    }
    if let Some(s) = spec.squad.as_deref() {
        let s = s.trim();
        if !s.is_empty() {
            p.push_str("\n\n## 小队\n\n");
            p.push_str(s);
        }
    }
    p.push_str("\n\n完成后请给出改动摘要。\n");
    p
}

/// 累积多少字符后立即落一条输出事件。
///
/// ACP 的 Agent 按词/字符切片推流（实测 mcode 每片常为 1–5 个字符）。
/// 逐片落库会让事件表膨胀、UI 逐词刷屏，因此这里合并成整段再落一条。
const FLUSH_CHARS: usize = 200;

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> RunSpec {
        RunSpec {
            run_id: RunId::new(),
            workspace_id: WorkspaceId::new(),
            issue_id: IssueId::new(),
            branch_key: "TEAM-1".into(),
            title: "修 bug".into(),
            body: "复现步骤".into(),
            handoff: None,
            skills: vec![SkillContext {
                name: "写测试".into(),
                description: "先写测试".into(),
                body: "先写测试".into(),
            }],
            docs: Vec::new(),
            squad: None,
            system_prompt: Some("你是 Rust 工程师".into()),
            provider: ProviderSpec::new("fake", "true"),
            model: None,
            thinking_level: None,
            mcp_config: None,
            repo: PathBuf::from("/tmp"),
            worktree_root: PathBuf::from("/tmp/wt"),
            permission_timeout: Duration::from_secs(1),
            run_timeout: None,
            resume_session: None,
            cancel: None,
        }
    }

    #[test]
    fn prompt_includes_skills_and_body() {
        let p = build_prompt(&spec(), None);
        assert!(p.contains("先写测试"));
        assert!(p.contains("你是 Rust 工程师"));
        assert!(p.contains("修 bug"));
        assert!(p.contains("复现步骤"));
    }

    #[test]
    fn prompt_原生模式只列技能清单不内联正文() {
        let mut s = spec();
        s.skills = vec![SkillContext {
            name: "Review Code".into(),
            description: "检查代码".into(),
            body: "只在这里出现的技能正文".into(),
        }];
        let dir = std::env::temp_dir().join(format!(
            "teamai-runner-prompt-{}-{}",
            std::process::id(),
            teamai_core::time::now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let native = skills::MaterializedSkills::materialize(&dir, "claude", &s.skills).unwrap();
        let p = build_prompt(&s, Some(&native));
        assert!(p.contains("# 可用技能（原生 SKILL.md）"), "{p}");
        assert!(p.contains("`review-code`"), "{p}");
        assert!(p.contains("`.claude/skills/review-code/SKILL.md`"), "{p}");
        assert!(p.contains("检查代码"), "{p}");
        assert!(!p.contains("只在这里出现的技能正文"), "{p}");
        drop(native);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn prompt_包含接力上下文() {
        let mut s = spec();
        s.handoff = Some("小甲：接口改好了，前端你来接".into());
        let p = build_prompt(&s, None);
        assert!(p.contains("## 接力上下文（任务评论）"));
        assert!(p.contains("小甲：接口改好了，前端你来接"));
    }

    #[test]
    fn prompt_包含小队上下文() {
        let mut s = spec();
        s.squad = Some("你属于小队「后端」。\n队长：小甲".into());
        let p = build_prompt(&s, None);
        assert!(p.contains("## 小队"));
        assert!(p.contains("你属于小队「后端」"));
    }

    #[test]
    fn prompt_skips_empty_parts() {
        let mut s = spec();
        s.skills.clear();
        s.docs.clear();
        s.system_prompt = Some("   ".into());
        let p = build_prompt(&s, None);
        assert!(!p.contains("# 技能"));
        // 只有任务段
        assert!(p.starts_with("# 任务"));
    }

    #[test]
    fn prompt_包含项目文档() {
        let mut s = spec();
        s.docs = vec!["## 架构\n\n前端只读 SQLite".into()];
        let p = build_prompt(&s, None);
        assert!(p.contains("# 项目文档"), "{p}");
        assert!(p.contains("## 架构\n\n前端只读 SQLite"), "{p}");
        // 文档在任务正文之前，技能/系统提示之后
        assert!(p.find("# 项目文档").unwrap() < p.find("# 任务").unwrap());
    }

    #[test]
    fn tool_status_is_normalized() {
        assert_eq!(parse_tool_status("in_progress"), ToolCallStatus::InProgress);
        assert_eq!(parse_tool_status("in-progress"), ToolCallStatus::InProgress);
        assert_eq!(parse_tool_status("completed"), ToolCallStatus::Completed);
        assert_eq!(parse_tool_status("FAILED"), ToolCallStatus::Failed);
        assert_eq!(parse_tool_status("whatever"), ToolCallStatus::InProgress);
    }

    #[test]
    fn output_events_become_logs() {
        let (kind, payload) = log_payload(&EventKind::Output { text: "hi".into() }).unwrap();
        assert_eq!(kind, RunLogKind::Text);
        assert_eq!(payload["text"], "hi");

        // 状态类事件不写日志
        assert!(log_payload(&EventKind::RunQueued { run: RunId::new() }).is_none());
    }
}
