//! 自定义属性定义目录。

use crate::{
    Store, StoreResult, collect, enum_str, opt_one, parse_enum, read_id, read_json, write_json,
};
use rusqlite::{Connection, params};
use teamai_core::ids::{IssuePropertyId, WorkspaceId};
use teamai_core::property::{IssueProperty, PropertyConfig, PropertyType};

const PROPERTY_COLS: &str = "id,workspace_id,name,property_type,description,icon,config,position,archived,archived_at,created_at,updated_at";

fn row_to_property(row: &rusqlite::Row<'_>) -> rusqlite::Result<IssueProperty> {
    Ok(IssueProperty {
        id: read_id(&row.get::<_, String>(0)?, 0)?,
        workspace_id: read_id(&row.get::<_, String>(1)?, 1)?,
        name: row.get(2)?,
        property_type: parse_enum::<PropertyType>(&row.get::<_, String>(3)?, 3)?,
        description: row.get(4)?,
        icon: row.get(5)?,
        config: read_json::<PropertyConfig>(&row.get::<_, String>(6)?, 6)?,
        position: row.get(7)?,
        archived: row.get::<_, i64>(8)? != 0,
        archived_at: row.get(9)?,
        usage_count: 0,
        created_at: row.get(10)?,
        updated_at: row.get(11)?,
    })
}

pub(crate) fn load_property(
    conn: &Connection,
    id: IssuePropertyId,
) -> StoreResult<Option<IssueProperty>> {
    opt_one(
        conn,
        &format!("SELECT {PROPERTY_COLS} FROM issue_properties WHERE id=?1"),
        [id.to_string()],
        row_to_property,
    )
}

pub(crate) fn load_properties(
    conn: &Connection,
    workspace_id: WorkspaceId,
    include_archived: bool,
) -> StoreResult<Vec<IssueProperty>> {
    let mut sql = format!(
        "SELECT {PROPERTY_COLS} FROM issue_properties WHERE workspace_id=?1"
    );
    if !include_archived {
        sql.push_str(" AND archived=0");
    }
    sql.push_str(" ORDER BY position, created_at, id");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([workspace_id.to_string()], row_to_property)?;
    collect(rows)
}

impl Store {
    pub fn insert_property(&self, p: &IssueProperty) -> StoreResult<()> {
        self.db().execute(
            "INSERT INTO issue_properties
             (id,workspace_id,name,property_type,description,icon,config,position,archived,archived_at,created_at,updated_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
            params![
                p.id.to_string(),
                p.workspace_id.to_string(),
                p.name,
                enum_str(&p.property_type)?,
                p.description,
                p.icon,
                write_json(&p.config)?,
                p.position,
                crate::b2i(p.archived),
                p.archived_at,
                p.created_at,
                p.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn update_property(&self, p: &IssueProperty) -> StoreResult<()> {
        self.db().execute(
            "UPDATE issue_properties SET name=?2, property_type=?3, description=?4, icon=?5,
                config=?6, position=?7, archived=?8, archived_at=?9, updated_at=?10
             WHERE id=?1",
            params![
                p.id.to_string(),
                p.name,
                enum_str(&p.property_type)?,
                p.description,
                p.icon,
                write_json(&p.config)?,
                p.position,
                crate::b2i(p.archived),
                p.archived_at,
                p.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_property(&self, id: IssuePropertyId) -> StoreResult<Option<IssueProperty>> {
        Ok(load_property(&self.db(), id)?)
    }

    pub fn list_properties(
        &self,
        workspace_id: WorkspaceId,
        include_archived: bool,
    ) -> StoreResult<Vec<IssueProperty>> {
        Ok(load_properties(&self.db(), workspace_id, include_archived)?)
    }

    pub fn count_active_properties(&self, workspace_id: WorkspaceId) -> StoreResult<i64> {
        let conn = self.db();
        Ok(conn.query_row(
            "SELECT COUNT(*) FROM issue_properties WHERE workspace_id=?1 AND archived=0",
            [workspace_id.to_string()],
            |r| r.get(0),
        )?)
    }

    pub fn next_property_position(&self, workspace_id: WorkspaceId) -> StoreResult<f64> {
        let conn = self.db();
        let max: Option<f64> = conn.query_row(
            "SELECT MAX(position) FROM issue_properties WHERE workspace_id=?1",
            [workspace_id.to_string()],
            |r| r.get(0),
        )?;
        Ok(max.unwrap_or(0.0) + 1.0)
    }
}
