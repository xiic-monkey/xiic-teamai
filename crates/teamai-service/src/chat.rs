//! 聊天：不建任务也能把话说清楚，或者顺手把活派出去。
//!
//! 与评论的区别是「归属」：评论挂在某个任务下，聊天挂在工作区下。
//! 因此这里不需要先有任务，`@某个智能体` 时才会真的建一条任务去跑，
//! 保证「随口一说」不会默默烧掉一次模型调用。

use crate::{ServiceError, ServiceResult, Team};
use std::sync::Arc;
use teamai_core::agent::AgentStatus;
use teamai_core::automation::{ChatMessage, ChatThread};
use teamai_core::collab::{InboxItem, InboxKind};
use teamai_core::event::{DomainEvent, EventKind};
use teamai_core::exec::{Run, RunLogKind, RunStatus};
use teamai_core::ids::{AgentId, ChatThreadId, IssueId, ProjectId};
use teamai_core::issue::{Comment, Issue};
use teamai_core::workflow::StateCategory;

impl Team {
    /// 工作区里的所有会话，最近有动静的排前面。
    pub fn threads(&self) -> ServiceResult<Vec<ChatThread>> {
        let me = self.me().id;
        Ok(self
            .store()
            .list_threads(self.workspace().id)?
            .into_iter()
            // 共享会话没有 owner；私聊即使 owner 被删除变成 NULL，也不会退化成公开会话。
            .filter(|t| (t.owner.is_none() && !t.is_direct()) || t.owner == Some(me))
            .collect())
    }

    pub fn thread(&self, id: ChatThreadId) -> ServiceResult<ChatThread> {
        self.threads()?
            .into_iter()
            .find(|t| t.id == id)
            .ok_or_else(|| ServiceError::not_found("会话", id))
    }

    /// 一个会话里的消息，按时间正序（方便从头读）。
    pub fn messages(&self, thread: ChatThreadId, limit: usize) -> ServiceResult<Vec<ChatMessage>> {
        let _ = self.thread(thread)?;
        let mut messages = self.store().list_chat_messages(thread, limit)?;
        // 库里按时间倒序取最近 N 条，这里翻正，读起来才顺
        messages.reverse();
        Ok(messages)
    }

    pub fn create_thread(&self, title: impl Into<String>) -> ServiceResult<ChatThread> {
        let title = title.into();
        let title = title.trim().to_string();
        if title.is_empty() {
            return Err(ServiceError::invalid("给会话起个字，方便以后找"));
        }
        let thread = ChatThread::new(self.workspace().id, title);
        self.store().insert_thread(&thread)?;
        self.store().publish(DomainEvent::new(
            self.workspace().id,
            EventKind::ChatThreadCreated { thread: thread.id },
        ))?;
        Ok(thread)
    }

