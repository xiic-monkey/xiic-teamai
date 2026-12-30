//! Autopilot（定时 / webhook 巡检）与会话。

use crate::{Store, StoreResult, collect, enum_str, opt_one, parse_enum, read_id, read_json, write_json};
use rusqlite::params;
use teamai_core::automation::{
    Autopilot, AutopilotFire, ChatMessage, ChatThread, TriggerKind,
};
use teamai_core::ids::{
    AgentId, AutopilotId, ChatMessageId, ChatThreadId, IssueId, MemberId, ProjectId, SquadId,
    WorkspaceId,
};

const AUTOPILOT_COLS: &str = "id,workspace_id,project_id,name,prompt,trigger,cron_expr,\
webhook_secret,agent_id,assignee,squad_id,enabled,last_run_at,next_run_at,created_at,updated_at";
const THREAD_COLS: &str =
    "id,workspace_id,title,participants,owner,agent_id,issue_id,project_id,created_at,updated_at";

impl Store {
    // ------------------------------------------------------------ Autopilot

    pub fn insert_autopilot(&self, a: &Autopilot) -> StoreResult<()> {
        self.db().execute(
            "INSERT INTO autopilots
             (id,workspace_id,project_id,name,prompt,trigger,cron_expr,webhook_secret,agent_id,
              assignee,squad_id,enabled,last_run_at,next_run_at,created_at,updated_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16)",
            params![
                a.id.to_string(),
                a.workspace_id.to_string(),
                a.project_id.map(|p| p.to_string()),
                a.name,
                a.prompt,
                enum_str(&a.trigger)?,
                a.cron_expr,
                a.webhook_secret,
                a.agent_id.map(|x| x.to_string()),
                a.assignee.map(|x| x.to_string()),
                a.squad_id.map(|x| x.to_string()),
                crate::b2i(a.enabled),
                a.last_run_at,
                a.next_run_at,
                a.created_at,
                a.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn update_autopilot(&self, a: &Autopilot) -> StoreResult<()> {
        self.db().execute(
            "UPDATE autopilots SET project_id=?2, name=?3, prompt=?4, trigger=?5, cron_expr=?6,
                webhook_secret=?7, agent_id=?8, assignee=?9, squad_id=?10, enabled=?11,
                last_run_at=?12, next_run_at=?13, updated_at=?14 WHERE id=?1",
            params![
                a.id.to_string(),
                a.project_id.map(|p| p.to_string()),
                a.name,
                a.prompt,
                enum_str(&a.trigger)?,
                a.cron_expr,
                a.webhook_secret,
                a.agent_id.map(|x| x.to_string()),
                a.assignee.map(|x| x.to_string()),
                a.squad_id.map(|x| x.to_string()),
                crate::b2i(a.enabled),
                a.last_run_at,
                a.next_run_at,
                a.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_autopilot(&self, id: AutopilotId) -> StoreResult<Option<Autopilot>> {
        let conn = self.db();
        opt_one(
            &conn,
            &format!("SELECT {AUTOPILOT_COLS} FROM autopilots WHERE id=?1"),
            [id.to_string()],
            row_to_autopilot,
        )
    }

    pub fn list_autopilots(&self, workspace_id: WorkspaceId) -> StoreResult<Vec<Autopilot>> {
        let conn = self.db();
        let mut stmt = conn.prepare(&format!(
            "SELECT {AUTOPILOT_COLS} FROM autopilots WHERE workspace_id=?1 ORDER BY created_at"
        ))?;
        let rows = stmt.query_map([workspace_id.to_string()], row_to_autopilot)?;
        collect(rows)
    }

    /// 到点该跑的定时任务：`next_run_at <= now`。
    pub fn due_autopilots(&self, now: i64) -> StoreResult<Vec<Autopilot>> {
        let conn = self.db();
        let mut stmt = conn.prepare(&format!(
            "SELECT {AUTOPILOT_COLS} FROM autopilots
             WHERE enabled=1 AND trigger='cron' AND next_run_at IS NOT NULL AND next_run_at<=?1
             ORDER BY next_run_at"
        ))?;
        let rows = stmt.query_map([now], row_to_autopilot)?;
        collect(rows)
    }

    pub fn delete_autopilot(&self, id: AutopilotId) -> StoreResult<bool> {
        let n = self
            .db()
            .execute("DELETE FROM autopilots WHERE id=?1", [id.to_string()])?;
        Ok(n > 0)
    }

    pub fn record_autopilot_fire(&self, f: &AutopilotFire) -> StoreResult<()> {
        self.db().execute(
            "INSERT OR REPLACE INTO autopilot_fires (autopilot_id,at,issue_id,ok,detail)
             VALUES (?1,?2,?3,?4,?5)",
            params![
                f.autopilot_id.to_string(),
                f.at,
                f.issue_id.map(|i| i.to_string()),
                crate::b2i(f.ok),
                f.detail,
            ],
        )?;
        Ok(())
    }

    pub fn list_autopilot_fires(
        &self,
        id: AutopilotId,
        limit: usize,
    ) -> StoreResult<Vec<AutopilotFire>> {
        let conn = self.db();
        let mut stmt = conn.prepare(
            "SELECT autopilot_id,at,issue_id,ok,detail FROM autopilot_fires
             WHERE autopilot_id=?1 ORDER BY at DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![id.to_string(), limit as i64], |row| {
            Ok(AutopilotFire {
                autopilot_id: read_id(&row.get::<_, String>(0)?, 0)?,
                at: row.get(1)?,
                issue_id: crate::read_opt_id::<IssueId>(row.get(2)?, 2)?,
                ok: row.get::<_, i64>(3)? != 0,
                detail: row.get(4)?,
            })
        })?;
        collect(rows)
    }

    // ------------------------------------------------------------ 会话

    pub fn insert_thread(&self, t: &ChatThread) -> StoreResult<()> {
        self.db().execute(
            "INSERT INTO chat_threads
             (id,workspace_id,title,participants,owner,agent_id,issue_id,project_id,created_at,updated_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![
                t.id.to_string(),
                t.workspace_id.to_string(),
                t.title,
                write_json(&t.participants)?,
                t.owner.map(|m| m.to_string()),
                t.agent_id.map(|a| a.to_string()),
                t.issue_id.map(|i| i.to_string()),
                t.project_id.map(|p| p.to_string()),
                t.created_at,
                t.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn update_thread(&self, t: &ChatThread) -> StoreResult<()> {
        self.db().execute(
            "UPDATE chat_threads SET title=?2, participants=?3, owner=?4, agent_id=?5,
                issue_id=?6, project_id=?7, updated_at=?8 WHERE id=?1",
            params![
                t.id.to_string(),
                t.title,
                write_json(&t.participants)?,
                t.owner.map(|m| m.to_string()),
                t.agent_id.map(|a| a.to_string()),
                t.issue_id.map(|i| i.to_string()),
                t.project_id.map(|p| p.to_string()),
                t.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn list_threads(&self, workspace_id: WorkspaceId) -> StoreResult<Vec<ChatThread>> {
        let conn = self.db();
        let mut stmt = conn.prepare(&format!(
            "SELECT {THREAD_COLS} FROM chat_threads WHERE workspace_id=?1 ORDER BY updated_at DESC"
        ))?;
        let rows = stmt.query_map([workspace_id.to_string()], row_to_thread)?;
        collect(rows)
    }

    pub fn delete_thread(&self, id: ChatThreadId) -> StoreResult<bool> {
        let n = self
            .db()
            .execute("DELETE FROM chat_threads WHERE id=?1", [id.to_string()])?;
        Ok(n > 0)
    }

    /// 私聊隐藏任务反查所属会话。
    pub fn thread_by_issue(&self, issue_id: IssueId) -> StoreResult<Option<ChatThread>> {
        let conn = self.db();
        opt_one(
            &conn,
            &format!(
                "SELECT {THREAD_COLS} FROM chat_threads WHERE issue_id=?1 ORDER BY created_at LIMIT 1"
            ),
            [issue_id.to_string()],
            row_to_thread,
        )
    }

    pub fn insert_chat_message(&self, m: &ChatMessage) -> StoreResult<()> {
        self.db().execute(
            "INSERT INTO chat_messages (id,thread_id,author,body,created_at)
             VALUES (?1,?2,?3,?4,?5)",
            params![
                m.id.to_string(),
                m.thread_id.to_string(),
                m.author.map(|a| a.to_string()),
                m.body,
                m.created_at,
            ],
        )?;
        Ok(())
    }

    pub fn list_chat_messages(
        &self,
        thread_id: ChatThreadId,
        limit: usize,
    ) -> StoreResult<Vec<ChatMessage>> {
        let conn = self.db();
        let mut stmt = conn.prepare(
            // 取「最近 N 条」而不是「最早 N 条」：聊久了之后，
            // 打开会话要看到的是最新进展。调用方负责翻正顺序。
            "SELECT id,thread_id,author,body,created_at FROM chat_messages
             WHERE thread_id=?1 ORDER BY created_at DESC, rowid DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![thread_id.to_string(), limit as i64], |row| {
            Ok(ChatMessage {
                id: read_id::<ChatMessageId>(&row.get::<_, String>(0)?, 0)?,
                thread_id: read_id(&row.get::<_, String>(1)?, 1)?,
                author: crate::read_opt_id::<MemberId>(row.get(2)?, 2)?,
                body: row.get(3)?,
                created_at: row.get(4)?,
            })
        })?;
        collect(rows)
    }
}

fn row_to_autopilot(row: &rusqlite::Row<'_>) -> rusqlite::Result<Autopilot> {
    Ok(Autopilot {
        id: read_id(&row.get::<_, String>(0)?, 0)?,
        workspace_id: read_id(&row.get::<_, String>(1)?, 1)?,
        project_id: crate::read_opt_id::<ProjectId>(row.get(2)?, 2)?,
        name: row.get(3)?,
        prompt: row.get(4)?,
        trigger: parse_enum::<TriggerKind>(&row.get::<_, String>(5)?, 5)?,
        cron_expr: row.get(6)?,
        webhook_secret: row.get(7)?,
        agent_id: crate::read_opt_id(row.get(8)?, 8)?,
        assignee: crate::read_opt_id(row.get(9)?, 9)?,
        squad_id: crate::read_opt_id::<SquadId>(row.get(10)?, 10)?,
        enabled: row.get::<_, i64>(11)? != 0,
        last_run_at: row.get(12)?,
        next_run_at: row.get(13)?,
        created_at: row.get(14)?,
        updated_at: row.get(15)?,
    })
}

fn row_to_thread(row: &rusqlite::Row<'_>) -> rusqlite::Result<ChatThread> {
    Ok(ChatThread {
        id: read_id(&row.get::<_, String>(0)?, 0)?,
        workspace_id: read_id(&row.get::<_, String>(1)?, 1)?,
        title: row.get(2)?,
        participants: read_json(&row.get::<_, String>(3)?, 3)?,
        owner: crate::read_opt_id::<MemberId>(row.get(4)?, 4)?,
        agent_id: crate::read_opt_id::<AgentId>(row.get(5)?, 5)?,
        issue_id: crate::read_opt_id::<IssueId>(row.get(6)?, 6)?,
        project_id: crate::read_opt_id::<ProjectId>(row.get(7)?, 7)?,
        created_at: row.get(8)?,
        updated_at: row.get(9)?,
    })
}
