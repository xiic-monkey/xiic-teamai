//! 远程派发：把任务交给另一台机器上的 daemon 执行。
//!
//! 与本机派发的区别只有两点：
//! 1. 本机派发后立刻 spawn runner；远程派发只建运行记录，把 [`RunRequest`] 交给
//!    server 的 runtime 通道发出去。
//! 2. 结果不是从 runner 直接拿到，而是等 daemon 回传 [`RunReport`] 后由
//!    [`Team::apply_run_report`] 落库、推进任务状态、发通知。
//!
//! 状态机、事件、收件箱全都复用本机那套，所以「任务自动进待评审」在两种
//! runtime 上表现一致——这是远程链路可用的前提。

use teamai_core::agent::{AgentStatus, Runtime, RuntimeApp, RuntimeKind, RuntimeStatus};
use teamai_core::event::{DomainEvent, EventKind};
use teamai_core::exec::{Run, RunStatus};
use teamai_core::ids::{AgentId, IssueId, RuntimeId};
use teamai_core::issue::Issue;
use teamai_core::org::SkillContext;
use teamai_core::time::now_ms;
use teamai_core::wire::{RunReport, RunRequest};
use teamai_core::workflow::StateCategory;
use std::sync::Arc;

use crate::{ServiceError, ServiceResult, Team};

impl Team {
    // ------------------------------------------------------------ 运行时注册

    /// 远程 daemon 连上来时调用：登记（或更新）它的 runtime 记录并标记在线。
    ///
    /// `runtime_id` 由 daemon 自己给（可用 `--runtime-id` 固定），这样重连、
    /// 重启都不会把同一台机器登记成好几条。没给就新建。
    pub fn register_runtime(
        &self,
        runtime_id: Option<RuntimeId>,
        name: &str,
        host: &str,
        providers: &[String],
    ) -> ServiceResult<Runtime> {
        let workspace_id = self.workspace().id;
        let existing = match runtime_id {
            Some(id) => self.store().get_runtime(id)?,
            None => None,
        };
        let runtime = match existing {
            Some(mut r) => {
                r.name = name.to_string();
                r.host = host.to_string();
                r.kind = RuntimeKind::Remote;
                r.status = RuntimeStatus::Online;
                r.last_seen_at = now_ms();
                self.store().update_runtime(&r)?;
                r
            }
            None => {
                let now = now_ms();
                let r = Runtime {
                    id: runtime_id.unwrap_or_default(),
                    workspace_id,
                    name: name.to_string(),
                    kind: RuntimeKind::Remote,
                    host: host.to_string(),
                    status: RuntimeStatus::Online,
                    last_seen_at: now,
                    created_at: now,
                };
                self.store().insert_runtime(&r)?;
                r
            }
        };

        // 探测到的 provider 一并记下，`/api/runtimes` 才能告诉人这台机器能跑什么
        for provider in providers {
            let _ = self.store().upsert_runtime_app(&RuntimeApp {
                runtime_id: runtime.id,
                provider: provider.clone(),
                version: String::new(),
                path: None,
                detected_at: now_ms(),
            });
        }

        let _ = self.store().publish(
            DomainEvent::new(
                workspace_id,
                EventKind::RuntimeStatusChanged {
                    runtime: runtime.id,
                    status: RuntimeStatus::Online,
                },
            ),
        );
        Ok(runtime)
    }

    /// 掉线：标离线并广播，界面上的「在线」才不会一直挂着。
    pub fn mark_runtime(&self, runtime_id: RuntimeId, status: RuntimeStatus) -> ServiceResult<()> {
        self.store().set_runtime_status(runtime_id, status)?;
        let _ = self.store().publish(DomainEvent::new(
            self.workspace().id,
            EventKind::RuntimeStatusChanged {
                runtime: runtime_id,
                status,
            },
        ));
        Ok(())
    }

    pub fn runtimes(&self) -> ServiceResult<Vec<Runtime>> {
        Ok(self.store().list_runtimes(self.workspace().id)?)
    }

    // ------------------------------------------------------------ 派发

