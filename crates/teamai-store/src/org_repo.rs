//! 工作区 / 成员 / 邀请 / 小队 / 技能。

use crate::{Store, StoreResult, collect, enum_str, opt_one, parse_enum, read_id, write_json};
use rusqlite::params;
use teamai_core::ids::{
    AgentId, InvitationId, MemberId, SkillId, SquadId, TokenId, WorkspaceId,
};
use teamai_core::org::{
    AgentAccess, Invitation, InvitationStatus, Member, MemberKind, MemberToken, Role, Skill,
    SkillSource, Squad, Workspace,
};

const WS_COLS: &str = "id,name,slug,created_at,updated_at";
const MEMBER_COLS: &str = "id,workspace_id,name,email,role,kind,agent_id,avatar,created_at";
const INV_COLS: &str = "id,workspace_id,email,role,status,created_at";
const SQUAD_COLS: &str = "id,workspace_id,name,description,leader_id,created_at,updated_at";
const SKILL_COLS: &str =
    "id,workspace_id,name,description,body,tags,source,version,enabled,created_at,updated_at";
const TOKEN_COLS: &str =
    "id,workspace_id,member_id,name,token_hash,created_at,last_used_at";

impl Store {
    // ------------------------------------------------------------ 工作区

    pub fn insert_workspace(&self, w: &Workspace) -> StoreResult<()> {
        self.db().execute(
            "INSERT INTO workspaces (id,name,slug,created_at,updated_at) VALUES (?1,?2,?3,?4,?5)",
            params![w.id.to_string(), w.name, w.slug, w.created_at, w.updated_at],
        )?;
        Ok(())
    }

    pub fn update_workspace(&self, w: &Workspace) -> StoreResult<()> {
        self.db().execute(
            "UPDATE workspaces SET name=?2, slug=?3, updated_at=?4 WHERE id=?1",
            params![w.id.to_string(), w.name, w.slug, w.updated_at],
        )?;
        Ok(())
    }

    pub fn get_workspace(&self, id: WorkspaceId) -> StoreResult<Option<Workspace>> {
        let conn = self.db();
        opt_one(
            &conn,
            &format!("SELECT {WS_COLS} FROM workspaces WHERE id=?1"),
            [id.to_string()],
            row_to_workspace,
        )
    }

    pub fn get_workspace_by_slug(&self, slug: &str) -> StoreResult<Option<Workspace>> {
        let conn = self.db();
        opt_one(
            &conn,
            &format!("SELECT {WS_COLS} FROM workspaces WHERE slug=?1"),
            [slug.to_string()],
            row_to_workspace,
        )
    }

    pub fn list_workspaces(&self) -> StoreResult<Vec<Workspace>> {
        let conn = self.db();
        let mut stmt = conn.prepare(&format!("SELECT {WS_COLS} FROM workspaces ORDER BY created_at"))?;
        let rows = stmt.query_map([], row_to_workspace)?;
        collect(rows)
    }

    /// 删工作区会级联清掉所有子表（外键 ON DELETE CASCADE）。
    /// 事件表故意不挂外键，审计记录留着。
    pub fn delete_workspace(&self, id: WorkspaceId) -> StoreResult<bool> {
        let mut conn = self.db();
        let tx = conn.transaction()?;
        tx.execute(
            "DELETE FROM events WHERE workspace_id=?1",
            [id.to_string()],
        )?;
        let n = tx.execute("DELETE FROM workspaces WHERE id=?1", [id.to_string()])?;
        tx.commit()?;
        Ok(n > 0)
    }

    /// 最近活跃的工作区（按任务更新时间），启动时用来选中默认工作区。
    pub fn default_workspace(&self) -> StoreResult<Option<Workspace>> {
        let conn = self.db();
        opt_one(
            &conn,
            &format!(
                "SELECT {WS_COLS} FROM workspaces
                 ORDER BY COALESCE(
                    (SELECT MAX(updated_at) FROM issues WHERE issues.workspace_id = workspaces.id),
                    workspaces.updated_at
                 ) DESC, created_at DESC LIMIT 1"
            ),
            [],
            row_to_workspace,
        )
    }