    /// 新建一个仅自己可见的 1:1 私聊。消息会直接交给对端智能体回复，
    /// 不创建任何用户可见的任务。
    pub fn create_direct_thread(
        &self,
        agent_id: AgentId,
        title: Option<&str>,
        project_id: Option<ProjectId>,
    ) -> ServiceResult<ChatThread> {
        let agent = self
            .store()
            .get_agent(agent_id)?
            .ok_or_else(|| ServiceError::not_found("智能体", agent_id))?;
        if agent.status == AgentStatus::Disabled {
            return Err(ServiceError::invalid(format!("{} 已停用", agent.name)));
        }
        // 1:1 私聊先按工作区上下文运行，不隐式绑定到某个项目；
        // 这样不会绕过项目访问白名单，也不会把聊天混进项目统计。
        let project_id = match project_id {
            Some(id) => {
                let _ = self.project(id)?;
                Some(id)
            }
            None => None,
        };
        let agent_member = self
            .store()
            .member_for_agent(agent.id)?
            .ok_or_else(|| ServiceError::invalid(format!("智能体 {} 没有对应的成员", agent.name)))?;

        let todo = self.state_of_category(StateCategory::Todo)?;
        // 隐藏任务只承载私聊运行：编号固定为 0，不占用用户任务的编号，
        // 任务列表、看板、搜索与统计都会跳过它。
        let mut issue = Issue::new(
            self.workspace().id,
            project_id,
            0,
            format!("与 {} 的 1:1 私聊", agent.name),
            todo,
        );
        issue.body = "这是一段仅拥有者可见的 1:1 私聊。".into();
        issue.assignee = Some(agent_member.id);
        issue.creator = Some(self.me().id);
        issue.hidden = true;
        issue.position = 0.0;
        self.store().insert_issue(&mut issue)?;

        let title = title
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("与 {} 的私聊", agent.name));
        let mut thread = ChatThread::new(self.workspace().id, title);
        thread.owner = Some(self.me().id);
        thread.agent_id = Some(agent.id);
        thread.issue_id = Some(issue.id);
        thread.project_id = project_id;
        thread.participants = vec![self.me().id];
        if agent_member.id != self.me().id {
            thread.participants.push(agent_member.id);
        }
        self.store().insert_thread(&thread)?;
        self.store().publish(
            DomainEvent::new(
                self.workspace().id,
                EventKind::ChatThreadCreated { thread: thread.id },
            )
            .with_private_to(self.me().id),
        )?;
        Ok(thread)
    }

    /// 改会话标题，不改变最近活跃排序。
    pub fn rename_thread(
        &self,
        id: ChatThreadId,
        title: impl Into<String>,
    ) -> ServiceResult<ChatThread> {
        let title = title.into().trim().to_string();
        if title.is_empty() {
            return Err(ServiceError::invalid("会话标题不能为空"));
        }
        let mut thread = self.thread(id)?;
        thread.title = title;
        self.store().update_thread(&thread)?;
        Ok(thread)
    }

    /// 删除会话及其消息（外键级联）。
    pub fn delete_thread(&self, id: ChatThreadId) -> ServiceResult<()> {
        let thread = self.thread(id)?;
        if self.thread_active_run(id)?.is_some() {
            return Err(ServiceError::invalid(
                "智能体正在回复这条私聊，先停止再删除",
            ));
        }
        if !self.store().delete_thread(id)? {
            return Err(ServiceError::not_found("会话", id));
        }
        // 私聊背后的隐藏任务一并清理，运行/日志/评论随外键级联删除。
        if let Some(issue_id) = thread.issue_id
            && let Some(issue) = self.store().get_issue(issue_id)?
            && issue.hidden
        {
            let _ = self.store().delete_issue(issue_id)?;
        }
        Ok(())
    }

    /// 发一条消息。`@人` 进对方收件箱；`@智能体` 顺手建任务并派出去。
    pub fn send_message(
        self: &std::sync::Arc<Self>,
        thread: ChatThreadId,
        body: impl Into<String>,
    ) -> ServiceResult<ChatMessage> {
        let body = body.into();
        if body.trim().is_empty() {
            return Err(ServiceError::invalid("消息不能为空"));
        }
        let mut thread = self.thread(thread)?;
        let message = ChatMessage::new(thread.id, Some(self.me().id), body.clone());
        self.store().insert_chat_message(&message)?;

        // 会话按最近活跃排序，发完就顶上去
        thread.updated_at = message.created_at;
        if !thread.participants.contains(&self.me().id) {
            thread.participants.push(self.me().id);
        }
        self.store().update_thread(&thread)?;
        let mut event = DomainEvent::new(
            self.workspace().id,
            EventKind::ChatMessageAdded {
                thread: thread.id,
                message: message.id,
                author: Some(self.me().id),
            },
        );
        if let Some(owner) = thread.owner {
            event = event.with_private_to(owner);
        }
        self.store().publish(event)?;

        if !thread.is_direct() {
            let members = self.members()?;
            for member in message.mentions(&members) {
                if member == self.me().id {
                    continue;
                }
                let is_agent = members.iter().any(|m| m.id == member && m.is_agent());
                if is_agent {
                    continue; // 智能体由调用方通过 `dispatch_from_chat` 显式接活
                }
                self.deliver_inbox(
                    InboxItem::new(
                        self.workspace().id,
                        member,
                        InboxKind::Mentioned,
                        format!("{} 在「{}」里提到了你", self.me().name, thread.title),
                    ),
                )?;
            }
        }
        if thread.is_direct() {
            self.relay_direct_message(&thread, &message)?;
        }
        Ok(message)
    }

    /// 私聊消息自动交给对端智能体：复用评论接力与运行中追加队列，
    /// 不要求用户手写 `@智能体`。
    fn relay_direct_message(
        self: &Arc<Self>,
        thread: &ChatThread,
        message: &ChatMessage,
    ) -> ServiceResult<()> {
        let (Some(issue_id), Some(agent_id)) = (thread.issue_id, thread.agent_id) else {
            return Ok(());
        };
        let issue = self.issue(issue_id)?;
        if !issue.hidden {
            return Ok(());
        }
        let Some(agent) = self.store().get_agent(agent_id)? else {
            return Ok(());
        };
        self.sync_chat_issue(thread)?;
        // 内部评论只用于触发接力/排队，不广播、不发收件箱；对话本身在 ChatMessage 里。
        let comment = Comment::new(
            issue_id,
            Some(self.me().id),
            format!("@{}\n{}", agent.name, message.body),
        );
        self.store().insert_comment(&comment)?;
        let report = self.relay_mentions_report(issue_id, &comment)?;
        if report.dispatched.is_empty() && report.queued.is_empty() {
            let mut thread = thread.clone();
            let notice = ChatMessage::new(
                thread.id,
                None,
                "暂时无法派给智能体，请检查智能体状态与运行配置",
            );
            self.store().insert_chat_message(&notice)?;
            thread.updated_at = notice.created_at;
            self.store().update_thread(&thread)?;
            let mut event = DomainEvent::new(
                self.workspace().id,
                EventKind::ChatMessageAdded {
                    thread: thread.id,
                    message: notice.id,
                    author: None,
                },
            );
            if let Some(owner) = thread.owner {
                event = event.with_private_to(owner);
            }
            self.store().publish(event)?;
        }
        Ok(())
    }

    /// 把一条聊天消息当成任务派给智能体。
    ///
    /// 这是「不建任务就把活派出去」的落地：消息本身仍是聊天记录，
    /// 同时生成一条真任务，跑完后照常进评审——不会绕过人的验收。
    pub fn dispatch_from_chat(
        self: &std::sync::Arc<Self>,
        thread: ChatThreadId,
        message_id: teamai_core::ids::ChatMessageId,
        agent_id: teamai_core::ids::AgentId,
    ) -> ServiceResult<(teamai_core::ids::IssueId, teamai_core::ids::RunId)> {
        let messages = self.messages(thread, 200)?;
        let message = messages
            .into_iter()
            .find(|m| m.id == message_id)
            .ok_or_else(|| ServiceError::not_found("消息", message_id))?;

        let title = first_line(&message.body);
        let mut new = crate::NewIssue::new(title).body(message.body.clone());
        if let Some(project) = self.projects()?.into_iter().next() {
            new.project_id = Some(project.id);
        }
        let issue = self.create_issue(new)?;
        let run = self.dispatch(issue.id, agent_id)?;
        Ok((issue.id, run))
    }

    /// 私聊当前是否有正在回复的运行。
    pub fn thread_active_run(&self, thread: ChatThreadId) -> ServiceResult<Option<Run>> {
        let thread = self.thread(thread)?;
        let (Some(issue_id), Some(agent_id)) = (thread.issue_id, thread.agent_id) else {
            return Ok(None);
        };
        Ok(self
            .store()
            .list_runs(issue_id, 50)?
            .into_iter()
            .find(|r| r.agent_id == agent_id && r.status.is_active()))
    }

    /// 停止私聊当前正在进行的回复。
    pub fn stop_thread(&self, thread: ChatThreadId) -> ServiceResult<bool> {
        Ok(self
            .thread_active_run(thread)?
            .is_some_and(|run| self.cancel_run(run.id)))
    }

    /// 运行收尾时把智能体输出写回私聊消息。
    pub(crate) fn finish_chat_run(
        &self,
        issue_id: IssueId,
        run: &Run,
        ok: bool,
        error: Option<&str>,
    ) -> ServiceResult<()> {
        let Some(mut thread) = self.store().thread_by_issue(issue_id)? else {
            return Ok(());
        };
        if !thread.is_direct() {
            return Ok(());
        }
        let author = if ok {
            thread
                .agent_id
                .and_then(|id| self.store().member_for_agent(id).ok().flatten())
                .map(|m| m.id)
        } else {
            None
        };
        let body = if ok {
            let text = self.run_text(run.id)?;
            if text.trim().is_empty() {
                "（本轮没有文本输出）".to_string()
            } else {
                text
            }
        } else if run.status == RunStatus::Cancelled {
            "已停止回复".to_string()
        } else {
            format!("回复失败：{}", error.unwrap_or("未知原因"))
        };
        let message = ChatMessage::new(thread.id, author, body);
        self.store().insert_chat_message(&message)?;
        thread.updated_at = message.created_at;
        self.store().update_thread(&thread)?;
        let mut event = DomainEvent::new(
            self.workspace().id,
            EventKind::ChatMessageAdded {
                thread: thread.id,
                message: message.id,
                author,
            },
        );
        if let Some(owner) = thread.owner {
            event = event.with_private_to(owner);
        }
        self.store().publish(event)?;
        // 把回复写回隐藏任务正文，下一轮续接会话时能看见完整对话。
        let _ = self.sync_chat_issue(&thread);
        Ok(())
    }

    /// 将聊天记录同步到隐藏任务正文，作为 ACP 提示词的对话历史。
    fn sync_chat_issue(&self, thread: &ChatThread) -> ServiceResult<()> {
        let Some(issue_id) = thread.issue_id else {
            return Ok(());
        };
        let Some(mut issue) = self.store().get_issue(issue_id)? else {
            return Ok(());
        };
        if !issue.hidden {
            return Ok(());
        }
        let members = self.members()?;
        let mut messages = self.store().list_chat_messages(thread.id, 500)?;
        messages.reverse();
        let mut body = String::from(
            "这是一段仅拥有者可见的 1:1 私聊记录。请直接回复用户，不要把它当成待办任务；\
             只有当用户明确要求时才创建任务或修改代码。\n",
        );
        for m in messages {
            let who = m
                .author
                .and_then(|id| members.iter().find(|member| member.id == id))
                .map(|member| member.name.clone())
                .unwrap_or_else(|| "系统".into());
            body.push_str(&format!("\n{who}：{}\n", m.body));
        }
        issue.body = body;
        issue.updated_at = teamai_core::time::now_ms();
        self.store().update_issue(&issue)?;
        Ok(())
    }

    fn run_text(&self, run_id: teamai_core::ids::RunId) -> ServiceResult<String> {
        let entries = self.store().list_logs(run_id, 0, 100_000)?;
        let mut out = String::new();
        for entry in entries {
            if entry.kind == RunLogKind::Text
                && let Some(text) = entry.payload.get("text").and_then(|v| v.as_str())
            {
                out.push_str(text);
            }
        }
        Ok(out.trim().to_string())
    }
}

/// 消息第一行，超长截断：任务标题不该是一整段话。
fn first_line(body: &str) -> String {
    let line = body.lines().next().unwrap_or("").trim();
    let mut out: String = line.chars().take(80).collect();
    if line.chars().count() > 80 {
        out.push('…');
    }
    if out.is_empty() {
        "来自聊天的一条消息".into()
    } else {
        out
    }
}

#[cfg(test)]
mod tests {
    use super::first_line;

    #[test]
    fn 标题只取第一行并截断() {
        assert_eq!(first_line("把登录修好\n细节在下面"), "把登录修好");
        assert_eq!(first_line("   "), "来自聊天的一条消息");
        let long = "字".repeat(100);
        let got = first_line(&long);
        assert!(got.ends_with('…'), "超长要截断：{got}");
        assert_eq!(got.chars().count(), 81);
    }
}
