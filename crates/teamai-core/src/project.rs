//! 项目：任务的归属容器，也是仓库与文档的挂载点。

use crate::error::{CoreError, CoreResult};
use crate::ids::{DocId, MemberId, ProjectId, WorkspaceId};
use crate::time::now_ms;
use crate::workflow::WorkflowState;
use serde::{Deserialize, Serialize};

/// 单篇文档正文上限（字符数）。
pub const MAX_DOC_BODY_CHARS: usize = 262_144;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VcsProvider {
    None,
    GitHub,
    GitLab,
    Gitea,
    Forgejo,
}

impl VcsProvider {
    /// 从仓库地址推断托管平台；无法识别时为 `None`。
    pub fn from_repo_url(url: &str) -> Self {
        let u = url.to_ascii_lowercase();
        if u.contains("github") {
            Self::GitHub
        } else if u.contains("gitlab") {
            Self::GitLab
        } else if u.contains("gitea") {
            Self::Gitea
        } else if u.contains("forgejo") {
            Self::Forgejo
        } else {
            Self::None
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::None => "无",
            Self::GitHub => "GitHub",
            Self::GitLab => "GitLab",
            Self::Gitea => "Gitea",
            Self::Forgejo => "Forgejo",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Project {
    pub id: ProjectId,
    pub workspace_id: WorkspaceId,
    pub name: String,
    /// 短码，任务对外编号用 `KEY-123`。工作区内唯一、大写。
    pub key: String,
    pub description: String,
    pub repo_url: Option<String>,
    pub vcs: VcsProvider,
    pub default_branch: String,
    pub created_at: i64,
    pub updated_at: i64,
}

/// 项目工作流：项目未显式配置时沿用工作区状态库里的全部状态列。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectWorkflow {
    pub project_id: ProjectId,
    pub custom: bool,
    pub states: Vec<WorkflowState>,
}

impl Project {
    pub fn new(workspace_id: WorkspaceId, name: impl Into<String>, key: impl Into<String>) -> Self {
        let now = now_ms();
        Self {
            id: ProjectId::new(),
            workspace_id,
            name: name.into(),
            key: key.into().to_uppercase(),
            description: String::new(),
            repo_url: None,
            vcs: VcsProvider::None,
            default_branch: "main".into(),
            created_at: now,
            updated_at: now,
        }
    }

    pub fn validate(&self) -> CoreResult<()> {
        if self.name.trim().is_empty() {
            return Err(CoreError::invalid("项目名不能为空"));
        }
        let key = self.key.trim();
        if key.is_empty() {
            return Err(CoreError::invalid("项目短码不能为空"));
        }
        if !key.chars().all(|c| c.is_ascii_alphanumeric()) {
            return Err(CoreError::invalid("项目短码只能包含字母和数字"));
        }
        if key.len() > 10 {
            return Err(CoreError::invalid("项目短码最多 10 个字符"));
        }
        Ok(())
    }

    /// 任务对外编号，例如 `TEAM-42`。
    pub fn issue_key(&self, number: i64) -> String {
        format!("{}-{number}", self.key)
    }
}

/// 项目文档：挂给 Agent 的长期上下文（架构说明、约定、术语表）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectDoc {
    pub id: DocId,
    pub project_id: ProjectId,
    pub title: String,
    pub body: String,
    /// 当前版本号，从 1 开始；每次保存都会递增并留下历史快照。
    pub revision: i64,
    pub created_at: i64,
    pub updated_at: i64,
    pub source: DocSource,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DocSource {
    /// 在界面 / API / CLI 手写维护的文档。
    Local,
    /// 从仓库 `.teamai/docs/*.md` 同步进来的文档。
    Repo,
}

impl ProjectDoc {
    pub fn new(project_id: ProjectId, title: impl Into<String>, body: impl Into<String>) -> Self {
        let now = now_ms();
        Self {
            id: DocId::new(),
            project_id,
            title: title.into(),
            body: body.into(),
            revision: 1,
            created_at: now,
            updated_at: now,
            source: DocSource::Local,
        }
    }

    pub fn validate(&self) -> CoreResult<()> {
        if self.title.trim().is_empty() {
            return Err(CoreError::invalid("文档标题不能为空"));
        }
        if self.body.trim().is_empty() {
            return Err(CoreError::invalid("文档正文不能为空"));
        }
        if self.body.chars().count() > MAX_DOC_BODY_CHARS {
            return Err(CoreError::invalid(format!(
                "文档正文最多 {MAX_DOC_BODY_CHARS} 字"
            )));
        }
        if self.revision < 1 {
            return Err(CoreError::invalid("文档版本号必须从 1 开始"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessLevel {
    Read,
    Write,
    Admin,
}

impl AccessLevel {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
            Self::Admin => "admin",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Read => "只读",
            Self::Write => "可写",
            Self::Admin => "管理员",
        }
    }
}

impl std::str::FromStr for AccessLevel {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "read" | "reader" | "view" | "只读" => Ok(Self::Read),
            "write" | "writer" | "edit" | "可写" => Ok(Self::Write),
            "admin" | "manage" | "管理员" => Ok(Self::Admin),
            other => Err(format!("未知访问级别：{other}（read/write/admin）")),
        }
    }
}

/// 项目级白名单。没有记录时按工作区角色兜底。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectAccess {
    pub project_id: ProjectId,
    pub member_id: MemberId,
    pub level: AccessLevel,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_is_uppercased_and_used_in_issue_number() {
        let p = Project::new(WorkspaceId::new(), "Team AI", "team");
        assert_eq!(p.key, "TEAM");
        assert_eq!(p.issue_key(42), "TEAM-42");
    }

    #[test]
    fn rejects_non_ascii_key() {
        let p = Project::new(WorkspaceId::new(), "x", "团队");
        assert!(p.validate().is_err());
    }

    #[test]
    fn rejects_too_long_key() {
        let p = Project::new(WorkspaceId::new(), "x", "abcdefghijk");
        assert!(p.validate().is_err());
    }
}