    /// 建一条交给远程 runtime 的运行，返回要发给 daemon 的规格。
    ///
    /// 这里**不 spawn 任何东西**：执行在对面机器上。任务进「执行中」、
    /// 智能体标记繁忙，与 `dispatch` 保持一致，人看到的进度条才不会有差别。
    pub fn prepare_remote_run(
        &self,
        issue_id: IssueId,
        agent_id: AgentId,
        runtime_id: RuntimeId,
    ) -> ServiceResult<RunRequest> {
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
        self.store()
            .get_runtime(runtime_id)?
            .ok_or_else(|| ServiceError::not_found("运行时", runtime_id))?;

        let states = self.states()?;
        let current = states
            .iter()
            .find(|s| s.id == issue.state_id)
            .ok_or_else(|| ServiceError::not_found("状态列", issue.state_id))?;
        if current.category != StateCategory::InProgress {
            self.move_issue_to(issue_id, StateCategory::InProgress)?;
        }

        let branch_key = self.branch_key(&issue);
        let mut run = Run::new(self.workspace().id, issue_id, agent_id);
        run.runtime_id = Some(runtime_id);
        run.branch = Some(branch_key.clone());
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

        let (handoff, skills, docs) = self.prompt_context(&issue)?;
        let resume_session = self.resume_session_for(issue_id, agent_id, run.id)?;
        let handoff = self.attach_followups(issue_id, agent_id, run.id, handoff)?;
        Ok(RunRequest {
            run_id: run.id,
            workspace_id: self.workspace().id,
            issue_id,
            agent_id,
            branch_key,
            title: issue.title.clone(),
            body: issue.body.clone(),
            handoff,
            skills,
            docs,
            squad: self.squad_context(&issue),
            system_prompt: Some(agent.system_prompt.clone()).filter(|s| !s.trim().is_empty()),
            provider: agent.provider.clone(),
            model: agent.model.clone(),
            thinking_level: agent.thinking_level.clone(),
            mcp_config: agent.mcp_config.clone(),
            permission_timeout_secs: self.permission_timeout().as_secs(),
            run_timeout_secs: self.run_timeout().as_secs(),
            resume_session,
        })
    }

    /// 收到 daemon 回传的结果：日志落库、运行收尾、任务进评审、发通知。
    pub fn apply_run_report(self: &Arc<Self>, report: RunReport) -> ServiceResult<()> {
        let run_id = report.run.id;
        let issue_id = report.run.issue_id;

        for entry in &report.logs {
            self.store().append_log(run_id, entry.kind, &entry.payload)?;
        }

        let before = self.store().get_run(run_id)?;
        let mut incoming = report.run;
        // runtime_id 是服务端的事实（哪台机器该跑这条），不信远端回传的空值
        if incoming.runtime_id.is_none() {
            incoming.runtime_id = before.as_ref().and_then(|r| r.runtime_id);
        }
        self.store().update_run(&incoming)?;

        if let Some(prev) = before
            && prev.status != incoming.status
        {
            let _ = self.store().publish(
                DomainEvent::new(
                    self.workspace().id,
                    EventKind::RunStatusChanged {
                        run: run_id,
                        from: prev.status,
                        to: incoming.status,
                    },
                )
                .with_issue(issue_id)
                .with_run(run_id),
            );
        }

        let ok = incoming.status == RunStatus::Succeeded;
        let hidden = self
            .issue(issue_id)
            .map(|issue| issue.hidden)
            .unwrap_or(false);
        // 与 `finalize` 同一条规则：成功进「待评审」，失败/取消留在执行中等人处理
        if ok && !hidden {
            let _ = self.move_issue_to(issue_id, StateCategory::InReview);
        }
        let _ = self.store().publish(
            DomainEvent::new(
                self.workspace().id,
                EventKind::RunFinished {
                    ok,
                    usage: incoming.usage,
                    error: incoming.error.clone(),
                },
            )
            .with_issue(issue_id)
            .with_run(run_id),
        );
        if hidden {
            if let Err(e) = self.finish_chat_run(
                issue_id,
                &incoming,
                ok,
                incoming.error.as_deref(),
            ) {
                tracing::warn!(issue = %issue_id, error = %e, "远程私聊回复落库失败");
            }
        } else {
            self.notify_result(issue_id, run_id, ok, incoming.error.as_deref());
        }
        self.store()
            .set_agent_status(incoming.agent_id, AgentStatus::Idle)?;
        self.settle_followups(incoming.agent_id, run_id, ok);
        Ok(())
    }

