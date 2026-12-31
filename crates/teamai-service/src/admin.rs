//! 管理类写操作：项目、智能体、小队、技能、标签、Autopilot。
//!
//! 与 [`crate::issue`] 分开：那里改的是「任务」，每次改动都进活动流；
//! 这里改的是「工作区的配置」，不产生任务动态，但同样要过领域校验，
//! CLI 与桌面端共用同一套语义，避免两边行为不一致。

use crate::{ServiceError, ServiceResult, Team};
use teamai_core::agent::{Agent, AgentStatus, RuntimeApp};
use teamai_core::automation::Autopilot;
use teamai_core::doc::DocRevision;
use teamai_core::ids::*;
use teamai_core::issue::Issue;
use teamai_core::org::{Skill, Squad};
use teamai_core::project::{Project, ProjectDoc};

/// 项目字段归一化：去空白、空仓库地址视为未设置、补默认分支、按仓库地址推断 VCS。
pub(crate) fn normalize_project(project: &mut Project) {
    project.name = project.name.trim().to_string();
    project.key = project.key.trim().to_uppercase();
    project.description = project.description.trim().to_string();
    project.repo_url = project
        .repo_url
        .take()
        .map(|u| u.trim().to_string())
        .filter(|u| !u.is_empty());
    let branch = project.default_branch.trim();
    project.default_branch = if branch.is_empty() {
        "main".to_string()
    } else {
        branch.to_string()
    };
    project.vcs = match project.repo_url.as_deref() {
        Some(url) => teamai_core::project::VcsProvider::from_repo_url(url),
        None => teamai_core::project::VcsProvider::None,
    };
}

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
        if let Some(runtime_id) = agent.runtime_id {
            self.ensure_runtime(runtime_id)?;
        }
        agent.thinking_level = agent
            .thinking_level
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        if let Some(config) = &agent.mcp_config {
            teamai_acp::mcp::validate_mcp_config(config).map_err(ServiceError::invalid)?;
        }
        agent.workspace_id = self.workspace().id;
        agent.updated_at = now();
        self.store().update_agent(&agent)?;
        Ok(agent)
    }

    pub(crate) fn ensure_runtime(&self, id: RuntimeId) -> ServiceResult<()> {
        let runtime = self
            .store()
            .get_runtime(id)?
            .ok_or_else(|| ServiceError::not_found("运行时", id))?;
        if runtime.workspace_id != self.workspace().id {
            return Err(ServiceError::not_found("运行时", id));
        }
        Ok(())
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
        normalize_project(&mut project);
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

    // ------------------------------------------------------------ 项目文档

    /// 项目下挂的长期上下文文档（按创建时间）。
    pub fn project_docs(&self, project_id: ProjectId) -> ServiceResult<Vec<ProjectDoc>> {
        self.project_docs_filtered(project_id, None)
    }

    /// 项目文档列表，可按来源过滤：local / repo / all。
    pub fn project_docs_filtered(
        &self,
        project_id: ProjectId,
        source: Option<&str>,
    ) -> ServiceResult<Vec<ProjectDoc>> {
        self.project(project_id)?;
        let docs = self.store().list_project_docs(project_id)?;
        let Some(raw) = source.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(docs);
        };
        let want = match raw.to_ascii_lowercase().as_str() {
            "all" | "*" | "全部" => return Ok(docs),
            "local" | "本地" => teamai_core::project::DocSource::Local,
            "repo" | "仓库" | "仓库同步" => teamai_core::project::DocSource::Repo,
            other => {
                return Err(ServiceError::invalid(format!(
                    "未知文档来源：{other}（支持 local/repo/all）"
                )));
            }
        };
        Ok(docs.into_iter().filter(|d| d.source == want).collect())
    }

    pub fn project_doc(&self, project_id: ProjectId, id: DocId) -> ServiceResult<ProjectDoc> {
        self.project(project_id)?;
        self.store()
            .list_project_docs(project_id)?
            .into_iter()
            .find(|d| d.id == id)
            .ok_or_else(|| ServiceError::not_found("项目文档", id))
    }

    pub fn create_project_doc(&self, mut doc: ProjectDoc) -> ServiceResult<ProjectDoc> {
        self.project(doc.project_id)?;
        doc.title = doc.title.trim().to_string();
        doc.body = doc.body.trim().to_string();
        doc.revision = 1;
        doc.validate()?;
        let revision = DocRevision::new(&doc, Some(self.me().id), "创建");
        self.store()
            .insert_project_doc_versioned(&doc, &revision)?;
        Ok(doc)
    }

    /// 保存文档并记录版本；`expected_revision` 是可选的乐观锁基准。
    pub fn update_project_doc_checked(
        &self,
        doc: ProjectDoc,
        expected_revision: Option<i64>,
        message: Option<&str>,
    ) -> ServiceResult<ProjectDoc> {
        self.save_project_doc(
            doc,
            expected_revision,
            message.unwrap_or("更新"),
            Some(self.me().id),
        )
    }

    pub fn update_project_doc(&self, doc: ProjectDoc) -> ServiceResult<ProjectDoc> {
        self.update_project_doc_checked(doc, None, Some("更新"))
    }

    /// 文档版本列表，最新版本在前。
    pub fn doc_revisions(
        &self,
        project_id: ProjectId,
        doc_id: DocId,
    ) -> ServiceResult<Vec<DocRevision>> {
        let doc = self.project_doc(project_id, doc_id)?;
        Ok(self.store().list_doc_revisions(doc.id)?)
    }

    /// 把文档恢复到指定历史版本；恢复本身也会生成一个新版本。
    pub fn restore_project_doc_revision(
        &self,
        project_id: ProjectId,
        doc_id: DocId,
        revision: i64,
    ) -> ServiceResult<ProjectDoc> {
        let doc = self.project_doc(project_id, doc_id)?;
        let target = self
            .store()
            .list_doc_revisions(doc.id)?
            .into_iter()
            .find(|rev| rev.revision == revision)
            .ok_or_else(|| ServiceError::not_found("文档版本", revision))?;
        if target.revision == doc.revision {
            return Ok(doc);
        }
        let current_revision = doc.revision;
        let mut restored = doc;
        restored.title = target.title;
        restored.body = target.body;
        self.save_project_doc(
            restored,
            Some(current_revision),
            &format!("回滚到 v{revision}"),
            Some(self.me().id),
        )
    }

    fn save_project_doc(
        &self,
        mut doc: ProjectDoc,
        expected_revision: Option<i64>,
        note: &str,
        author: Option<MemberId>,
    ) -> ServiceResult<ProjectDoc> {
        let existing = self.project_doc(doc.project_id, doc.id)?;
        if let Some(expected) = expected_revision
            && expected != existing.revision
        {
            return Err(ServiceError::Conflict(format!(
                "文档已更新到 v{}，请刷新后重试",
                existing.revision
            )));
        }
        doc.title = doc.title.trim().to_string();
        doc.body = doc.body.trim().to_string();
        doc.revision = existing.revision + 1;
        doc.validate()?;
        doc.project_id = existing.project_id;
        doc.created_at = existing.created_at;
        doc.updated_at = now();
        doc.source = existing.source;
        let note: String = note
            .trim()
            .chars()
            .take(teamai_core::doc::MAX_DOC_REVISION_NOTE_CHARS)
            .collect();
        let revision = DocRevision::new(&doc, author, note);
        if !self
            .store()
            .update_project_doc_versioned(&doc, existing.revision, &revision)?
        {
            return Err(ServiceError::Conflict(
                "文档版本已变化，请刷新后重试".into(),
            ));
        }
        Ok(doc)
    }

    pub fn delete_project_doc(&self, project_id: ProjectId, id: DocId) -> ServiceResult<()> {
        let _ = self.project_doc(project_id, id)?;
        if !self.store().delete_project_doc(id)? {
            return Err(ServiceError::not_found("项目文档", id));
        }
        Ok(())
    }

    // ------------------------------------------------------------ 小队

    /// 按编号取小队。
    pub fn squad(&self, id: SquadId) -> ServiceResult<Squad> {
        self.store()
            .get_squad(id)?
            .ok_or_else(|| ServiceError::not_found("小队", id))
    }

    /// 小队成员编号（按加入顺序）。
    pub fn squad_members(&self, id: SquadId) -> ServiceResult<Vec<MemberId>> {
        Ok(self.store().list_squad_members(id)?)
    }

    /// 成员所在的小队编号。
    pub fn squads_of_member(&self, id: MemberId) -> ServiceResult<Vec<SquadId>> {
        self.ensure_member(id)?;
        Ok(self.store().squads_of_member(id)?)
    }

    /// 小队上下文：任务挂了小队时注入提示词，告诉智能体它属于哪支小队、
    /// 队长是谁、队友有哪些。没挂小队返回 `None`。
    pub fn squad_context(&self, issue: &Issue) -> Option<String> {
        let squad_id = issue.squad_id?;
        let squad = self.squad(squad_id).ok()?;
        let members = self.members().ok()?;
        let lookup = |id: &MemberId| members.iter().find(|m| &m.id == id);

        let mut lines = vec![format!("你属于小队「{}」。", squad.name)];
        let desc = squad.description.trim();
        if !desc.is_empty() {
            lines.push(format!("小队说明：{desc}"));
        }
        match squad.leader_id.and_then(|id| lookup(&id)) {
            Some(leader) => lines.push(format!("队长：{}", leader.name)),
            None => lines.push("队长：未指定".into()),
        }
        let roster: Vec<String> = self
            .squad_members(squad_id)
            .unwrap_or_default()
            .iter()
            .filter_map(lookup)
            .map(|m| {
                if m.is_agent() {
                    format!("{}（智能体）", m.name)
                } else {
                    m.name.clone()
                }
            })
            .collect();
        if !roster.is_empty() {
            lines.push(format!("成员：{}", roster.join("、")));
        }
        lines.push("需要队友接手时，在评论里 @ 对应名字。".into());
        Some(lines.join("\n"))
    }

    /// 改小队：名字、描述、队长。
    ///
    /// 队长与成员的关系是「队长自动算成员」：换队长或清掉队长时，
    /// 旧队长会一并退出成员，免得成员名单里挂着一个其实已经不带队的人。
    /// 仍想留他当普通成员，调用方随后再 `add_squad_member` 一次即可。
    pub fn update_squad(&self, mut squad: Squad) -> ServiceResult<Squad> {
        squad.workspace_id = self.workspace().id;
        let name = squad.name.trim().to_string();
        if name.is_empty() {
            return Err(ServiceError::invalid("小队名字不能为空"));
        }
        if self.squads()?.iter().any(|s| s.id != squad.id && s.name == name) {
            return Err(ServiceError::invalid(format!("小队名字「{name}」已被占用")));
        }
        squad.name = name;
        if let Some(leader) = squad.leader_id {
            self.ensure_member(leader)?;
        }
        // 换队长前先记住旧队长
        let old_leader = self
            .store()
            .get_squad(squad.id)?
            .and_then(|s| s.leader_id)
            .filter(|old| Some(*old) != squad.leader_id);
        squad.updated_at = now();
        self.store().update_squad(&squad)?;
        // 队长自动算小队成员
        if let Some(leader) = squad.leader_id {
            self.store().add_squad_member(squad.id, leader)?;
        }
        // 旧队长卸任：退出成员
        if let Some(old) = old_leader {
            self.store().remove_squad_member(squad.id, old)?;
        }
        Ok(squad)
    }

    /// 删小队。任务上的小队引用会被清掉。
    pub fn delete_squad(&self, id: SquadId) -> ServiceResult<()> {
        if !self.store().delete_squad(id)? {
            return Err(ServiceError::not_found("小队", id));
        }
        Ok(())
    }

    /// 队长必须是工作区里存在的成员。
    pub(crate) fn ensure_member(&self, id: MemberId) -> ServiceResult<()> {
        if self.members()?.iter().any(|m| m.id == id) {
            Ok(())
        } else {
            Err(ServiceError::not_found("成员", id))
        }
    }

    /// 把人加进小队。
    pub fn add_squad_member(&self, squad_id: SquadId, member_id: MemberId) -> ServiceResult<()> {
        let _ = self.squad(squad_id)?;
        self.ensure_member(member_id)?;
        self.store().add_squad_member(squad_id, member_id)?;
        Ok(())
    }

    /// 把人移出小队。
    ///
    /// 移出的正好是队长时，顺手清掉队长：否则小队会留一个不在成员里的队长，
    /// 任务挂上去也找不到人接。
    pub fn remove_squad_member(&self, squad_id: SquadId, member_id: MemberId) -> ServiceResult<()> {
        let mut squad = self.squad(squad_id)?;
        self.store().remove_squad_member(squad_id, member_id)?;
        if squad.leader_id == Some(member_id) {
            squad.leader_id = None;
            squad.updated_at = now();
            self.store().update_squad(&squad)?;
        }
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
