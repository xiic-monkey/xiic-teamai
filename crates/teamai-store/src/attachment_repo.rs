//! 附件元数据与文件内容。

use crate::{Store, StoreResult, collect, read_id, read_opt_id};
use rusqlite::OptionalExtension;
use rusqlite::params;
use teamai_core::attachment::{Attachment, attachment_url};
use teamai_core::ids::{AttachmentId, CommentId, IssueId};

const ATTACHMENT_COLS: &str = "id,workspace_id,issue_id,comment_id,uploader_id,filename,\
content_type,size_bytes,created_at";

fn row_to_attachment(row: &rusqlite::Row<'_>) -> rusqlite::Result<Attachment> {
    let id = read_id::<AttachmentId>(&row.get::<_, String>(0)?, 0)?;
    Ok(Attachment {
        id,
        workspace_id: read_id(&row.get::<_, String>(1)?, 1)?,
        issue_id: read_id(&row.get::<_, String>(2)?, 2)?,
        comment_id: read_opt_id(row.get(3)?, 3)?,
        uploader: read_opt_id(row.get(4)?, 4)?,
        filename: row.get(5)?,
        content_type: row.get(6)?,
        size_bytes: row.get(7)?,
        url: attachment_url(id),
        created_at: row.get(8)?,
    })
}

impl Store {
    pub fn insert_attachment(&self, attachment: &Attachment, data: &[u8]) -> StoreResult<()> {
        self.db().execute(
            "INSERT INTO attachments
                (id,workspace_id,issue_id,comment_id,uploader_id,filename,content_type,
                 size_bytes,data,created_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![
                attachment.id.to_string(),
                attachment.workspace_id.to_string(),
                attachment.issue_id.to_string(),
                attachment.comment_id.map(|c| c.to_string()),
                attachment.uploader.map(|m| m.to_string()),
                attachment.filename,
                attachment.content_type,
                attachment.size_bytes,
                data,
                attachment.created_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_attachment(&self, id: AttachmentId) -> StoreResult<Option<Attachment>> {
        let conn = self.db();
        Ok(conn.query_row(
            &format!("SELECT {ATTACHMENT_COLS} FROM attachments WHERE id=?1"),
            [id.to_string()],
            row_to_attachment,
        )
        .optional()?)
    }

    pub fn attachment_data(&self, id: AttachmentId) -> StoreResult<Option<Vec<u8>>> {
        let conn = self.db();
        Ok(conn.query_row(
            "SELECT data FROM attachments WHERE id=?1",
            [id.to_string()],
            |row| row.get::<_, Vec<u8>>(0),
        )
        .optional()?)
    }

    pub fn list_issue_attachments(&self, issue_id: IssueId) -> StoreResult<Vec<Attachment>> {
        let conn = self.db();
        let mut stmt = conn.prepare(&format!(
            "SELECT {ATTACHMENT_COLS} FROM attachments
             WHERE issue_id=?1 ORDER BY created_at ASC, rowid ASC"
        ))?;
        let rows = stmt.query_map([issue_id.to_string()], row_to_attachment)?;
        collect(rows)
    }

    pub fn list_comment_attachments(&self, comment_id: CommentId) -> StoreResult<Vec<Attachment>> {
        let conn = self.db();
        let mut stmt = conn.prepare(&format!(
            "SELECT {ATTACHMENT_COLS} FROM attachments
             WHERE comment_id=?1 ORDER BY created_at ASC, rowid ASC"
        ))?;
        let rows = stmt.query_map([comment_id.to_string()], row_to_attachment)?;
        collect(rows)
    }

    pub fn count_issue_attachments(&self, issue_id: IssueId) -> StoreResult<i64> {
        let conn = self.db();
        Ok(conn.query_row(
            "SELECT COUNT(*) FROM attachments WHERE issue_id=?1",
            [issue_id.to_string()],
            |row| row.get(0),
        )?)
    }

    pub fn delete_attachment(&self, id: AttachmentId) -> StoreResult<bool> {
        let n = self
            .db()
            .execute("DELETE FROM attachments WHERE id=?1", [id.to_string()])?;
        Ok(n > 0)
    }
}
