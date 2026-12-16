//! 项目级访问白名单。没有记录时按工作区角色兜底；
//! 一旦项目配置了白名单，非 owner/admin 成员必须在名单里才能访问该项目及其文档/任务。

use crate::{ServiceError, ServiceResult, Team};
use teamai_core::ids::{MemberId, ProjectId};
use teamai_core::org::Member;
use teamai_core::project::{AccessLevel, ProjectAccess};

impl Team {
    fn project_in_workspace(&self, project_id: ProjectId) -> ServiceResult<()> {
        let project = self.project(project_id)?;
        if project.workspace_id != self.workspace().id {
            return Err(ServiceError::not_found("项目", project_id));
        }
        Ok(())
    }

    pub fn project_access(&self, project_id: ProjectId) -> ServiceResult<Vec<ProjectAccess>> {
        self.project_in_workspace(project_id)?;
        Ok(self.store().list_project_access(project_id)?)
    }

    pub fn set_project_access(
        &self,
        project_id: ProjectId,
        member_id: MemberId,
        level: AccessLevel,
    ) -> ServiceResult<ProjectAccess> {
        self.project_in_workspace(project_id)?;
        let member = self.member(member_id)?;
        if member.workspace_id != self.workspace().id {
            return Err(ServiceError::not_found("成员", member_id));
        }
        if member.is_agent() {
            return Err(ServiceError::invalid("项目访问白名单只针对人类成员"));
        }
        self.store()
            .set_project_access(project_id, member_id, level)?;
        Ok(ProjectAccess {
            project_id,
            member_id,
            level,
        })
    }

    pub fn remove_project_access(
        &self,
        project_id: ProjectId,
        member_id: MemberId,
    ) -> ServiceResult<()> {
        self.project_in_workspace(project_id)?;
        let exists = self
            .store()
            .list_project_access(project_id)?
            .iter()
            .any(|a| a.member_id == member_id);
        if !exists {
            return Err(ServiceError::not_found(
                "项目访问白名单",
                format!("{project_id} / {member_id}"),
            ));
        }
        self.store().remove_project_access(project_id, member_id)?;
        Ok(())
    }

    pub fn project_access_level(
        &self,
        project_id: ProjectId,
        member_id: MemberId,
    ) -> ServiceResult<Option<AccessLevel>> {
        Ok(self
            .project_access(project_id)?
            .into_iter()
            .find(|a| a.member_id == member_id)
            .map(|a| a.level))
    }

    /// 某个成员能否读/写某个项目。
    /// owner/admin 恒可；项目没有白名单时按工作区角色兜底；有白名单时必须在名单内，
    /// 且写操作要求 write/admin 级别。
    pub fn member_can_access_project(
        &self,
        member: &Member,
        project_id: ProjectId,
        write: bool,
    ) -> ServiceResult<bool> {
        if member.role.can_manage_workspace() {
            return Ok(true);
        }
        if write && !member.role.can_write() {
            return Ok(false);
        }
        let entries = self.store().list_project_access(project_id)?;
        if entries.is_empty() {
            return Ok(if write { member.role.can_write() } else { true });
        }
        let Some(entry) = entries.iter().find(|a| a.member_id == member.id) else {
            return Ok(false);
        };
        Ok(if write {
            entry.level != AccessLevel::Read
        } else {
            true
        })
    }
}
