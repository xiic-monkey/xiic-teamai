//! 任务订阅：显式关注/退订，以及评论与字段更新时给订阅者投递通知。

use crate::{ServiceError, ServiceResult, Team};
use teamai_core::collab::{InboxItem, InboxKind};
use teamai_core::ids::{IssueId, MemberId};
use teamai_core::issue::Issue;
use teamai_core::org::Member;

impl Team {
    /// 当前成员订阅一条任务；幂等。
    pub fn subscribe_issue(&self, actor: &Member, issue_id: IssueId) -> ServiceResult<bool> {
        let issue = self.issue(issue_id)?;
        self.ensure_workspace_member(actor.id)?;
        self.store().subscribe_issue(issue.id, actor.id)?;
        Ok(self.store().is_issue_subscribed(issue.id, actor.id)?)
    }

    /// 当前成员取消订阅；幂等。
    pub fn unsubscribe_issue(&self, actor: &Member, issue_id: IssueId) -> ServiceResult<bool> {
        let issue = self.issue(issue_id)?;
        self.ensure_workspace_member(actor.id)?;
        self.store().unsubscribe_issue(issue.id, actor.id)?;
        Ok(self.store().is_issue_subscribed(issue.id, actor.id)?)
    }

    pub fn is_issue_subscribed(&self, actor: &Member, issue_id: IssueId) -> ServiceResult<bool> {
        let issue = self.issue(issue_id)?;
        self.ensure_workspace_member(actor.id)?;
        Ok(self.store().is_issue_subscribed(issue.id, actor.id)?)
    }

    /// 一条任务的全部订阅者。
    pub fn issue_subscribers(&self, issue_id: IssueId) -> ServiceResult<Vec<Member>> {
        let issue = self.issue(issue_id)?;
        let ids = self.store().list_issue_subscribers(issue.id)?;
        let members = self.members()?;
        Ok(ids
            .into_iter()
            .filter_map(|id| members.iter().find(|m| m.id == id).cloned())
            .collect())
    }

    /// 指派、评论者、评审者等动作会自动让当事人关注任务。
    pub(crate) fn auto_subscribe_issue(
        &self,
        issue_id: IssueId,
        member_id: MemberId,
    ) -> ServiceResult<()> {
        if self.issue(issue_id).is_err() {
            return Ok(());
        }
        if self.members()?.iter().any(|m| m.id == member_id) {
            self.store().subscribe_issue(issue_id, member_id)?;
        }
        Ok(())
    }

    /// 给订阅者投递通知。动作发起者与被显式排除的人不会收到。
    pub(crate) fn notify_issue_subscribers(
        &self,
        issue: &Issue,
        actor: MemberId,
        exclude: &[MemberId],
        title: impl Into<String>,
    ) -> ServiceResult<()> {
        let title = title.into();
        for member in self.store().list_issue_subscribers(issue.id)? {
            if member == actor || exclude.contains(&member) {
                continue;
            }
            self.deliver_inbox(
                InboxItem::new(
                    self.workspace().id,
                    member,
                    InboxKind::Subscribed,
                    title.clone(),
                )
                .with_issue(issue.id),
            )?;
        }
        Ok(())
    }

    fn ensure_workspace_member(&self, member_id: MemberId) -> ServiceResult<()> {
        if self.members()?.iter().any(|m| m.id == member_id) {
            Ok(())
        } else {
            Err(ServiceError::not_found("成员", member_id))
        }
    }
}
