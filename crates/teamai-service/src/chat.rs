//! 聊天：不建任务也能把话说清楚，或者顺手把活派出去。
//!
//! 与评论的区别是「归属」：评论挂在某个任务下，聊天挂在工作区下。
//! 因此这里不需要先有任务，`@某个智能体` 时才会真的建一条任务去跑，
//! 保证「随口一说」不会默默烧掉一次模型调用。

use crate::{ServiceError, ServiceResult, Team};
use teamai_core::automation::{ChatMessage, ChatThread};
use teamai_core::collab::{InboxItem, InboxKind};
use teamai_core::event::{DomainEvent, EventKind};
use teamai_core::ids::ChatThreadId;

impl Team {
    /// 工作区里的所有会话，最近有动静的排前面。
    pub fn threads(&self) -> ServiceResult<Vec<ChatThread>> {
        Ok(self.store().list_threads(self.workspace().id)?)
    }

    pub fn thread(&self, id: ChatThreadId) -> ServiceResult<ChatThread> {
        self.threads()?
            .into_iter()
            .find(|t| t.id == id)
            .ok_or_else(|| ServiceError::not_found("会话", id))
    }

    /// 一个会话里的消息，按时间正序（方便从头读）。
    pub fn messages(&self, thread: ChatThreadId, limit: usize) -> ServiceResult<Vec<ChatMessage>> {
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
        let _ = self.thread(id)?;
        if !self.store().delete_thread(id)? {
            return Err(ServiceError::not_found("会话", id));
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
        self.store().publish(
            DomainEvent::new(
                self.workspace().id,
                EventKind::ChatMessageAdded {
                    thread: thread.id,
                    message: message.id,
                    author: Some(self.me().id),
                },
            ),
        )?;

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
        Ok(message)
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
