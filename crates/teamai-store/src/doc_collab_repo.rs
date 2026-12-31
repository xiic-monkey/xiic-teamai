//! 文档协同：版本历史快照与文档讨论。

use crate::{Store, StoreResult, collect, enum_str, read_id, read_opt_id};
use rusqlite::params;
use teamai_core::doc::{DocComment, DocRevision};
use teamai_core::ids::{DocCommentId, DocId, MemberId};
use teamai_core::project::ProjectDoc;

const REVISION_COLS: &str = "doc_id,revision,title,body,author_id,note,created_at";
const COMMENT_COLS: &str =
    "id,doc_id,parent_id,author_id,body,quote,resolved,created_at,updated_at";

fn insert_revision(conn: &rusqlite::Connection, revision: &DocRevision) -> StoreResult<()> {
    conn.execute(
        "INSERT INTO doc_revisions
            (doc_id, revision, title, body, author_id, note, created_at)
         VALUES (?1,?2,?3,?4,?5,?6,?7)",
        params![
            revision.doc_id.to_string(),
            revision.revision,
            revision.title,
            revision.body,
            revision.author.map(|id| id.to_string()),
            revision.note,
            revision.created_at,
        ],
    )?;
    Ok(())
}

fn insert_doc(conn: &rusqlite::Connection, doc: &ProjectDoc) -> StoreResult<()> {
    conn.execute(
        "INSERT INTO project_docs
            (id,project_id,title,body,created_at,updated_at,source,revision)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
        params![
            doc.id.to_string(),
            doc.project_id.to_string(),
            doc.title,
            doc.body,
            doc.created_at,
            doc.updated_at,
            enum_str(&doc.source)?,
            doc.revision,
        ],
    )?;
    Ok(())
}

impl Store {
    /// 新增文档并同时写下第 1 版快照，保证文档与历史不会只成功一半。
    pub fn insert_project_doc_versioned(
        &self,
        doc: &ProjectDoc,
        revision: &DocRevision,
    ) -> StoreResult<()> {
        let mut conn = self.db();
        let tx = conn.transaction()?;
        insert_doc(&tx, doc)?;
        insert_revision(&tx, revision)?;
        tx.commit()?;
        Ok(())
    }

    /// 按 `expected_revision` 乐观锁更新文档，并在同一事务里写下新版本。
    /// 返回 `false` 表示版本已变化，没有写入任何内容。
    pub fn update_project_doc_versioned(
        &self,
        doc: &ProjectDoc,
        expected_revision: i64,
        revision: &DocRevision,
    ) -> StoreResult<bool> {
        let mut conn = self.db();
        let tx = conn.transaction()?;
        let affected = tx.execute(
            "UPDATE project_docs
             SET title=?2, body=?3, updated_at=?4, source=?5, revision=?6
             WHERE id=?1 AND revision=?7",
            params![
                doc.id.to_string(),
                doc.title,
                doc.body,
                doc.updated_at,
                enum_str(&doc.source)?,
                doc.revision,
                expected_revision,
            ],
        )?;
        if affected == 0 {
            return Ok(false);
        }
        insert_revision(&tx, revision)?;
        tx.commit()?;
        Ok(true)
    }

    pub fn list_doc_revisions(&self, doc_id: DocId) -> StoreResult<Vec<DocRevision>> {
        let conn = self.db();
        let mut stmt = conn.prepare(&format!(
            "SELECT {REVISION_COLS} FROM doc_revisions
             WHERE doc_id=?1 ORDER BY revision DESC"
        ))?;
        let rows = stmt.query_map([doc_id.to_string()], row_to_revision)?;
        collect(rows)
    }

    pub fn insert_doc_comment(&self, comment: &DocComment) -> StoreResult<()> {
        let conn = self.db();
        let (workspace_id, project_id): (String, String) = conn.query_row(
            "SELECT p.workspace_id, d.project_id FROM project_docs d
             JOIN projects p ON p.id = d.project_id WHERE d.id=?1",
            [comment.doc_id.to_string()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        conn.execute(
            "INSERT INTO doc_comments
                (id, workspace_id, project_id, doc_id, parent_id, author_id,
                 body, quote, resolved, created_at, updated_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
            params![
                comment.id.to_string(),
                workspace_id,
                project_id,
                comment.doc_id.to_string(),
                comment.parent_id.map(|id| id.to_string()),
                comment.author.map(|id| id.to_string()),
                comment.body,
                comment.quote,
                if comment.resolved { 1 } else { 0 },
                comment.created_at,
                comment.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_doc_comment(&self, id: DocCommentId) -> StoreResult<Option<DocComment>> {
        let conn = self.db();
        crate::opt_one(
            &conn,
            &format!("SELECT {COMMENT_COLS} FROM doc_comments WHERE id=?1"),
            [id.to_string()],
            row_to_comment,
        )
    }

    pub fn list_doc_comments(&self, doc_id: DocId) -> StoreResult<Vec<DocComment>> {
        let conn = self.db();
        let mut stmt = conn.prepare(&format!(
            "SELECT {COMMENT_COLS} FROM doc_comments
             WHERE doc_id=?1 ORDER BY created_at ASC, rowid ASC"
        ))?;
        let rows = stmt.query_map([doc_id.to_string()], row_to_comment)?;
        collect(rows)
    }

    pub fn update_doc_comment(&self, comment: &DocComment) -> StoreResult<()> {
        self.db().execute(
            "UPDATE doc_comments
             SET body=?2, resolved=?3, updated_at=?4
             WHERE id=?1",
            params![
                comment.id.to_string(),
                comment.body,
                if comment.resolved { 1 } else { 0 },
                comment.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn delete_doc_comment(&self, id: DocCommentId) -> StoreResult<bool> {
        let n = self
            .db()
            .execute("DELETE FROM doc_comments WHERE id=?1", [id.to_string()])?;
        Ok(n > 0)
    }
}

fn row_to_revision(row: &rusqlite::Row<'_>) -> rusqlite::Result<DocRevision> {
    Ok(DocRevision {
        doc_id: read_id(&row.get::<_, String>(0)?, 0)?,
        revision: row.get(1)?,
        title: row.get(2)?,
        body: row.get(3)?,
        author: read_opt_id::<MemberId>(row.get(4)?, 4)?,
        note: row.get(5)?,
        created_at: row.get(6)?,
    })
}

fn row_to_comment(row: &rusqlite::Row<'_>) -> rusqlite::Result<DocComment> {
    Ok(DocComment {
        id: read_id(&row.get::<_, String>(0)?, 0)?,
        doc_id: read_id(&row.get::<_, String>(1)?, 1)?,
        parent_id: read_opt_id::<DocCommentId>(row.get(2)?, 2)?,
        author: read_opt_id::<MemberId>(row.get(3)?, 3)?,
        body: row.get(4)?,
        quote: row.get(5)?,
        resolved: row.get::<_, i64>(6)? != 0,
        created_at: row.get(7)?,
        updated_at: row.get(8)?,
    })
}
