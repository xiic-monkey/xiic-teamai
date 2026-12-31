//! 任务订阅：谁在关注这条任务的评论与字段变化。

use crate::{Store, StoreResult, collect, read_id};
use rusqlite::params;
use teamai_core::ids::{IssueId, MemberId};

impl Store {
    /// 添加订阅；已存在时返回 false，便于调用方做幂等提示。
    pub fn subscribe_issue(&self, issue: IssueId, member: MemberId) -> StoreResult<bool> {
        let n = self.db().execute(
            "INSERT OR IGNORE INTO issue_subscriptions(issue_id, member_id, created_at)
             VALUES (?1, ?2, ?3)",
            params![
                issue.to_string(),
                member.to_string(),
                teamai_core::time::now_ms()
            ],
        )?;
        Ok(n > 0)
    }

    pub fn unsubscribe_issue(&self, issue: IssueId, member: MemberId) -> StoreResult<bool> {
        let n = self.db().execute(
            "DELETE FROM issue_subscriptions WHERE issue_id=?1 AND member_id=?2",
            params![issue.to_string(), member.to_string()],
        )?;
        Ok(n > 0)
    }

    pub fn is_issue_subscribed(
        &self,
        issue: IssueId,
        member: MemberId,
    ) -> StoreResult<bool> {
        let exists: i64 = self.db().query_row(
            "SELECT EXISTS(SELECT 1 FROM issue_subscriptions WHERE issue_id=?1 AND member_id=?2)",
            params![issue.to_string(), member.to_string()],
            |row| row.get(0),
        )?;
        Ok(exists != 0)
    }

    /// 订阅者编号，按订阅时间从早到晚排列。
    pub fn list_issue_subscribers(&self, issue: IssueId) -> StoreResult<Vec<MemberId>> {
        let conn = self.db();
        let mut stmt = conn.prepare(
            "SELECT member_id FROM issue_subscriptions WHERE issue_id=?1
             ORDER BY created_at ASC, rowid ASC",
        )?;
        let rows = stmt.query_map(params![issue.to_string()], |row| {
            read_id::<MemberId>(&row.get::<_, String>(0)?, 0)
        })?;
        collect(rows)
    }
}
