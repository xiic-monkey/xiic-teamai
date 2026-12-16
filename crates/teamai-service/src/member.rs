//! 成员与邀请：把同事加进工作区，并管理工作区角色。
//!
//! 工作区里只有内置的「我」在 bootstrap 时落库；其他同事通过这里创建，
//! 或者先发一条邀请、接受时再变成成员。Agent 成员由智能体模块管理，
//! 这里只允许改「人」，避免一个成员的 agent_id 被误改坏。

use crate::{ServiceError, ServiceResult, Team};
use teamai_core::ids::{InvitationId, MemberId};
use teamai_core::org::{Invitation, InvitationStatus, Member, MemberKind, Role};

fn clean_email(raw: &str) -> ServiceResult<String> {
    let email = raw.trim().to_lowercase();
    let ok = match email.split_once('@') {
        Some((local, domain)) => !local.is_empty() && !domain.is_empty() && !domain.contains('@'),
        None => false,
    };
    if !ok {
        return Err(ServiceError::invalid(format!("邮箱格式不对：{raw}")));
    }
    Ok(email)
}

fn clean_name(raw: &str) -> ServiceResult<String> {
    let name = raw.trim().to_string();
    if name.is_empty() {
        return Err(ServiceError::invalid("成员名字不能为空"));
    }
    Ok(name)
}

impl Team {
    pub fn member(&self, id: MemberId) -> ServiceResult<Member> {
        self.store()
            .get_member(id)?
            .ok_or_else(|| ServiceError::not_found("成员", id))
    }

    pub fn invitations(&self) -> ServiceResult<Vec<Invitation>> {
        Ok(self.store().list_invitations(self.workspace().id)?)
    }

    pub fn invitation(&self, id: InvitationId) -> ServiceResult<Invitation> {
        self.invitations()?
            .into_iter()
            .find(|i| i.id == id)
            .ok_or_else(|| ServiceError::not_found("邀请", id))
    }

    /// 直接加一个人类成员到工作区（不经过邀请）。
    pub fn create_member(
        &self,
        name: impl Into<String>,
        email: Option<String>,
        role: Role,
    ) -> ServiceResult<Member> {
        let name = clean_name(&name.into())?;
        let email = match email {
            Some(raw) if !raw.trim().is_empty() => Some(clean_email(&raw)?),
            _ => None,
        };
        if let Some(email) = &email {
            self.ensure_email_free(email, None)?;
        }
        let member = Member::human(self.workspace().id, name, email, role);
        self.store().insert_member(&member)?;
        Ok(member)
    }

    /// 改人类成员的名字、邮箱、角色。当前登录成员与 Agent 成员不在这里改。
    pub fn update_member(&self, mut member: Member) -> ServiceResult<Member> {
        let existing = self.member(member.id)?;
        if existing.workspace_id != self.workspace().id {
            return Err(ServiceError::not_found("成员", member.id));
        }
        if existing.is_agent() {
            return Err(ServiceError::invalid(
                "智能体成员请在智能体配置里修改",
            ));
        }
        if existing.id == self.me().id {
            return Err(ServiceError::invalid("当前登录成员不能在这里修改"));
        }
        member.workspace_id = self.workspace().id;
        member.kind = MemberKind::Human;
        member.agent_id = None;
        member.name = clean_name(&member.name)?;
        member.email = match member.email {
            Some(raw) if !raw.trim().is_empty() => Some(clean_email(&raw)?),
            _ => None,
        };
        if let Some(email) = &member.email {
            self.ensure_email_free(email, Some(member.id))?;
        }
        if existing.role == Role::Owner && member.role != Role::Owner {
            self.ensure_not_last_owner(existing.id, "工作区至少保留一个所有者")?;
        }
        self.store().update_member(&member)?;
        Ok(member)
    }

    /// 移除一个人类成员。不能删自己或最后一个所有者。
    pub fn delete_member(&self, id: MemberId) -> ServiceResult<()> {
        let existing = self.member(id)?;
        if existing.is_agent() {
            return Err(ServiceError::invalid("智能体成员请删除对应智能体"));
        }
        if existing.id == self.me().id {
            return Err(ServiceError::invalid("不能删除当前登录成员"));
        }
        if existing.role == Role::Owner {
            self.ensure_not_last_owner(existing.id, "工作区至少保留一个所有者")?;
        }
        if !self.store().delete_member(id)? {
            return Err(ServiceError::not_found("成员", id));
        }
        Ok(())
    }

    /// 发一条待接受的邀请。
    pub fn invite(&self, email: impl Into<String>, role: Role) -> ServiceResult<Invitation> {
        let email = clean_email(&email.into())?;
        self.ensure_email_free(&email, None)?;
        if self
            .invitations()?
            .iter()
            .any(|i| i.status == InvitationStatus::Pending && i.email.eq_ignore_ascii_case(&email))
        {
            return Err(ServiceError::invalid(format!("{email} 已有待接受的邀请")));
        }
        let invitation = Invitation::new(self.workspace().id, email, role);
        self.store().insert_invitation(&invitation)?;
        Ok(invitation)
    }

    /// 接受邀请：按邀请里的邮箱与角色创建人类成员，并把邀请置为已接受。
    pub fn accept_invitation(
        &self,
        id: InvitationId,
        name: impl Into<String>,
    ) -> ServiceResult<Member> {
        let invitation = self.invitation(id)?;
        if invitation.status != InvitationStatus::Pending {
            return Err(ServiceError::invalid("这条邀请已经处理过了"));
        }
        let name = clean_name(&name.into())?;
        self.ensure_email_free(&invitation.email, None)?;
        let member = Member::human(
            self.workspace().id,
            name,
            Some(invitation.email.clone()),
            invitation.role,
        );
        self.store().insert_member(&member)?;
        self.store()
            .update_invitation_status(id, InvitationStatus::Accepted)?;
        Ok(member)
    }

    pub fn revoke_invitation(&self, id: InvitationId) -> ServiceResult<Invitation> {
        let mut invitation = self.invitation(id)?;
        if invitation.status != InvitationStatus::Pending {
            return Err(ServiceError::invalid("只有待接受的邀请可以撤销"));
        }
        invitation.status = InvitationStatus::Revoked;
        self.store()
            .update_invitation_status(id, InvitationStatus::Revoked)?;
        Ok(invitation)
    }

    fn ensure_email_free(&self, email: &str, except: Option<MemberId>) -> ServiceResult<()> {
        let used = self.members()?.iter().any(|m| {
            Some(m.id) != except
                && m.email
                    .as_deref()
                    .map(|e| e.eq_ignore_ascii_case(email))
                    .unwrap_or(false)
        });
        if used {
            return Err(ServiceError::invalid(format!("邮箱 {email} 已经是成员")));
        }
        Ok(())
    }

    fn ensure_not_last_owner(&self, removing: MemberId, why: &str) -> ServiceResult<()> {
        let owners = self
            .members()?
            .into_iter()
            .filter(|m| !m.is_agent() && m.role == Role::Owner)
            .count();
        let removing_owner = self
            .member(removing)
            .map(|m| m.role == Role::Owner && !m.is_agent())
            .unwrap_or(false);
        if removing_owner && owners <= 1 {
            return Err(ServiceError::invalid(why));
        }
        Ok(())
    }
}
