//! 逾期提醒：扫描已过截止日期且未关闭的任务，给负责人（或创建者）发收件箱通知。

use teamai_core::collab::{InboxItem, InboxKind};
use teamai_core::event::{DomainEvent, EventKind};
use teamai_core::ids::MemberId;

use crate::{ServiceResult, Team};

impl Team {
    /// 扫描当前工作区，返回本轮新产生的提醒数；同一个截止日期只提醒一次。
    pub fn remind_due_issues(&self) -> ServiceResult<usize> {
        let now = teamai_core::time::now_ms();
        let states = self.states()?;
        let members = self.members()?;
        let me = self.me().id;
        let human = |id: Option<MemberId>| {
            id.and_then(|id| {
                members
                    .iter()
                    .find(|m| m.id == id && !m.is_agent())
                    .map(|m| m.id)
            })
        };
        let mut reminded = 0;
        for issue in self.issues(&teamai_store::IssueFilter::default())? {
            let Some(due) = issue.due_at else {
                continue;
            };
            if due > now {
                continue;
            }
            let closed = states
                .iter()
                .find(|s| s.id == issue.state_id)
                .is_some_and(|s| s.category.is_closed());
            if closed {
                continue;
            }
            if self.store().due_reminder_sent(issue.id, due)? {
                continue;
            }
            let recipient = human(issue.assignee)
                .or_else(|| human(issue.creator))
                .or_else(|| human(Some(me)))
                .unwrap_or(me);
            let text = format!(
                "任务「{}」已到截止日期（{}），仍未关闭",
                issue.title,
                teamai_core::time::format_date(due)
            );
            self.deliver_inbox(
                InboxItem::new(self.workspace().id, recipient, InboxKind::Overdue, text)
                    .with_issue(issue.id),
            )?;
            self.store().mark_due_reminder(issue.id, due, now)?;
            self.store().publish(
                DomainEvent::new(
                    self.workspace().id,
                    EventKind::OverdueReminder {
                        issue: issue.id,
                        title: issue.title.clone(),
                        due_at: due,
                    },
                )
                .with_issue(issue.id),
            )?;
            reminded += 1;
        }
        Ok(reminded)
    }
}
