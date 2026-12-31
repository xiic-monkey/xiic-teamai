//! 组织层：工作区、成员、邀请、小队、技能。
//!
//! Multica 里「成员」既可以是人也可以是 Agent（`kind`），这样任务负责人、
//! 评论作者、评审人这些位置都能同时容纳两者，不需要两套类型。

use crate::error::{CoreError, CoreResult};
use crate::ids::{AgentId, InvitationId, MemberId, SkillId, SquadId, TokenId, WorkspaceId};
use crate::time::now_ms;
use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------- 工作区

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Workspace {
    pub id: WorkspaceId,
    pub name: String,
    /// URL 友好短名，唯一。
    pub slug: String,
    pub created_at: i64,
    pub updated_at: i64,
}

impl Workspace {
    pub fn new(name: impl Into<String>) -> Self {
        let name = name.into();
        let slug = slugify(&name);
        let now = now_ms();
        Self {
            id: WorkspaceId::new(),
            name,
            slug,
            created_at: now,
            updated_at: now,
        }
    }
}

/// 名称 → slug：小写、非字母数字折叠成 `-`。
pub fn slugify(name: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
            dash = false;
        } else if !dash && !out.is_empty() {
            out.push('-');
            dash = true;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "workspace".into()
    } else {
        trimmed
    }
}

// ---------------------------------------------------------------- 成员

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Owner,
    Admin,
    Member,
    Viewer,
}

impl Role {
    /// 权限从宽到严。任何写操作入口都应先过这里，而不是自己判 `== Admin`。
    pub fn can_manage_workspace(&self) -> bool {
        matches!(self, Self::Owner | Self::Admin)
    }

    pub fn can_write(&self) -> bool {
        matches!(self, Self::Owner | Self::Admin | Self::Member)
    }

    pub fn can_review(&self) -> bool {
        self.can_write()
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Owner => "所有者",
            Self::Admin => "管理员",
            Self::Member => "成员",
            Self::Viewer => "只读",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemberKind {
    Human,
    Agent,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Member {
    pub id: MemberId,
    pub workspace_id: WorkspaceId,
    pub name: String,
    pub email: Option<String>,
    pub role: Role,
    pub kind: MemberKind,
    /// `kind == Agent` 时指向具体智能体。
    pub agent_id: Option<AgentId>,
    pub avatar: Option<String>,
    pub created_at: i64,
}

impl Member {
    pub fn human(
        workspace_id: WorkspaceId,
        name: impl Into<String>,
        email: Option<String>,
        role: Role,
    ) -> Self {
        Self {
            id: MemberId::new(),
            workspace_id,
            name: name.into(),
            email,
            role,
            kind: MemberKind::Human,
            agent_id: None,
            avatar: None,
            created_at: now_ms(),
        }
    }

    pub fn agent(workspace_id: WorkspaceId, agent_id: AgentId, name: impl Into<String>) -> Self {
        Self {
            id: MemberId::new(),
            workspace_id,
            name: name.into(),
            email: None,
            role: Role::Member,
            kind: MemberKind::Agent,
            agent_id: Some(agent_id),
            avatar: None,
            created_at: now_ms(),
        }
    }

    pub fn is_agent(&self) -> bool {
        self.kind == MemberKind::Agent
    }
}

// ---------------------------------------------------------------- 邀请

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InvitationStatus {
    Pending,
    Accepted,
    Revoked,
}

impl InvitationStatus {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Pending => "待接受",
            Self::Accepted => "已接受",
            Self::Revoked => "已撤销",
        }
    }
}

// ---------------------------------------------------------------- API 令牌

/// 人类成员的个人访问令牌。只存 SHA-256 哈希，明文只在签发时返回一次。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemberToken {
    pub id: TokenId,
    pub workspace_id: WorkspaceId,
    pub member_id: MemberId,
    pub name: String,
    /// 令牌哈希，不随接口返回。
    #[serde(default, skip_serializing, skip_deserializing)]
    pub token_hash: String,
    pub created_at: i64,
    pub last_used_at: Option<i64>,
}

