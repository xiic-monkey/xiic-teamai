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
            &self.me().name,
            self.me().email.clone(),
        )
    }

    /// 修改工作区名字 / 短名。修改当前工作区时会同步更新内存缓存，无需重启。
    pub fn update_workspace(
        &self,
        selector: &str,
        name: Option<&str>,
        slug: Option<&str>,
    ) -> ServiceResult<Workspace> {
        if name.is_none() && slug.is_none() {
            return Err(ServiceError::invalid("至少提供 name 或 slug 之一"));
        }
        let mut ws = Self::select_workspace(&self.store, selector)?;
        if let Some(name) = name {
            let name = name.trim();
            if name.is_empty() {
                return Err(ServiceError::invalid("工作区名字不能为空"));
            }
            ws.name = name.to_string();
        }
        if let Some(slug) = slug {
            let raw = slug.trim();
            if raw.is_empty() {
                return Err(ServiceError::invalid("工作区短名不能为空"));
            }
            let next = slugify(raw);
            if let Some(existing) = self.store.get_workspace_by_slug(&next)?
                && existing.id != ws.id
            {
                return Err(ServiceError::invalid(format!("工作区短名已存在：{next}")));
            }
            ws.slug = next;
        }
        ws.updated_at = teamai_core::time::now_ms();
        self.store.update_workspace(&ws)?;
        if ws.id == self.workspace().id {
            *self
                .workspace
                .write()
                .unwrap_or_else(|e| e.into_inner()) = ws.clone();
        }
        Ok(ws)
    }

    /// 删除一个非当前工作区。至少保留一个工作区，且不允许删除当前工作区。
    pub fn delete_workspace(&self, selector: &str) -> ServiceResult<Workspace> {
        if !self.me().role.can_manage_workspace() {
            return Err(ServiceError::Forbidden(
                "只有所有者或管理员可以删除工作区".into(),
            ));
        }
        let ws = Self::select_workspace(&self.store, selector)?;
        if ws.id == self.workspace().id {
            return Err(ServiceError::invalid(
                "不能删除当前工作区，请先切换到其他工作区",
            ));
        }
        if self.workspaces()?.len() <= 1 {
            return Err(ServiceError::invalid("至少保留一个工作区"));
        }
        if !self.store().delete_workspace(ws.id)? {
            return Err(ServiceError::not_found("工作区", ws.id));
        }
        Ok(ws)
    }

    /// 进程内切换工作区：同步更新工作区缓存与当前登录的 owner 成员。
    pub fn switch_workspace(&self, selector: &str) -> ServiceResult<Workspace> {
        let ws = Self::select_workspace(&self.store, selector)?;
        let me = self
            .store
            .list_members(ws.id)?
            .into_iter()
            .find(|m| !m.is_agent() && m.role == Role::Owner)
            .ok_or_else(|| {
                ServiceError::invalid(format!("工作区 {}（{}）没有 owner 成员", ws.name, ws.slug))
            })?;
        if self.store.list_states(ws.id)?.is_empty() {
            for s in default_states(ws.id) {
                self.store.insert_state(&s)?;
            }
        }
        self.store.ensure_local_runtime(ws.id)?;
        *self
            .workspace
            .write()
            .unwrap_or_else(|e| e.into_inner()) = ws.clone();
        *self.me.write().unwrap_or_else(|e| e.into_inner()) = me;
        Ok(ws)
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
