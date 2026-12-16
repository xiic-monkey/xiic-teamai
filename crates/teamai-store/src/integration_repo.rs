//! 代码托管集成 / 合并请求回链 / 外部渠道绑定。

use crate::{Store, StoreResult, collect, enum_str, parse_enum, read_id, read_json, write_json};
use rusqlite::params;
use teamai_core::ids::{ChannelId, IntegrationId, IssueId, PullRequestId, WorkspaceId};
use teamai_core::integration::{
    Channel, ChannelKind, Integration, IntegrationKind, PullRequest, PullRequestStatus,
};

const INTEGRATION_COLS: &str = "id,workspace_id,kind,name,base_url,config,enabled,created_at";
const PR_COLS: &str =
    "id,issue_id,integration_id,provider,number,url,head,base,status,created_at";
const CHANNEL_COLS: &str = "id,workspace_id,kind,name,room,config,enabled,created_at";

impl Store {
    // ------------------------------------------------------------ 集成

    pub fn insert_integration(&self, i: &Integration) -> StoreResult<()> {
        self.db().execute(
            "INSERT INTO integrations (id,workspace_id,kind,name,base_url,config,enabled,created_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
            params![
                i.id.to_string(),
                i.workspace_id.to_string(),
                enum_str(&i.kind)?,
                i.name,
                i.base_url,
                write_json(&i.config)?,
                crate::b2i(i.enabled),
                i.created_at,
            ],
        )?;
        Ok(())
    }

    pub fn update_integration(&self, i: &Integration) -> StoreResult<()> {
        self.db().execute(
            "UPDATE integrations SET kind=?2, name=?3, base_url=?4, config=?5, enabled=?6
             WHERE id=?1",
            params![
                i.id.to_string(),
                enum_str(&i.kind)?,
                i.name,
                i.base_url,
                write_json(&i.config)?,
                crate::b2i(i.enabled),
            ],
        )?;
        Ok(())
    }

    pub fn list_integrations(&self, workspace_id: WorkspaceId) -> StoreResult<Vec<Integration>> {
        let conn = self.db();
        let mut stmt = conn.prepare(&format!(
            "SELECT {INTEGRATION_COLS} FROM integrations WHERE workspace_id=?1 ORDER BY created_at"
        ))?;
        let rows = stmt.query_map([workspace_id.to_string()], |row| {
            Ok(Integration {
                id: read_id::<IntegrationId>(&row.get::<_, String>(0)?, 0)?,
                workspace_id: read_id(&row.get::<_, String>(1)?, 1)?,
                kind: parse_enum::<IntegrationKind>(&row.get::<_, String>(2)?, 2)?,
                name: row.get(3)?,
                base_url: row.get(4)?,
                config: read_json(&row.get::<_, String>(5)?, 5)?,
                enabled: row.get::<_, i64>(6)? != 0,
                created_at: row.get(7)?,
            })
        })?;
        collect(rows)
    }

    pub fn delete_integration(&self, id: IntegrationId) -> StoreResult<bool> {
        let n = self
            .db()
            .execute("DELETE FROM integrations WHERE id=?1", [id.to_string()])?;
        Ok(n > 0)
    }

    // ------------------------------------------------------------ 合并请求