/// 成员可运行的智能体白名单。某个成员没有任何记录时按工作区角色兜底；
/// 一旦有记录，该成员只能运行白名单内的智能体（owner/admin 不受限）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentAccess {
    pub member_id: MemberId,
    pub agent_id: AgentId,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Invitation {
    pub id: InvitationId,
    pub workspace_id: WorkspaceId,
    pub email: String,
    pub role: Role,
    pub status: InvitationStatus,
    pub created_at: i64,
}

impl Invitation {
    pub fn new(workspace_id: WorkspaceId, email: impl Into<String>, role: Role) -> Self {
        Self {
            id: InvitationId::new(),
            workspace_id,
            email: email.into(),
            role,
            status: InvitationStatus::Pending,
            created_at: now_ms(),
        }
    }
}

// ---------------------------------------------------------------- 小队

/// 小队 = 人与 Agent 混编的固定小组，由 leader 接活后自行派给成员。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Squad {
    pub id: SquadId,
    pub workspace_id: WorkspaceId,
    pub name: String,
    pub description: String,
    pub leader_id: Option<MemberId>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl Squad {
    pub fn new(workspace_id: WorkspaceId, name: impl Into<String>) -> Self {
        let now = now_ms();
        Self {
            id: SquadId::new(),
            workspace_id,
            name: name.into(),
            description: String::new(),
            leader_id: None,
            created_at: now,
            updated_at: now,
        }
    }
}

// ---------------------------------------------------------------- 技能

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillSource {
    /// 工作区内手写维护
    Local,
    /// 来自项目仓库的 `.teamai/skills/*.md`
    Repo,
    /// 外部 URL 拉取
    Url,
}

/// 技能 = 一段可复用的 Markdown 指令，派发任务时按需注入 Agent 上下文。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Skill {
    pub id: SkillId,
    pub workspace_id: WorkspaceId,
    pub name: String,
    pub description: String,
    pub body: String,
    pub tags: Vec<String>,
    pub source: SkillSource,
    pub version: u32,
    pub enabled: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

impl Skill {
    pub fn new(workspace_id: WorkspaceId, name: impl Into<String>, body: impl Into<String>) -> Self {
        let now = now_ms();
        Self {
            id: SkillId::new(),
            workspace_id,
            name: name.into(),
            description: String::new(),
            body: body.into(),
            tags: Vec::new(),
            source: SkillSource::Local,
            version: 1,
            enabled: true,
            created_at: now,
            updated_at: now,
        }
    }

    pub fn validate(&self) -> CoreResult<()> {
        if self.name.trim().is_empty() {
            return Err(CoreError::invalid("技能名不能为空"));
        }
        if self.body.trim().is_empty() {
            return Err(CoreError::invalid("技能正文不能为空"));
        }
        Ok(())
    }
}

/// 传给运行时的技能上下文。运行时据此在工作区写出 provider 原生 `SKILL.md`，
/// 提示词里只带技能名、描述与路径，不再整段粘贴正文。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillContext {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub body: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles_gate_writes() {
        assert!(Role::Owner.can_manage_workspace());
        assert!(!Role::Member.can_manage_workspace());
        assert!(Role::Member.can_write());
        assert!(!Role::Viewer.can_write());
    }

    #[test]
    fn slugify_handles_chinese_and_spaces() {
        assert_eq!(slugify("My Team"), "my-team");
        assert_eq!(slugify("研发团队"), "workspace");
        assert_eq!(slugify("a__b"), "a-b");
    }

    #[test]
    fn agent_member_points_at_agent() {
        let ws = WorkspaceId::new();
        let ag = AgentId::new();
        let m = Member::agent(ws, ag, "小码");
        assert!(m.is_agent());
        assert_eq!(m.agent_id, Some(ag));
    }
}
