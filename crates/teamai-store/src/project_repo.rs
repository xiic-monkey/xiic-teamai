//! 项目 / 项目文档 / 项目级访问白名单。

use crate::{Store, StoreResult, collect, enum_str, opt_one, parse_enum, read_id};
use rusqlite::params;
use teamai_core::ids::{DocId, MemberId, ProjectId, WorkspaceId};
use teamai_core::project::{AccessLevel, Project, ProjectAccess, ProjectDoc, VcsProvider};

const PROJECT_COLS: &str =
    "id,workspace_id,name,key,description,repo_url,vcs,default_branch,created_at,updated_at";
const DOC_COLS: &str = "id,project_id,title,body,created_at,updated_at,source,revision";

impl Store {
    // ------------------------------------------------------------ 项目

    pub fn insert_project(&self, p: &Project) -> StoreResult<()> {
        self.db().execute(
            "INSERT INTO projects
             (id,workspace_id,name,key,description,repo_url,vcs,default_branch,created_at,updated_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![
                p.id.to_string(),
                p.workspace_id.to_string(),
                p.name,
                p.key,
                p.description,
                p.repo_url,
                enum_str(&p.vcs)?,
                p.default_branch,
                p.created_at,
                p.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn update_project(&self, p: &Project) -> StoreResult<()> {
        self.db().execute(
            "UPDATE projects SET name=?2, key=?3, description=?4, repo_url=?5, vcs=?6,
                default_branch=?7, updated_at=?8 WHERE id=?1",
            params![
                p.id.to_string(),
                p.name,
                p.key,
                p.description,
                p.repo_url,
                enum_str(&p.vcs)?,
                p.default_branch,
                p.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_project(&self, id: ProjectId) -> StoreResult<Option<Project>> {
        let conn = self.db();
        opt_one(
            &conn,
            &format!("SELECT {PROJECT_COLS} FROM projects WHERE id=?1"),
            [id.to_string()],
            row_to_project,
        )
    }

    pub fn list_projects(&self, workspace_id: WorkspaceId) -> StoreResult<Vec<Project>> {
        let conn = self.db();
        let mut stmt = conn.prepare(&format!(
            "SELECT {PROJECT_COLS} FROM projects WHERE workspace_id=?1 ORDER BY created_at"
        ))?;
        let rows = stmt.query_map([workspace_id.to_string()], row_to_project)?;
        collect(rows)
    }

    pub fn delete_project(&self, id: ProjectId) -> StoreResult<bool> {
        let n = self
            .db()
            .execute("DELETE FROM projects WHERE id=?1", [id.to_string()])?;
        Ok(n > 0)
    }

    // ------------------------------------------------------------ 文档

    pub fn insert_project_doc(&self, d: &ProjectDoc) -> StoreResult<()> {
        self.db().execute(
            "INSERT INTO project_docs
                (id,project_id,title,body,created_at,updated_at,source,revision)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
            params![
                d.id.to_string(),
                d.project_id.to_string(),
                d.title,
                d.body,
                d.created_at,
                d.updated_at,
                enum_str(&d.source)?,
                d.revision,
            ],
        )?;
        Ok(())
    }

    pub fn update_project_doc(&self, d: &ProjectDoc) -> StoreResult<()> {
        self.db().execute(
            "UPDATE project_docs
             SET title=?2, body=?3, updated_at=?4, source=?5, revision=?6
             WHERE id=?1",
            params![
                d.id.to_string(),
                d.title,
                d.body,
                d.updated_at,
                enum_str(&d.source)?,
                d.revision,
            ],
        )?;
        Ok(())
    }

    pub fn list_project_docs(&self, project_id: ProjectId) -> StoreResult<Vec<ProjectDoc>> {
        let conn = self.db();
        let mut stmt = conn.prepare(&format!(
            "SELECT {DOC_COLS} FROM project_docs WHERE project_id=?1 ORDER BY created_at"
        ))?;
        let rows = stmt.query_map([project_id.to_string()], row_to_doc)?;
        collect(rows)
    }

    pub fn delete_project_doc(&self, id: DocId) -> StoreResult<bool> {
        let n = self
            .db()
            .execute("DELETE FROM project_docs WHERE id=?1", [id.to_string()])?;
        Ok(n > 0)
    }

    // ------------------------------------------------------------ 访问白名单

    pub fn set_project_access(
        &self,
        project_id: ProjectId,
        member_id: MemberId,
        level: AccessLevel,
    ) -> StoreResult<()> {
        self.db().execute(
            "INSERT INTO project_access (project_id,member_id,level) VALUES (?1,?2,?3)
             ON CONFLICT(project_id,member_id) DO UPDATE SET level=excluded.level",
            params![
                project_id.to_string(),
                member_id.to_string(),
                enum_str(&level)?
            ],
        )?;
        Ok(())
    }

    pub fn list_project_access(&self, project_id: ProjectId) -> StoreResult<Vec<ProjectAccess>> {
        let conn = self.db();
        let mut stmt =
            conn.prepare("SELECT project_id,member_id,level FROM project_access WHERE project_id=?1")?;
        let rows = stmt.query_map([project_id.to_string()], |row| {
            Ok(ProjectAccess {
                project_id: read_id(&row.get::<_, String>(0)?, 0)?,
                member_id: read_id(&row.get::<_, String>(1)?, 1)?,
                level: parse_enum::<AccessLevel>(&row.get::<_, String>(2)?, 2)?,
            })
        })?;
        collect(rows)
    }

    pub fn remove_project_access(
        &self,
        project_id: ProjectId,
        member_id: MemberId,
    ) -> StoreResult<()> {
        self.db().execute(
            "DELETE FROM project_access WHERE project_id=?1 AND member_id=?2",
            params![project_id.to_string(), member_id.to_string()],
        )?;
        Ok(())
    }
}

fn row_to_project(row: &rusqlite::Row<'_>) -> rusqlite::Result<Project> {
    Ok(Project {
        id: read_id(&row.get::<_, String>(0)?, 0)?,
        workspace_id: read_id(&row.get::<_, String>(1)?, 1)?,
        name: row.get(2)?,
        key: row.get(3)?,
        description: row.get(4)?,
        repo_url: row.get(5)?,
        vcs: parse_enum::<VcsProvider>(&row.get::<_, String>(6)?, 6)?,
        default_branch: row.get(7)?,
        created_at: row.get(8)?,
        updated_at: row.get(9)?,
    })
}

fn row_to_doc(row: &rusqlite::Row<'_>) -> rusqlite::Result<ProjectDoc> {
    Ok(ProjectDoc {
        id: read_id(&row.get::<_, String>(0)?, 0)?,
        project_id: read_id(&row.get::<_, String>(1)?, 1)?,
        title: row.get(2)?,
        body: row.get(3)?,
        created_at: row.get(4)?,
        updated_at: row.get(5)?,
        source: parse_enum(&row.get::<_, String>(6)?, 6)?,
        revision: row.get(7)?,
    })
}