    // ------------------------------------------------------------ 提示词素材

    /// 交接评论 + 启用技能 + 项目文档。本机与远程派发拼提示词时要的同一份素材。
    pub(crate) fn prompt_context(
        &self,
        issue: &Issue,
    ) -> ServiceResult<(Option<String>, Vec<SkillContext>, Vec<String>)> {
        let handoff = self
            .store()
            .list_comments(issue.id, 3)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|c| {
                let who = c
                    .author
                    .and_then(|m| {
                        self.members()
                            .ok()?
                            .into_iter()
                            .find(|x| x.id == m)
                            .map(|x| x.name.clone())
                    })
                    .unwrap_or_else(|| "同事".into());
                Some(format!("{who}：{}", c.body.trim()))
            })
            .collect::<Vec<_>>()
            .join("\n\n");
        let mut docs = match issue.project_id {
            Some(project_id) => {
                let mut out = Vec::new();
                if let Ok(project) = self.project(project_id) {
                    let has_repo_line = project
                        .repo_url
                        .as_deref()
                        .map(|u| !u.trim().is_empty())
                        .unwrap_or(false);
                    if !project.description.trim().is_empty() || has_repo_line {
                        let mut lines = Vec::new();
                        if !project.description.trim().is_empty() {
                            lines.push(format!("项目说明：{}", project.description.trim()));
                        }
                        if let Some(url) = project
                            .repo_url
                            .as_deref()
                            .filter(|u| !u.trim().is_empty())
                        {
                            lines.push(format!("仓库地址：{}", url.trim()));
                        }
                        lines.push(format!("版本控制：{}", project.vcs.label()));
                        lines.push(format!("默认分支：{}", project.default_branch.trim()));
                        out.push(format!(
                            "## 项目上下文：{}\n\n{}",
                            project.name,
                            lines.join("\n")
                        ));
                    }
                }
                out.extend(
                    self.project_docs(project_id)
                        .unwrap_or_default()
                        .into_iter()
                        .map(|d| format!("## {}\n\n{}", d.title.trim(), d.body.trim())),
                );
                out
            }
            None => Vec::new(),
        };
        let projects = self.projects().unwrap_or_default();
        let states = self.states().unwrap_or_default();
        let issue_key = |i: &Issue| {
            projects
                .iter()
                .find(|p| Some(p.id) == i.project_id)
                .map(|p| p.issue_key(i.number))
                .unwrap_or_else(|| format!("#{}", i.number))
        };
        let state_name = |i: &Issue| {
            states
                .iter()
                .find(|s| s.id == i.state_id)
                .map(|s| s.name.clone())
                .unwrap_or_default()
        };
        if let Some(parent_id) = issue.parent
            && let Ok(parent) = self.issue(parent_id)
        {
            let body = parent.body.trim();
            docs.push(format!(
                "## 父任务 {}：{}\n\n状态：{}\n\n{}",
                issue_key(&parent),
                parent.title.trim(),
                state_name(&parent),
                if body.is_empty() { "（无描述）" } else { body }
            ));
            let siblings: Vec<Issue> = self
                .issues(&teamai_store::IssueFilter::default())
                .unwrap_or_default()
                .into_iter()
                .filter(|i| i.parent == Some(parent.id) && i.id != issue.id)
                .collect();
            if !siblings.is_empty() {
                let lines: Vec<String> = siblings
                    .iter()
                    .map(|s| {
                        format!(
                            "- {} {}（{}）",
                            issue_key(s),
                            s.title.trim(),
                            state_name(s)
                        )
                    })
                    .collect();
                docs.push(format!("## 父任务下的其他子任务\n\n{}", lines.join("\n")));
            }
        }
        let children: Vec<Issue> = self
            .issues(&teamai_store::IssueFilter::default())
            .unwrap_or_default()
            .into_iter()
            .filter(|i| i.parent == Some(issue.id))
            .collect();
        if !children.is_empty() {
            let lines: Vec<String> = children
                .iter()
                .map(|c| {
                    format!(
                        "- {} {}（{}）",
                        issue_key(c),
                        c.title.trim(),
                        state_name(c)
                    )
                })
                .collect();
            docs.push(format!("## 子任务\n\n{}", lines.join("\n")));
        }
        if let Ok(relations) = self.issue_relations(issue.id) {
            let mut lines = Vec::new();
            for relation in relations {
                if let Ok(other) = self.issue(relation.to) {
                    lines.push(format!(
                        "- {} {} {}（{}）",
                        relation.kind.label(),
                        issue_key(&other),
                        other.title.trim(),
                        state_name(&other)
                    ));
                }
            }
            if !lines.is_empty() {
                docs.push(format!("## 关联任务\n\n{}", lines.join("\n")));
            }
        }
        Ok((
            Some(handoff).filter(|s| !s.is_empty()),
            self.render_skills()?,
            docs,
        ))
    }

    /// 交付分支名：有项目短码就用 `短码-编号`，否则 `T-编号`。
    pub(crate) fn branch_key(&self, issue: &Issue) -> String {
        if issue.hidden {
            // 隐藏任务是私聊的运行载体，没有用户可见编号；
            // 用任务 id 尾段做稳定标识，避免不同私聊共用同一个 worktree。
            let raw = issue.id.to_string();
            let tail: String = raw.chars().rev().take(8).collect::<Vec<_>>().into_iter().rev().collect();
            return format!("chat-{tail}");
        }
        match issue
            .project_id
            .and_then(|p| self.project(p).ok())
        {
            Some(p) => p.issue_key(issue.number),
            None => format!("T-{}", issue.number),
        }
    }

    /// 派发没送出去（daemon 刚好断线）：把运行收成失败。
    ///
    /// 不这样做的话，任务会停在「执行中」、智能体一直显示繁忙，
    /// 而实际上根本没有进程在跑——这比直接报错更难排查。
    pub fn fail_pending_run(&self, run_id: teamai_core::ids::RunId, why: &str) -> ServiceResult<()> {
        let Some(mut run) = self.store().get_run(run_id)? else {
            return Ok(());
        };
        if !run.status.is_terminal() {
            run.transition(RunStatus::Failed);
        }
        run.error = Some(why.to_string());
        self.store().update_run(&run)?;
        let _ = self.store().release_followups(run_id);
        let _ = self.store().publish(
            DomainEvent::new(
                self.workspace().id,
                EventKind::RunFinished {
                    ok: false,
                    usage: run.usage,
                    error: Some(why.to_string()),
                },
            )
            .with_issue(run.issue_id)
            .with_run(run_id),
        );
        let hidden = self
            .issue(run.issue_id)
            .map(|issue| issue.hidden)
            .unwrap_or(false);
        if hidden {
            if let Err(e) =
                self.finish_chat_run(run.issue_id, &run, false, Some(why))
            {
                tracing::warn!(issue = %run.issue_id, error = %e, "私聊失败回复落库失败");
            }
        } else {
            self.notify_result(run.issue_id, run_id, false, Some(why));
        }
        self.store()
            .set_agent_status(run.agent_id, AgentStatus::Idle)?;
        Ok(())
    }

    /// 运行所属的远程 runtime（取消时用来决定把消息发给谁）。
    pub fn runtime_of_run(&self, run_id: teamai_core::ids::RunId) -> Option<RuntimeId> {
        self.store()
            .get_run(run_id)
            .ok()
            .flatten()
            .and_then(|r| r.runtime_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{NewIssue, TeamConfig};

    #[test]
    fn prompt_context_包含项目文档() {
        let dir = std::env::temp_dir().join(format!(
            "teamai-prompt-docs-{}-{}",
            std::process::id(),
            now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let team = Team::bootstrap(
            dir.join("t.db"),
            TeamConfig {
                repo: dir.clone(),
                worktree_root: dir.join("worktrees"),
                ..Default::default()
            },
        )
        .unwrap();
        let project = team.projects().unwrap().into_iter().next().unwrap();
        team.create_project_doc(teamai_core::project::ProjectDoc::new(
            project.id,
            "架构说明",
            "前端只读 SQLite",
        ))
        .unwrap();
        let issue = team
            .create_issue(NewIssue::new("任务").project(project.id))
            .unwrap();

        let (_handoff, _skills, docs) = team.prompt_context(&issue).unwrap();
        assert_eq!(docs.len(), 1);
        assert!(docs[0].contains("架构说明"));
        assert!(docs[0].contains("前端只读 SQLite"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn prompt_context_包含项目仓库与说明() {
        let dir = std::env::temp_dir().join(format!(
            "teamai-prompt-project-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let team = Team::bootstrap(
            dir.join("t.db"),
            TeamConfig {
                repo: dir.clone(),
                worktree_root: dir.join("worktrees"),
                ..Default::default()
            },
        )
        .unwrap();
        let mut project = teamai_core::project::Project::new(team.workspace().id, "后端", "API");
        project.description = "服务端仓库".into();
        project.repo_url = Some("https://github.com/acme/backend".into());
        let project = team.create_project(project).unwrap();
        team.create_project_doc(teamai_core::project::ProjectDoc::new(
            project.id,
            "架构说明",
            "模块划分",
        ))
        .unwrap();
        let issue = team
            .create_issue(NewIssue::new("任务").project(project.id))
            .unwrap();
        let (_handoff, _skills, docs) = team.prompt_context(&issue).unwrap();
        assert_eq!(docs.len(), 2);
        let project_ctx = &docs[0];
        assert!(project_ctx.contains("## 项目上下文：后端"), "{project_ctx}");
        assert!(project_ctx.contains("项目说明：服务端仓库"), "{project_ctx}");
        assert!(
            project_ctx.contains("仓库地址：https://github.com/acme/backend"),
            "{project_ctx}"
        );
        assert!(project_ctx.contains("版本控制：GitHub"), "{project_ctx}");
        assert!(project_ctx.contains("默认分支：main"), "{project_ctx}");
        assert!(docs[1].contains("架构说明"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn prompt_context_包含父子任务与关联任务() {
        let dir = std::env::temp_dir().join(format!(
            "teamai-prompt-hierarchy-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let team = Team::bootstrap(
            dir.join("t.db"),
            TeamConfig {
                repo: dir.clone(),
                worktree_root: dir.join("worktrees"),
                ..Default::default()
            },
        )
        .unwrap();
        let parent = team
            .create_issue(NewIssue::new("父任务").body("父任务背景说明"))
            .unwrap();
        let mut child_new = NewIssue::new("子任务").body("子任务描述");
        child_new.parent = Some(parent.id);
        let child = team.create_issue(child_new).unwrap();
        let mut sibling_new = NewIssue::new("姐妹任务");
        sibling_new.parent = Some(parent.id);
        team.create_issue(sibling_new).unwrap();
        let blocker = team.create_issue(NewIssue::new("前置任务")).unwrap();
        team.add_issue_relation(
            child.id,
            blocker.id,
            teamai_core::issue::RelationKind::BlockedBy,
        )
        .unwrap();

        let (_handoff, _skills, child_docs) = team.prompt_context(&child).unwrap();
        let joined = child_docs.join("\n");
        assert!(joined.contains("## 父任务"), "{joined}");
        assert!(joined.contains("父任务背景说明"), "{joined}");
        assert!(joined.contains("## 父任务下的其他子任务"), "{joined}");
        assert!(joined.contains("姐妹任务"), "{joined}");
        assert!(joined.contains("## 关联任务"), "{joined}");
        assert!(joined.contains("被阻塞"), "{joined}");
        assert!(joined.contains("前置任务"), "{joined}");

        let (_handoff, _skills, parent_docs) = team.prompt_context(&parent).unwrap();
        let parent_joined = parent_docs.join("\n");
        assert!(parent_joined.contains("## 子任务"), "{parent_joined}");
        assert!(parent_joined.contains("子任务"), "{parent_joined}");
        assert!(parent_joined.contains("姐妹任务"), "{parent_joined}");
        assert!(!parent_joined.contains("## 父任务"), "{parent_joined}");
        let _ = std::fs::remove_dir_all(dir);
    }
}
