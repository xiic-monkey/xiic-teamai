//! 保存视图的持久化。

use crate::{
    Store, StoreResult, collect, enum_str, parse_enum, read_id, read_json, read_opt_id, write_json,
};
use rusqlite::params;
use teamai_core::ids::{IssueViewId, MemberId, ProjectId, WorkspaceId};
use teamai_core::issue_view::{
    IssueView, IssueViewScopeType, IssueViewScopeVariant, IssueViewVisibility,
};

const VIEW_COLS: &str = "id,workspace_id,owner_id,name,scope_type,scope_id,scope_variant,\
visibility,definition_version,query,display,revision,created_at,updated_at";

fn row_to_view(row: &rusqlite::Row<'_>) -> rusqlite::Result<IssueView> {
    Ok(IssueView {
        id: read_id(&row.get::<_, String>(0)?, 0)?,
        workspace_id: read_id(&row.get::<_, String>(1)?, 1)?,
        owner_id: read_id(&row.get::<_, String>(2)?, 2)?,
        name: row.get(3)?,
        scope_type: parse_enum::<IssueViewScopeType>(&row.get::<_, String>(4)?, 4)?,
        scope_id: read_opt_id::<ProjectId>(row.get(5)?, 5)?,
        scope_variant: match row.get::<_, Option<String>>(6)? {
            Some(raw) => Some(parse_enum::<IssueViewScopeVariant>(&raw, 6)?),
            None => None,
        },
        visibility: parse_enum::<IssueViewVisibility>(&row.get::<_, String>(7)?, 7)?,
        definition_version: row.get(8)?,
        query: read_json(&row.get::<_, String>(9)?, 9)?,
        display: read_json(&row.get::<_, String>(10)?, 10)?,
        revision: row.get(11)?,
        created_at: row.get(12)?,
        updated_at: row.get(13)?,
    })
}

impl Store {
    pub fn insert_issue_view(&self, view: &IssueView) -> StoreResult<()> {
        self.db().execute(
            "INSERT INTO issue_views (
                id,workspace_id,owner_id,name,scope_type,scope_id,scope_variant,
                visibility,definition_version,query,display,revision,created_at,updated_at
             ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
            params![
                view.id.to_string(),
                view.workspace_id.to_string(),
                view.owner_id.to_string(),
                view.name,
                enum_str(&view.scope_type)?,
                view.scope_id.map(|id| id.to_string()),
                match view.scope_variant {
                    Some(variant) => Some(enum_str(&variant)?),
                    None => None,
                },
                enum_str(&view.visibility)?,
                view.definition_version,
                write_json(&view.query)?,
                write_json(&view.display)?,
                view.revision,
                view.created_at,
                view.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_issue_view(&self, id: IssueViewId) -> StoreResult<Option<IssueView>> {
        let conn = self.db();
        let mut stmt = conn.prepare(&format!(
            "SELECT {VIEW_COLS} FROM issue_views WHERE id=?1"
        ))?;
        let rows = stmt.query_map([id.to_string()], row_to_view)?;
        Ok(collect(rows)?.into_iter().next())
    }

    /// 工作区内所有视图，按创建先后排列（调用方再按可见性过滤）。
    pub fn list_issue_views(&self, workspace_id: WorkspaceId) -> StoreResult<Vec<IssueView>> {
        let conn = self.db();
        let mut stmt = conn.prepare(&format!(
            "SELECT {VIEW_COLS} FROM issue_views
             WHERE workspace_id=?1 ORDER BY created_at ASC, rowid ASC"
        ))?;
        let rows = stmt.query_map([workspace_id.to_string()], row_to_view)?;
        collect(rows)
    }

    /// 某个成员能看到的视图：自己的私有视图 + 工作区共享视图。
    pub fn list_issue_views_for_user(
        &self,
        workspace_id: WorkspaceId,
        user_id: MemberId,
    ) -> StoreResult<Vec<IssueView>> {
        let conn = self.db();
        let mut stmt = conn.prepare(&format!(
            "SELECT {VIEW_COLS} FROM issue_views
             WHERE workspace_id=?1 AND (owner_id=?2 OR visibility='workspace')
             ORDER BY created_at ASC, rowid ASC"
        ))?;
        let rows = stmt.query_map(
            params![workspace_id.to_string(), user_id.to_string()],
            row_to_view,
        )?;
        collect(rows)
    }

    pub fn count_issue_views_by_owner(
        &self,
        workspace_id: WorkspaceId,
        owner_id: MemberId,
    ) -> StoreResult<i64> {
        let conn = self.db();
        Ok(conn.query_row(
            "SELECT COUNT(*) FROM issue_views WHERE workspace_id=?1 AND owner_id=?2",
            params![workspace_id.to_string(), owner_id.to_string()],
            |r| r.get(0),
        )?)
    }

    /// 乐观锁更新：只有 revision 仍等于 expected 时才写入并 +1。
    pub fn update_issue_view(
        &self,
        view: &IssueView,
        expected_revision: i64,
    ) -> StoreResult<bool> {
        let n = self.db().execute(
            "UPDATE issue_views SET
                name=?2, scope_variant=?3, visibility=?4, definition_version=?5,
                query=?6, display=?7, revision=?8, updated_at=?9
             WHERE id=?1 AND revision=?10",
            params![
                view.id.to_string(),
                view.name,
                match view.scope_variant {
                    Some(variant) => Some(enum_str(&variant)?),
                    None => None,
                },
                enum_str(&view.visibility)?,
                view.definition_version,
                write_json(&view.query)?,
                write_json(&view.display)?,
                view.revision,
                view.updated_at,
                expected_revision,
            ],
        )?;
        Ok(n > 0)
    }

    pub fn delete_issue_view(&self, id: IssueViewId) -> StoreResult<bool> {
        let n = self
            .db()
            .execute("DELETE FROM issue_views WHERE id=?1", [id.to_string()])?;
        Ok(n > 0)
    }
}