    pub fn insert_pull_request(&self, p: &PullRequest) -> StoreResult<()> {
        self.db().execute(
            "INSERT INTO pull_requests
             (id,issue_id,integration_id,provider,number,url,head,base,status,created_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![
                p.id.to_string(),
                p.issue_id.to_string(),
                p.integration_id.map(|x| x.to_string()),
                p.provider,
                p.number,
                p.url,
                p.head,
                p.base,
                enum_str(&p.status)?,
                p.created_at,
            ],
        )?;
        Ok(())
    }

    pub fn update_pull_request_status(
        &self,
        id: PullRequestId,
        status: PullRequestStatus,
    ) -> StoreResult<()> {
        self.db().execute(
            "UPDATE pull_requests SET status=?2 WHERE id=?1",
            params![id.to_string(), enum_str(&status)?],
        )?;
        Ok(())
    }

    pub fn list_pull_requests(&self, issue_id: IssueId) -> StoreResult<Vec<PullRequest>> {
        let conn = self.db();
        let mut stmt = conn.prepare(&format!(
            "SELECT {PR_COLS} FROM pull_requests WHERE issue_id=?1 ORDER BY created_at"
        ))?;
        let rows = stmt.query_map([issue_id.to_string()], |row| {
            Ok(PullRequest {
                id: read_id::<PullRequestId>(&row.get::<_, String>(0)?, 0)?,
                issue_id: read_id(&row.get::<_, String>(1)?, 1)?,
                integration_id: crate::read_opt_id::<IntegrationId>(row.get(2)?, 2)?,
                provider: row.get(3)?,
                number: row.get(4)?,
                url: row.get(5)?,
                head: row.get(6)?,
                base: row.get(7)?,
                status: parse_enum::<PullRequestStatus>(&row.get::<_, String>(8)?, 8)?,
                created_at: row.get(9)?,
            })
        })?;
        collect(rows)
    }

    pub fn delete_pull_request(&self, id: PullRequestId) -> StoreResult<bool> {
        let n = self
            .db()
            .execute("DELETE FROM pull_requests WHERE id=?1", [id.to_string()])?;
        Ok(n > 0)
    }

    // ------------------------------------------------------------ 渠道

    pub fn insert_channel(&self, c: &Channel) -> StoreResult<()> {
        self.db().execute(
            "INSERT INTO channels (id,workspace_id,kind,name,room,config,enabled,created_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
            params![
                c.id.to_string(),
                c.workspace_id.to_string(),
                enum_str(&c.kind)?,
                c.name,
                c.room,
                write_json(&c.config)?,
                crate::b2i(c.enabled),
                c.created_at,
            ],
        )?;
        Ok(())
    }

    pub fn update_channel(&self, c: &Channel) -> StoreResult<()> {
        self.db().execute(
            "UPDATE channels SET kind=?2, name=?3, room=?4, config=?5, enabled=?6 WHERE id=?1",
            params![
                c.id.to_string(),
                enum_str(&c.kind)?,
                c.name,
                c.room,
                write_json(&c.config)?,
                crate::b2i(c.enabled),
            ],
        )?;
        Ok(())
    }

    pub fn list_channels(&self, workspace_id: WorkspaceId) -> StoreResult<Vec<Channel>> {
        let conn = self.db();
        let mut stmt = conn.prepare(&format!(
            "SELECT {CHANNEL_COLS} FROM channels WHERE workspace_id=?1 ORDER BY created_at"
        ))?;
        let rows = stmt.query_map([workspace_id.to_string()], |row| {
            Ok(Channel {
                id: read_id::<ChannelId>(&row.get::<_, String>(0)?, 0)?,
                workspace_id: read_id(&row.get::<_, String>(1)?, 1)?,
                kind: parse_enum::<ChannelKind>(&row.get::<_, String>(2)?, 2)?,
                name: row.get(3)?,
                room: row.get(4)?,
                config: read_json(&row.get::<_, String>(5)?, 5)?,
                enabled: row.get::<_, i64>(6)? != 0,
                created_at: row.get(7)?,
            })
        })?;
        collect(rows)
    }

    pub fn delete_channel(&self, id: ChannelId) -> StoreResult<bool> {
        let n = self
            .db()
            .execute("DELETE FROM channels WHERE id=?1", [id.to_string()])?;
        Ok(n > 0)
    }

    /// 这个渠道的入站事件是否已处理过。
    pub fn inbound_event_seen(&self, channel_id: ChannelId, event_key: &str) -> StoreResult<bool> {
        let count: i64 = self.db().query_row(
            "SELECT COUNT(*) FROM inbound_events WHERE channel_id=?1 AND event_key=?2",
            params![channel_id.to_string(), event_key],
            |r| r.get(0),
        )?;
        Ok(count > 0)
    }

    pub fn remember_inbound_event(
        &self,
        channel_id: ChannelId,
        event_key: &str,
        created_at: i64,
    ) -> StoreResult<()> {
        self.db().execute(
            "INSERT INTO inbound_events (channel_id, event_key, created_at)
             VALUES (?1,?2,?3)
             ON CONFLICT(channel_id, event_key) DO NOTHING",
            params![channel_id.to_string(), event_key, created_at],
        )?;
        Ok(())
    }
}
