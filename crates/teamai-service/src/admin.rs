//! 管理类写操作：项目、智能体、小队、技能、标签、Autopilot。
//!
//! 与 [`crate::issue`] 分开：那里改的是「任务」，每次改动都进活动流；
//! 这里改的是「工作区的配置」，不产生任务动态，但同样要过领域校验，
//! CLI 与桌面端共用同一套语义，避免两边行为不一致。

use crate::{ServiceError, ServiceResult, Team};
use teamai_core::agent::{Agent, AgentStatus, RuntimeApp};
use teamai_core::automation::Autopilot;
use teamai_core::ids::*;
use teamai_core::org::{Skill, Squad};
use teamai_core::project::Project;

/// 变更时间戳。所有更新都顺手刷一下，避免界面上看着「很久没动」。
fn now() -> i64 {
    teamai_core::time::now_ms()
}

impl Team {
    // ------------------------------------------------------------ 智能体

    /// 改智能体配置：名字、provider、模型、系统提示词、并发。
    pub fn update_agent(&self, mut agent: Agent) -> ServiceResult<Agent> {
        if agent.name.trim().is_empty() {
            return Err(ServiceError::invalid("智能体名字不能为空"));
        }
        if agent.max_concurrency == 0 {
            return Err(ServiceError::invalid("并发至少为 1"));
        }
        agent.workspace_id = self.workspace().id;
        agent.updated_at = now();
        self.store().update_agent(&agent)?;
        Ok(agent)
    }

    /// 改智能体状态：空闲、忙碌、离线、停用。
    pub fn set_agent_status(&self, id: AgentId, status: AgentStatus) -> ServiceResult<Agent> {
        let mut agent = self
            .store()
            .get_agent(id)?
            .ok_or_else(|| ServiceError::not_found("智能体", id))?;
        agent.status = status;
        agent.updated_at = now();
        self.store().update_agent(&agent)?;
        Ok(agent)
    }

    /// 删除智能体。连带删掉它对应的人形成员，
    /// 否则成员列表里会留一个没有主人的空壳。
    pub fn delete_agent(&self, id: AgentId) -> ServiceResult<()> {
        if let Some(member) = self.store().member_for_agent(id)? {
            self.store().delete_member(member.id)?;
        }
        if !self.store().delete_agent(id)? {
            return Err(ServiceError::not_found("智能体", id));
        }
        Ok(())
    }

    // ------------------------------------------------------------ 项目

    /// 改项目：名字、短码、描述、仓库地址。
    pub fn update_project(&self, mut project: Project) -> ServiceResult<Project> {
        project.workspace_id = self.workspace().id;
        project.key = project.key.to_uppercase();
        project.validate()?;
        if self
            .projects()?
            .iter()
            .any(|p| p.id != project.id && p.key.eq_ignore_ascii_case(&project.key))
        {
            return Err(ServiceError::invalid(format!(
                "项目短码 {} 已被占用",
                project.key
            )));
        }
        project.updated_at = now();
        self.store().update_project(&project)?;
        Ok(project)
    }

    /// 删项目。任务会退回「无项目」状态，不会被一起删掉。
    pub fn delete_project(&self, id: ProjectId) -> ServiceResult<()> {
        if !self.store().delete_project(id)? {
            return Err(ServiceError::not_found("项目", id));
        }
        Ok(())
    }

    // ------------------------------------------------------------ 小队

    /// 改小队：名字、描述、队长。
    pub fn update_squad(&self, mut squad: Squad) -> ServiceResult<Squad> {
        squad.workspace_id = self.workspace().id;
        if squad.name.trim().is_empty() {
            return Err(ServiceError::invalid("小队名字不能为空"));
        }
        squad.updated_at = now();
        self.store().update_squad(&squad)?;
        Ok(squad)
    }

    /// 删小队。任务上的小队引用会被清掉。
    pub fn delete_squad(&self, id: SquadId) -> ServiceResult<()> {
        if !self.store().delete_squad(id)? {
            return Err(ServiceError::not_found("小队", id));
        }
        Ok(())
    }

    /// 把人加进小队。
    pub fn add_squad_member(&self, squad_id: SquadId, member_id: MemberId) -> ServiceResult<()> {
        self.store().add_squad_member(squad_id, member_id)?;
        Ok(())
    }

    /// 把人移出小队。
    pub fn remove_squad_member(&self, squad_id: SquadId, member_id: MemberId) -> ServiceResult<()> {
        self.store().remove_squad_member(squad_id, member_id)?;
        Ok(())
    }

    // ------------------------------------------------------------ 技能

    /// 改技能：名字、描述、正文、标签。
    pub fn update_skill(&self, mut skill: Skill) -> ServiceResult<Skill> {
        skill.workspace_id = self.workspace().id;
        skill.validate()?;
        skill.updated_at = now();
        self.store().update_skill(&skill)?;
        Ok(skill)
    }

    /// 启用或停用技能。停用的技能不会进 Agent 的提示词。
    pub fn set_skill_enabled(&self, id: SkillId, enabled: bool) -> ServiceResult<Skill> {
        let mut skill = self
            .store()
            .get_skill(id)?
            .ok_or_else(|| ServiceError::not_found("技能", id))?;
        skill.enabled = enabled;
        skill.updated_at = now();
        self.store().update_skill(&skill)?;
        Ok(skill)
    }

    /// 删技能。
    pub fn delete_skill(&self, id: SkillId) -> ServiceResult<()> {
        if !self.store().delete_skill(id)? {
            return Err(ServiceError::not_found("技能", id));
        }
        Ok(())
    }

    // ------------------------------------------------------------ 标签

    /// 改标签名与颜色。
    pub fn update_label(&self, label: teamai_core::issue::Label) -> ServiceResult<teamai_core::issue::Label> {
        if label.name.trim().is_empty() {
            return Err(ServiceError::invalid("标签名不能为空"));
        }
        self.store().update_label(&label)?;
        Ok(label)
    }

    // ------------------------------------------------------------ Autopilot

    /// 启用或停用 Autopilot。停用后不再按时触发。
    pub fn set_autopilot_enabled(&self, id: AutopilotId, enabled: bool) -> ServiceResult<Autopilot> {
        let mut auto = self
            .store()
            .get_autopilot(id)?
            .ok_or_else(|| ServiceError::not_found("Autopilot", id))?;
        auto.enabled = enabled;
        self.update_autopilot(auto)
    }

    // ------------------------------------------------------------ 运行时

    /// 某台运行时上探测到的 provider CLI。
    pub fn runtime_apps(&self, runtime_id: RuntimeId) -> ServiceResult<Vec<RuntimeApp>> {
        Ok(self.store().list_runtime_apps(runtime_id)?)
    }
}
