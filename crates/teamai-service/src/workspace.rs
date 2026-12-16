//! 多工作区：创建、列出，以及按 slug/ID 选择。

use crate::{ServiceError, ServiceResult, Team};
use teamai_core::agent::Runtime;
use teamai_core::event::{DomainEvent, EventKind};
use teamai_core::ids::WorkspaceId;
use teamai_core::org::{Member, Role, Workspace, slugify};
use teamai_core::project::Project;
use teamai_core::workflow::default_states;
use teamai_store::SharedStore;

impl Team {
    /// 列出所有工作区，供 CLI `workspace ls` 使用。
    pub fn workspaces(&self) -> ServiceResult<Vec<Workspace>> {
        Ok(self.store().list_workspaces()?)
    }

    /// 选择工作区：先按完整 ID，再按 slug。
    pub(crate) fn select_workspace(
        store: &SharedStore,
        selector: &str,
    ) -> ServiceResult<Workspace> {
        let trimmed = selector.trim();
        if trimmed.is_empty() {
            return Err(ServiceError::invalid("工作区选择器不能为空"));
        }
        let by_id = match trimmed.parse::<WorkspaceId>() {
            Ok(id) => store.get_workspace(id)?,
            Err(_) => None,
        };
        if let Some(w) = by_id {
            return Ok(w);
        }
        store
            .get_workspace_by_slug(trimmed)?
            .ok_or_else(|| ServiceError::not_found("工作区", trimmed))
    }

    /// 创建独立工作区：默认状态列、默认项目、本机运行时与 owner 成员。
    pub fn create_workspace(
        &self,
        name: &str,
        slug: Option<&str>,
    ) -> ServiceResult<Workspace> {
        Self::create_workspace_record(
            &self.store,
            name,
            slug,
            &self.me.name,
            self.me.email.clone(),
        )
    }

    pub(crate) fn create_workspace_record(
        store: &SharedStore,
        name: &str,
        slug: Option<&str>,
        owner_name: &str,
        owner_email: Option<String>,
    ) -> ServiceResult<Workspace> {
        let name = name.trim();
        if name.is_empty() {
            return Err(ServiceError::invalid("工作区名字不能为空"));
        }
        let explicit_slug = slug.map(str::trim).filter(|s| !s.is_empty());
        let base = slugify(explicit_slug.unwrap_or(name));
        let slug = if explicit_slug.is_some() {
            if store.get_workspace_by_slug(&base)?.is_some() {
                return Err(ServiceError::invalid(format!("工作区短名已存在：{base}")));
            }
            base
        } else {
            let mut candidate = base.clone();
            let mut n = 2;
            while store.get_workspace_by_slug(&candidate)?.is_some() {
                candidate = format!("{base}-{n}");
                n += 1;
                if n > 10_000 {
                    return Err(ServiceError::invalid("工作区短名冲突过多"));
                }
            }
            candidate
        };
        let mut ws = Workspace::new(name);
        ws.slug = slug;
        store.insert_workspace(&ws)?;
        for s in default_states(ws.id) {
            store.insert_state(&s)?;
        }
        let owner = Member::human(ws.id, owner_name, owner_email, Role::Owner);
        store.insert_member(&owner)?;
        let project = Project::new(ws.id, "默认项目", "MAIN");
        store.insert_project(&project)?;
        let runtime = Runtime::local(ws.id);
        store.insert_runtime(&runtime)?;
        store.publish(DomainEvent::new(
            ws.id,
            EventKind::WorkspaceCreated {
                name: ws.name.clone(),
            },
        ))?;
        Ok(ws)
    }
}