    // ------------------------------------------------------------ 成员

    pub fn insert_member(&self, m: &Member) -> StoreResult<()> {
        self.db().execute(
            "INSERT INTO members (id,workspace_id,name,email,role,kind,agent_id,avatar,created_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![
                m.id.to_string(),
                m.workspace_id.to_string(),
                m.name,
                m.email,
                enum_str(&m.role)?,
                enum_str(&m.kind)?,
                m.agent_id.map(|a| a.to_string()),
                m.avatar,
                m.created_at,
            ],
        )?;
        Ok(())
    }

    pub fn update_member(&self, m: &Member) -> StoreResult<()> {
        self.db().execute(
            "UPDATE members SET name=?2, email=?3, role=?4, kind=?5, agent_id=?6, avatar=?7
             WHERE id=?1",
            params![
                m.id.to_string(),
                m.name,
                m.email,
                enum_str(&m.role)?,
                enum_str(&m.kind)?,
                m.agent_id.map(|a| a.to_string()),
                m.avatar,
            ],
        )?;
        Ok(())
    }

    pub fn get_member(&self, id: MemberId) -> StoreResult<Option<Member>> {
        let conn = self.db();
        opt_one(
            &conn,
            &format!("SELECT {MEMBER_COLS} FROM members WHERE id=?1"),
            [id.to_string()],
            row_to_member,
        )
    }

    pub fn list_members(&self, workspace_id: WorkspaceId) -> StoreResult<Vec<Member>> {
        let conn = self.db();
        let mut stmt = conn.prepare(&format!(
            "SELECT {MEMBER_COLS} FROM members WHERE workspace_id=?1 ORDER BY created_at"
        ))?;
        let rows = stmt.query_map([workspace_id.to_string()], row_to_member)?;
        collect(rows)
    }

    pub fn member_for_agent(&self, agent_id: AgentId) -> StoreResult<Option<Member>> {
        let conn = self.db();
        opt_one(
            &conn,
            &format!("SELECT {MEMBER_COLS} FROM members WHERE agent_id=?1"),
            [agent_id.to_string()],
            row_to_member,
        )
    }

    pub fn delete_member(&self, id: MemberId) -> StoreResult<bool> {
        let n = self
            .db()
            .execute("DELETE FROM members WHERE id=?1", [id.to_string()])?;
        Ok(n > 0)
    }

    // ------------------------------------------------------------ 成员令牌

    pub fn insert_member_token(&self, t: &MemberToken) -> StoreResult<()> {
        self.db().execute(
            "INSERT INTO member_tokens
             (id,workspace_id,member_id,name,token_hash,created_at,last_used_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![
                t.id.to_string(),
                t.workspace_id.to_string(),
                t.member_id.to_string(),
                t.name,
                t.token_hash,
                t.created_at,
                t.last_used_at,
            ],
        )?;
        Ok(())
    }

    pub fn list_member_tokens(&self, workspace_id: WorkspaceId) -> StoreResult<Vec<MemberToken>> {
        let conn = self.db();
        let mut stmt = conn.prepare(&format!(
            "SELECT {TOKEN_COLS} FROM member_tokens
             WHERE workspace_id=?1 ORDER BY created_at, id"
        ))?;
        let rows = stmt.query_map([workspace_id.to_string()], row_to_member_token)?;
        collect(rows)
    }

    pub fn get_member_token_by_hash(&self, hash: &str) -> StoreResult<Option<MemberToken>> {
        let conn = self.db();
        let mut stmt = conn.prepare(&format!(
            "SELECT {TOKEN_COLS} FROM member_tokens WHERE token_hash=?1"
        ))?;
        let mut rows = stmt.query_map([hash], row_to_member_token)?;
        match rows.next() {
            Some(row) => Ok(Some(row?)),
            None => Ok(None),
        }
    }

    pub fn touch_member_token(&self, id: TokenId, at: i64) -> StoreResult<()> {
        self.db().execute(
            "UPDATE member_tokens SET last_used_at=?2 WHERE id=?1",
            params![id.to_string(), at],
        )?;
        Ok(())
    }

    pub fn delete_member_token(&self, id: TokenId) -> StoreResult<bool> {
        let n = self
            .db()
            .execute("DELETE FROM member_tokens WHERE id=?1", [id.to_string()])?;
        Ok(n > 0)
    }

    // ------------------------------------------------------------ 智能体访问范围

    pub fn insert_agent_access(&self, a: &AgentAccess) -> StoreResult<()> {
        self.db().execute(
            "INSERT OR IGNORE INTO agent_access (member_id, agent_id, created_at)
             VALUES (?1,?2,?3)",
            params![
                a.member_id.to_string(),
                a.agent_id.to_string(),
                a.created_at
            ],
        )?;
        Ok(())
    }

    pub fn list_agent_access(&self, member_id: MemberId) -> StoreResult<Vec<AgentAccess>> {
        let conn = self.db();
        let mut stmt = conn.prepare(
            "SELECT member_id, agent_id, created_at FROM agent_access
             WHERE member_id=?1 ORDER BY created_at, agent_id",
        )?;
        let rows = stmt.query_map([member_id.to_string()], |row| {
            Ok(AgentAccess {
                member_id: read_id(&row.get::<_, String>(0)?, 0)?,
                agent_id: read_id(&row.get::<_, String>(1)?, 1)?,
                created_at: row.get(2)?,
            })
        })?;
        collect(rows)
    }

    pub fn delete_agent_access(
        &self,
        member_id: MemberId,
        agent_id: AgentId,
    ) -> StoreResult<bool> {
        let n = self.db().execute(
            "DELETE FROM agent_access WHERE member_id=?1 AND agent_id=?2",
            params![member_id.to_string(), agent_id.to_string()],
        )?;
        Ok(n > 0)
    }

    // ------------------------------------------------------------ 邀请

    pub fn insert_invitation(&self, i: &Invitation) -> StoreResult<()> {
        self.db().execute(
            "INSERT INTO invitations (id,workspace_id,email,role,status,created_at)
             VALUES (?1,?2,?3,?4,?5,?6)",
            params![
                i.id.to_string(),
                i.workspace_id.to_string(),
                i.email,
                enum_str(&i.role)?,
                enum_str(&i.status)?,
                i.created_at,
            ],
        )?;
        Ok(())
    }

    pub fn update_invitation_status(
        &self,
        id: InvitationId,
        status: InvitationStatus,
    ) -> StoreResult<()> {
        self.db().execute(
            "UPDATE invitations SET status=?2 WHERE id=?1",
            params![id.to_string(), enum_str(&status)?],
        )?;
        Ok(())
    }

    pub fn list_invitations(&self, workspace_id: WorkspaceId) -> StoreResult<Vec<Invitation>> {
        let conn = self.db();
        let mut stmt = conn.prepare(&format!(
            "SELECT {INV_COLS} FROM invitations WHERE workspace_id=?1 ORDER BY created_at DESC"
        ))?;
        let rows = stmt.query_map([workspace_id.to_string()], row_to_invitation)?;
        collect(rows)
    }

    // ------------------------------------------------------------ 小队

    pub fn insert_squad(&self, s: &Squad) -> StoreResult<()> {
        self.db().execute(
            "INSERT INTO squads (id,workspace_id,name,description,leader_id,created_at,updated_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![
                s.id.to_string(),
                s.workspace_id.to_string(),
                s.name,
                s.description,
                s.leader_id.map(|m| m.to_string()),
                s.created_at,
                s.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn update_squad(&self, s: &Squad) -> StoreResult<()> {
        self.db().execute(
            "UPDATE squads SET name=?2, description=?3, leader_id=?4, updated_at=?5 WHERE id=?1",
            params![
                s.id.to_string(),
                s.name,
                s.description,
                s.leader_id.map(|m| m.to_string()),
                s.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_squad(&self, id: SquadId) -> StoreResult<Option<Squad>> {
        let conn = self.db();
        opt_one(
            &conn,
            &format!("SELECT {SQUAD_COLS} FROM squads WHERE id=?1"),
            [id.to_string()],
            row_to_squad,
        )
    }

    pub fn list_squads(&self, workspace_id: WorkspaceId) -> StoreResult<Vec<Squad>> {
        let conn = self.db();
        let mut stmt = conn.prepare(&format!(
            "SELECT {SQUAD_COLS} FROM squads WHERE workspace_id=?1 ORDER BY created_at"
        ))?;
        let rows = stmt.query_map([workspace_id.to_string()], row_to_squad)?;
        collect(rows)
    }

    pub fn delete_squad(&self, id: SquadId) -> StoreResult<bool> {
        let n = self
            .db()
            .execute("DELETE FROM squads WHERE id=?1", [id.to_string()])?;
        Ok(n > 0)
    }

    pub fn add_squad_member(&self, squad_id: SquadId, member_id: MemberId) -> StoreResult<()> {
        self.db().execute(
            "INSERT OR IGNORE INTO squad_members (squad_id,member_id) VALUES (?1,?2)",
            params![squad_id.to_string(), member_id.to_string()],
        )?;
        Ok(())
    }

    pub fn remove_squad_member(&self, squad_id: SquadId, member_id: MemberId) -> StoreResult<()> {
        self.db().execute(
            "DELETE FROM squad_members WHERE squad_id=?1 AND member_id=?2",
            params![squad_id.to_string(), member_id.to_string()],
        )?;
        Ok(())
    }

    pub fn list_squad_members(&self, squad_id: SquadId) -> StoreResult<Vec<MemberId>> {
        let conn = self.db();
        let mut stmt =
            conn.prepare("SELECT member_id FROM squad_members WHERE squad_id=?1 ORDER BY rowid")?;
        let rows = stmt.query_map([squad_id.to_string()], |row| {
            read_id(&row.get::<_, String>(0)?, 0)
        })?;
        collect(rows)
    }

    pub fn squads_of_member(&self, member_id: MemberId) -> StoreResult<Vec<SquadId>> {
        let conn = self.db();
        let mut stmt =
            conn.prepare("SELECT squad_id FROM squad_members WHERE member_id=?1")?;
        let rows = stmt.query_map([member_id.to_string()], |row| {
            read_id(&row.get::<_, String>(0)?, 0)
        })?;
        collect(rows)
    }

    // ------------------------------------------------------------ 技能

    pub fn insert_skill(&self, s: &Skill) -> StoreResult<()> {
        self.db().execute(
            "INSERT INTO skills
             (id,workspace_id,name,description,body,tags,source,version,enabled,created_at,updated_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
            params![
                s.id.to_string(),
                s.workspace_id.to_string(),
                s.name,
                s.description,
                s.body,
                write_json(&s.tags)?,
                enum_str(&s.source)?,
                s.version,
                crate::b2i(s.enabled),
                s.created_at,
                s.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn update_skill(&self, s: &Skill) -> StoreResult<()> {
        self.db().execute(
            "UPDATE skills SET name=?2, description=?3, body=?4, tags=?5, source=?6,
                version=?7, enabled=?8, updated_at=?9 WHERE id=?1",
            params![
                s.id.to_string(),
                s.name,
                s.description,
                s.body,
                write_json(&s.tags)?,
                enum_str(&s.source)?,
                s.version,
                crate::b2i(s.enabled),
                s.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_skill(&self, id: SkillId) -> StoreResult<Option<Skill>> {
        let conn = self.db();
        opt_one(
            &conn,
            &format!("SELECT {SKILL_COLS} FROM skills WHERE id=?1"),
            [id.to_string()],
            row_to_skill,
        )
    }

    pub fn list_skills(&self, workspace_id: WorkspaceId) -> StoreResult<Vec<Skill>> {
        let conn = self.db();
        let mut stmt = conn.prepare(&format!(
            "SELECT {SKILL_COLS} FROM skills WHERE workspace_id=?1 ORDER BY name"
        ))?;
        let rows = stmt.query_map([workspace_id.to_string()], row_to_skill)?;
        collect(rows)
    }

    pub fn delete_skill(&self, id: SkillId) -> StoreResult<bool> {
        let n = self
            .db()
            .execute("DELETE FROM skills WHERE id=?1", [id.to_string()])?;
        Ok(n > 0)
    }
}

// ------------------------------------------------------------ 行映射

fn row_to_workspace(row: &rusqlite::Row<'_>) -> rusqlite::Result<Workspace> {
    Ok(Workspace {
        id: read_id(&row.get::<_, String>(0)?, 0)?,
        name: row.get(1)?,
        slug: row.get(2)?,
        created_at: row.get(3)?,
        updated_at: row.get(4)?,
    })
}

fn row_to_member(row: &rusqlite::Row<'_>) -> rusqlite::Result<Member> {
    Ok(Member {
        id: read_id(&row.get::<_, String>(0)?, 0)?,
        workspace_id: read_id(&row.get::<_, String>(1)?, 1)?,
        name: row.get(2)?,
        email: row.get(3)?,
        role: parse_enum::<Role>(&row.get::<_, String>(4)?, 4)?,
        kind: parse_enum::<MemberKind>(&row.get::<_, String>(5)?, 5)?,
        agent_id: crate::read_opt_id(row.get(6)?, 6)?,
        avatar: row.get(7)?,
        created_at: row.get(8)?,
    })
}

fn row_to_invitation(row: &rusqlite::Row<'_>) -> rusqlite::Result<Invitation> {
    Ok(Invitation {
        id: read_id(&row.get::<_, String>(0)?, 0)?,
        workspace_id: read_id(&row.get::<_, String>(1)?, 1)?,
        email: row.get(2)?,
        role: parse_enum::<Role>(&row.get::<_, String>(3)?, 3)?,
        status: parse_enum::<InvitationStatus>(&row.get::<_, String>(4)?, 4)?,
        created_at: row.get(5)?,
    })
}

fn row_to_squad(row: &rusqlite::Row<'_>) -> rusqlite::Result<Squad> {
    Ok(Squad {
        id: read_id(&row.get::<_, String>(0)?, 0)?,
        workspace_id: read_id(&row.get::<_, String>(1)?, 1)?,
        name: row.get(2)?,
        description: row.get(3)?,
        leader_id: crate::read_opt_id(row.get(4)?, 4)?,
        created_at: row.get(5)?,
        updated_at: row.get(6)?,
    })
}

fn row_to_skill(row: &rusqlite::Row<'_>) -> rusqlite::Result<Skill> {
    Ok(Skill {
        id: read_id(&row.get::<_, String>(0)?, 0)?,
        workspace_id: read_id(&row.get::<_, String>(1)?, 1)?,
        name: row.get(2)?,
        description: row.get(3)?,
        body: row.get(4)?,
        tags: crate::read_json(&row.get::<_, String>(5)?, 5)?,
        source: parse_enum::<SkillSource>(&row.get::<_, String>(6)?, 6)?,
        version: row.get(7)?,
        enabled: row.get::<_, i64>(8)? != 0,
        created_at: row.get(9)?,
        updated_at: row.get(10)?,
    })
}

fn row_to_member_token(row: &rusqlite::Row<'_>) -> rusqlite::Result<MemberToken> {
    Ok(MemberToken {
        id: read_id(&row.get::<_, String>(0)?, 0)?,
        workspace_id: read_id(&row.get::<_, String>(1)?, 1)?,
        member_id: read_id(&row.get::<_, String>(2)?, 2)?,
        name: row.get(3)?,
        token_hash: row.get(4)?,
        created_at: row.get(5)?,
        last_used_at: row.get(6)?,
    })
}
