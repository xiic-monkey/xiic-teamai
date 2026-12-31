//! 收件箱。

use crate::{Store, StoreResult, collect, enum_str, opt_one, parse_enum, read_id};
use rusqlite::params;
use teamai_core::collab::{InboxItem, InboxKind};
use teamai_core::ids::{InboxItemId, IssueId, MemberId, ReviewId, RunId, WorkspaceId};

const INBOX_COLS: &str =
    "id,workspace_id,recipient,kind,issue_id,run_id,review_id,title,read_at,created_at";

impl Store {
    pub fn insert_inbox(&self, i: &InboxItem) -> StoreResult<()> {
        self.db().execute(
            "INSERT INTO inbox
             (id,workspace_id,recipient,kind,issue_id,run_id,review_id,title,read_at,created_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![
                i.id.to_string(),
                i.workspace_id.to_string(),
                i.recipient.to_string(),
                enum_str(&i.kind)?,
                i.issue_id.map(|x| x.to_string()),
                i.run_id.map(|x| x.to_string()),
                i.review_id.map(|x| x.to_string()),
                i.title,
                i.read_at,
                i.created_at,
            ],
        )?;
        Ok(())
    }

    /// 某人的收件箱，最新的在前。
    pub fn list_inbox(
        &self,
        recipient: MemberId,
        unread_only: bool,
        limit: usize,
    ) -> StoreResult<Vec<InboxItem>> {
        let conn = self.db();
        let sql = if unread_only {
            format!(
                "SELECT {INBOX_COLS} FROM inbox WHERE recipient=?1 AND read_at IS NULL
                 ORDER BY created_at DESC LIMIT ?2"
            )
        } else {
            format!(
                "SELECT {INBOX_COLS} FROM inbox WHERE recipient=?1
                 ORDER BY created_at DESC LIMIT ?2"
            )
        };
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(
            params![recipient.to_string(), limit as i64],
            row_to_inbox,
        )?;
        collect(rows)
    }

    pub fn unread_count(&self, recipient: MemberId) -> StoreResult<i64> {
        let conn = self.db();
        Ok(conn.query_row(
            "SELECT COUNT(*) FROM inbox WHERE recipient=?1 AND read_at IS NULL",
            [recipient.to_string()],
            |r| r.get(0),
        )?)
    }

    pub fn mark_inbox_read(&self, id: InboxItemId) -> StoreResult<()> {
        self.db().execute(
            "UPDATE inbox SET read_at=?2 WHERE id=?1 AND read_at IS NULL",
            params![id.to_string(), teamai_core::time::now_ms()],
        )?;
        Ok(())
    }

    /// 只允许收件人本人改自己的通知；返回 false 表示通知不存在或不属于该成员。
    pub fn mark_inbox_read_for(&self, id: InboxItemId, recipient: MemberId) -> StoreResult<bool> {
        let n = self.db().execute(
            "UPDATE inbox SET read_at=?3 WHERE id=?1 AND recipient=?2 AND read_at IS NULL",
            params![
                id.to_string(),
                recipient.to_string(),
                teamai_core::time::now_ms()
            ],
        )?;
        Ok(n > 0)
    }

    /// 把已读通知重新标为未读。
    pub fn mark_inbox_unread_for(&self, id: InboxItemId, recipient: MemberId) -> StoreResult<bool> {
        let n = self.db().execute(
            "UPDATE inbox SET read_at=NULL WHERE id=?1 AND recipient=?2 AND read_at IS NOT NULL",
            params![id.to_string(), recipient.to_string()],
        )?;
        Ok(n > 0)
    }

    /// 删除（归档）一条自己的通知。
    pub fn delete_inbox_for(&self, id: InboxItemId, recipient: MemberId) -> StoreResult<bool> {
        let n = self.db().execute(
            "DELETE FROM inbox WHERE id=?1 AND recipient=?2",
            params![id.to_string(), recipient.to_string()],
        )?;
        Ok(n > 0)
    }

    /// 清掉某成员所有已读通知。
    pub fn clear_read_inbox(&self, recipient: MemberId) -> StoreResult<usize> {
        let n = self.db().execute(
            "DELETE FROM inbox WHERE recipient=?1 AND read_at IS NOT NULL",
            [recipient.to_string()],
        )?;
        Ok(n)
    }

    pub fn mark_all_inbox_read(&self, recipient: MemberId) -> StoreResult<usize> {
        let n = self.db().execute(
            "UPDATE inbox SET read_at=?2 WHERE recipient=?1 AND read_at IS NULL",
            params![recipient.to_string(), teamai_core::time::now_ms()],
        )?;
        Ok(n)
    }

    /// 只把某个类型的未读通知标记为已读。
    pub fn mark_inbox_kind_read(
        &self,
        recipient: MemberId,
        kind: &str,
        now: i64,
    ) -> StoreResult<usize> {
        let n = self.db().execute(
            "UPDATE inbox SET read_at=?2 WHERE recipient=?1 AND read_at IS NULL AND kind=?3",
            params![recipient.to_string(), now, kind],
        )?;
        Ok(n)
    }

    pub fn get_inbox(&self, id: InboxItemId) -> StoreResult<Option<InboxItem>> {
        let conn = self.db();
        opt_one(
            &conn,
            &format!("SELECT {INBOX_COLS} FROM inbox WHERE id=?1"),
            [id.to_string()],
            row_to_inbox,
        )
    }

    pub fn delete_inbox(&self, id: InboxItemId) -> StoreResult<bool> {
        let n = self
            .db()
            .execute("DELETE FROM inbox WHERE id=?1", [id.to_string()])?;
        Ok(n > 0)
    }
}

fn row_to_inbox(row: &rusqlite::Row<'_>) -> rusqlite::Result<InboxItem> {
    Ok(InboxItem {
        id: read_id::<InboxItemId>(&row.get::<_, String>(0)?, 0)?,
        workspace_id: read_id::<WorkspaceId>(&row.get::<_, String>(1)?, 1)?,
        recipient: read_id(&row.get::<_, String>(2)?, 2)?,
        kind: parse_enum::<InboxKind>(&row.get::<_, String>(3)?, 3)?,
        issue_id: crate::read_opt_id::<IssueId>(row.get(4)?, 4)?,
        run_id: crate::read_opt_id::<RunId>(row.get(5)?, 5)?,
        review_id: crate::read_opt_id::<ReviewId>(row.get(6)?, 6)?,
        title: row.get(7)?,
        read_at: row.get(8)?,
        created_at: row.get(9)?,
    })
}
