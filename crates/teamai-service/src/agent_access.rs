//! 成员可运行智能体的访问范围。
//!
//! 约定：成员没有任何白名单记录时按工作区角色兜底（可运行所有智能体）；
//! 一旦配置了记录，就只能运行白名单内的智能体。owner/admin 不受限。

use crate::{ServiceError, ServiceResult, Team};
use teamai_core::ids::{AgentId, MemberId};
use teamai_core::org::{AgentAccess, Member};

impl Team {
    fn human_member(&self, member_id: MemberId) -> ServiceResult<Member> {
        let member = self.member(member_id)?;
        if member.workspace_id != self.workspace().id {
            return Err(ServiceError::not_found("成员", member_id));
        }
        if member.is_agent() {
            return Err(ServiceError::invalid("智能体访问范围只针对人类成员"));
        }
        Ok(member)
    }

    pub fn member_agent_access(&self, member_id: MemberId) -> ServiceResult<Vec<AgentAccess>> {
        let _ = self.human_member(member_id)?;
        Ok(self.store().list_agent_access(member_id)?)
    }

    pub fn set_agent_access(
        &self,
        member_id: MemberId,
        agent_id: AgentId,
    ) -> ServiceResult<AgentAccess> {
        let _ = self.human_member(member_id)?;
        let agent = self
            .store()
            .get_agent(agent_id)?
            .ok_or_else(|| ServiceError::not_found("智能体", agent_id))?;
        if agent.workspace_id != self.workspace().id {
            return Err(ServiceError::not_found("智能体", agent_id));
        }
        let access = AgentAccess {
            member_id,
            agent_id,
            created_at: teamai_core::time::now_ms(),
        };
        self.store().insert_agent_access(&access)?;
        Ok(access)
    }

    pub fn remove_agent_access(
        &self,
        member_id: MemberId,
        agent_id: AgentId,
    ) -> ServiceResult<()> {
        let _ = self.human_member(member_id)?;
        if !self.store().delete_agent_access(member_id, agent_id)? {
            return Err(ServiceError::not_found(
                "智能体访问范围",
                format!("{member_id} / {agent_id}"),
            ));
        }
        Ok(())
    }

    /// 某个成员能否运行指定智能体。owner/admin 恒可；否则看白名单（空则兜底）。
    pub fn member_can_run_agent(
        &self,
        member: &Member,
        agent_id: AgentId,
    ) -> ServiceResult<bool> {
        if member.role.can_manage_workspace() {
            return Ok(true);
        }
        let access = self.store().list_agent_access(member.id)?;
        if access.is_empty() {
            return Ok(true);
        }
        Ok(access.iter().any(|a| a.agent_id == agent_id))
    }
}
