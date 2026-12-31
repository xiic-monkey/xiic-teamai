//! 批量编辑记录的持久化与事务性撤销。

use crate::issue_repo::{replace_issue_labels, update_issue_row};
use crate::{
    Store, StoreResult, collect, read_id, read_json, read_opt_id, write_json,
};
use rusqlite::{Connection, params};
use teamai_core::ids::{BatchId, IssueId, LabelId, MemberId, WorkspaceId};
use teamai_core::issue::Issue;
use teamai_core::issue_batch::IssueBatch;

const BATCH_COLS: &str = "id,workspace_id,actor_id,summary,issue_count,items,created_at,\
undone_at,undone_by";

fn row_to_batch(row: &rusqlite::Row<'_>) -> rusqlite::Result<IssueBatch> {
    Ok(IssueBatch {
        id: read_id(&row.get::<_, String>(0)?, 0)?,
        workspace_id: read_id(&row.get::<_, String>(1)?, 1)?,
        actor_id: read_id(&row.get::<_, String>(2)?, 2)?,
        summary: row.get(3)?,
        issue_count: row.get::<_, i64>(4)? as usize,
        items: read_json(&row.get::<_, String>(5)?, 5)?,
        created_at: row.get(6)?,
        undone_at: row.get(7)?,
        undone_by: read_opt_id::<MemberId>(row.get(8)?, 8)?,
    })
}

fn insert_batch_row(conn: &Connection, batch: &IssueBatch) -> StoreResult<()> {
    conn.execute(
        "INSERT INTO issue_batches (
            id,workspace_id,actor_id,summary,issue_count,items,created_at,undone_at,undone_by
         ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
        params![
            batch.id.to_string(),
            batch.workspace_id.to_string(),
            batch.actor_id.to_string(),
            batch.summary,
            batch.issue_count as i64,
            write_json(&batch.items)?,
            batch.created_at,
            batch.undone_at,
            batch.undone_by.map(|id| id.to_string()),
        ],
    )?;
    Ok(())
}

impl Store {
    pub fn get_issue_batch(&self, id: BatchId) -> StoreResult<Option<IssueBatch>> {
        let conn = self.db();
        let mut stmt = conn.prepare(&format!(
            "SELECT {BATCH_COLS} FROM issue_batches WHERE id=?1"
        ))?;
        let rows = stmt.query_map([id.to_string()], row_to_batch)?;
        Ok(collect(rows)?.into_iter().next())
    }

    /// 某个成员最近一次尚未撤销的批量编辑。
    pub fn latest_issue_batch(
        &self,
        workspace_id: WorkspaceId,
        actor_id: MemberId,
    ) -> StoreResult<Option<IssueBatch>> {
        let conn = self.db();
        let mut stmt = conn.prepare(&format!(
            "SELECT {BATCH_COLS} FROM issue_batches
             WHERE workspace_id=?1 AND actor_id=?2 AND undone_at IS NULL
             ORDER BY created_at DESC, rowid DESC LIMIT 1"
        ))?;
        let rows = stmt.query_map(
            params![workspace_id.to_string(), actor_id.to_string()],
            row_to_batch,
        )?;
        Ok(collect(rows)?.into_iter().next())
    }

    /// 某个成员最近的批量编辑记录（含已撤销），按时间倒序。
    pub fn list_issue_batches(
        &self,
        workspace_id: WorkspaceId,
        actor_id: MemberId,
        limit: usize,
    ) -> StoreResult<Vec<IssueBatch>> {
        let conn = self.db();
        let mut stmt = conn.prepare(&format!(
            "SELECT {BATCH_COLS} FROM issue_batches
             WHERE workspace_id=?1 AND actor_id=?2
             ORDER BY created_at DESC, rowid DESC LIMIT ?3"
        ))?;
        let rows = stmt.query_map(
            params![
                workspace_id.to_string(),
                actor_id.to_string(),
                limit as i64
            ],
            row_to_batch,
        )?;
        collect(rows)
    }

    /// 在一个事务里写入批量修改后的任务、标签关系和批量记录。
    pub fn apply_issue_batch(
        &self,
        issues: &[Issue],
        label_replacements: &[(IssueId, Vec<LabelId>)],
        batch: &IssueBatch,
    ) -> StoreResult<()> {
        let mut conn = self.db();
        let tx = conn.transaction()?;
        for issue in issues {
            update_issue_row(&tx, issue)?;
        }
        for (issue_id, labels) in label_replacements {
            replace_issue_labels(&tx, *issue_id, labels)?;
        }
        insert_batch_row(&tx, batch)?;
        tx.commit()?;
        Ok(())
    }

    /// 在一个事务里恢复任务、标签关系并标记批量记录已撤销。
    /// 返回 `false` 表示该批次已被其他请求撤销（事务不提交）。
    pub fn undo_issue_batch(
        &self,
        issues: &[Issue],
        label_replacements: &[(IssueId, Vec<LabelId>)],
        batch_id: BatchId,
        undone_by: MemberId,
        undone_at: i64,
    ) -> StoreResult<bool> {
        let mut conn = self.db();
        let tx = conn.transaction()?;
        for issue in issues {
            update_issue_row(&tx, issue)?;
        }
        for (issue_id, labels) in label_replacements {
            replace_issue_labels(&tx, *issue_id, labels)?;
        }
        let changed = tx.execute(
            "UPDATE issue_batches SET undone_at=?2, undone_by=?3
             WHERE id=?1 AND undone_at IS NULL",
            params![
                batch_id.to_string(),
                undone_at,
                undone_by.to_string()
            ],
        )?;
        if changed == 0 {
            return Ok(false);
        }
        tx.commit()?;
        Ok(true)
    }
}
