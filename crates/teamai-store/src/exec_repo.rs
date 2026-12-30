//! 运行 / 运行日志 / 工具调用 / 评审。

use crate::{
    Store, StoreResult, collect, enum_str, opt_one, parse_enum, read_id, read_json, write_json,
};
use rusqlite::params;
use serde_json::Value;
use std::collections::HashMap;
use teamai_core::exec::{
    FollowUp, FollowUpStatus, Review, ReviewVerdict, Run, RunLogEntry, RunLogKind, RunStatus,
    ToolCallRecord, ToolCallStatus,
};
use teamai_core::ids::{
    AgentId, CommentId, FollowUpId, IssueId, MemberId, ReviewId, RunId, RuntimeId, WorkspaceId,
};
use teamai_core::usage::Usage;

const RUN_COLS: &str = "id,workspace_id,issue_id,agent_id,runtime_id,status,attempt,\
workspace_path,branch,started_at,ended_at,heartbeat_at,session_id,usage,error";
const REVIEW_COLS: &str = "id,issue_id,run_id,reviewer,verdict,body,created_at";
const FOLLOWUP_COLS: &str =
    "id,workspace_id,issue_id,agent_id,comment_id,body,status,run_id,created_at,consumed_at";

impl Store {
    // ------------------------------------------------------------ 运行

    pub fn insert_run(&self, r: &Run) -> StoreResult<()> {
        self.db().execute(
            "INSERT INTO runs
             (id,workspace_id,issue_id,agent_id,runtime_id,status,attempt,workspace_path,branch,
              started_at,ended_at,heartbeat_at,session_id,usage,error)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)",
            params![
                r.id.to_string(),
                r.workspace_id.to_string(),
                r.issue_id.to_string(),
                r.agent_id.to_string(),
                r.runtime_id.map(|x| x.to_string()),
                enum_str(&r.status)?,
                r.attempt,
                r.workspace_path,
                r.branch,
                r.started_at,
                r.ended_at,
                r.heartbeat_at,
                r.session_id,
                write_json(&r.usage)?,
                r.error,
            ],
        )?;
        Ok(())
    }

    pub fn update_run(&self, r: &Run) -> StoreResult<()> {
        self.db().execute(
            "UPDATE runs SET runtime_id=?2, status=?3, attempt=?4, workspace_path=?5, branch=?6,
                ended_at=?7, heartbeat_at=?8, session_id=?9, usage=?10, error=?11 WHERE id=?1",
            params![
                r.id.to_string(),
                r.runtime_id.map(|x| x.to_string()),
                enum_str(&r.status)?,
                r.attempt,
                r.workspace_path,
                r.branch,
                r.ended_at,
                r.heartbeat_at,
                r.session_id,
                write_json(&r.usage)?,
                r.error,
            ],
        )?;
        Ok(())
    }

    /// 心跳续约。只动 `heartbeat_at`，不碰其它字段——
    /// 运行体在后台写日志/用量，心跳不能整行覆盖回去。
    pub fn touch_run_heartbeat(&self, id: RunId, at: i64) -> StoreResult<()> {
        self.db().execute(
            "UPDATE runs SET heartbeat_at=?2 WHERE id=?1",
            params![id.to_string(), at],
        )?;
        Ok(())
    }

    /// 给一个任务的所有活跃运行续心跳。重试会新建 run，心跳按任务续，
    /// 这样无论第几次尝试都不会被误判失联。
    pub fn touch_active_runs(&self, issue_id: IssueId, at: i64) -> StoreResult<()> {
        self.db().execute(
            "UPDATE runs SET heartbeat_at=?2 WHERE issue_id=?1
             AND status IN ('queued','preparing','running','waiting_permission')",
            params![issue_id.to_string(), at],
        )?;
        Ok(())
    }

    pub fn get_run(&self, id: RunId) -> StoreResult<Option<Run>> {
        let conn = self.db();
        opt_one(
            &conn,
            &format!("SELECT {RUN_COLS} FROM runs WHERE id=?1"),
            [id.to_string()],
            row_to_run,
        )
    }

    /// 某任务的全部运行，最新的在前。
    pub fn list_runs(&self, issue_id: IssueId, limit: usize) -> StoreResult<Vec<Run>> {
        let conn = self.db();
        let mut stmt = conn.prepare(&format!(
            "SELECT {RUN_COLS} FROM runs WHERE issue_id=?1
             ORDER BY started_at DESC, rowid DESC LIMIT ?2"
        ))?;
        let rows = stmt.query_map(params![issue_id.to_string(), limit as i64], row_to_run)?;
        collect(rows)
    }

    /// 工作区内所有活跃运行（UI 重启后要认领还在跑的）。
    pub fn list_active_runs(&self, workspace_id: WorkspaceId) -> StoreResult<Vec<Run>> {
        let conn = self.db();
        let mut stmt = conn.prepare(&format!(
            "SELECT {RUN_COLS} FROM runs WHERE workspace_id=?1
             AND status IN ('queued','preparing','running','waiting_permission')
             ORDER BY started_at"
        ))?;
        let rows = stmt.query_map([workspace_id.to_string()], row_to_run)?;
        collect(rows)
    }

    /// 心跳超时的活跃运行：最后心跳早于 `before`，或从未心跳且启动时间早于 `before`。
    ///
    /// 终态运行不在其中（已收尾，无需回收）。
    pub fn stale_active_runs(
        &self,
        workspace_id: WorkspaceId,
        before: i64,
    ) -> StoreResult<Vec<Run>> {
        let conn = self.db();
        let mut stmt = conn.prepare(&format!(
            "SELECT {RUN_COLS} FROM runs WHERE workspace_id=?1
             AND status IN ('queued','preparing','running','waiting_permission')
             AND COALESCE(heartbeat_at, started_at) < ?2
             ORDER BY started_at"
        ))?;
        let rows = stmt.query_map(params![workspace_id.to_string(), before], row_to_run)?;
        collect(rows)
    }

    /// 进程重启后，之前没跑完的运行不可能还活着，统一标成失败。
    pub fn fail_orphan_runs(&self, reason: &str) -> StoreResult<usize> {
        let now = teamai_core::time::now_ms();
        let n = self.db().execute(
            "UPDATE runs SET status='failed', ended_at=?1, error=?2
             WHERE status IN ('queued','preparing','running','waiting_permission')",
            params![now, reason],
        )?;
        Ok(n)
    }

    pub fn delete_run(&self, id: RunId) -> StoreResult<bool> {
        let n = self
            .db()
            .execute("DELETE FROM runs WHERE id=?1", [id.to_string()])?;
        Ok(n > 0)
    }

    /// 工作区累计用量（按任务聚合由上层做，这里给总和）。
    pub fn workspace_usage(&self, workspace_id: WorkspaceId) -> StoreResult<Usage> {
        let conn = self.db();
        let mut stmt =
            conn.prepare("SELECT usage FROM runs WHERE workspace_id=?1")?;
        let rows = stmt.query_map([workspace_id.to_string()], |row| {
            read_json::<Usage>(&row.get::<_, String>(0)?, 0)
        })?;
        let mut total = Usage::default();
        for r in rows {
            total.merge(&r?);
        }
        Ok(total)
    }

    /// 按智能体聚合用量。返回顺序未定义，由上层按名称/总量排序。
    pub fn agent_usage(&self, workspace_id: WorkspaceId) -> StoreResult<Vec<(AgentId, Usage)>> {
        let conn = self.db();
        let mut stmt =
            conn.prepare("SELECT agent_id, usage FROM runs WHERE workspace_id=?1")?;
        let rows = stmt.query_map([workspace_id.to_string()], |row| {
            Ok((
                read_id::<AgentId>(&row.get::<_, String>(0)?, 0)?,
                read_json::<Usage>(&row.get::<_, String>(1)?, 1)?,
            ))
        })?;
        let mut totals: HashMap<String, (AgentId, Usage)> = HashMap::new();
        for row in rows {
            let (id, usage) = row?;
            totals
                .entry(id.to_string())
                .and_modify(|(_, total)| total.merge(&usage))
                .or_insert((id, usage));
        }
        Ok(totals.into_values().collect())
    }

    /// 按任务聚合用量。只返回至少有一次运行的任务。
    pub fn issue_usage(&self, workspace_id: WorkspaceId) -> StoreResult<Vec<(IssueId, Usage)>> {
        let conn = self.db();
        let mut stmt =
            conn.prepare("SELECT issue_id, usage FROM runs WHERE workspace_id=?1")?;
        let rows = stmt.query_map([workspace_id.to_string()], |row| {
            Ok((
                read_id::<IssueId>(&row.get::<_, String>(0)?, 0)?,
                read_json::<Usage>(&row.get::<_, String>(1)?, 1)?,
            ))
        })?;
        let mut totals: HashMap<String, (IssueId, Usage)> = HashMap::new();
        for row in rows {
            let (id, usage) = row?;
            totals
                .entry(id.to_string())
                .and_modify(|(_, total)| total.merge(&usage))
                .or_insert((id, usage));
        }
        Ok(totals.into_values().collect())
    }

    pub fn issue_usage_one(&self, issue_id: IssueId) -> StoreResult<Usage> {
        let conn = self.db();
        let mut stmt = conn.prepare("SELECT usage FROM runs WHERE issue_id=?1")?;
        let rows = stmt.query_map([issue_id.to_string()], |row| {
            read_json::<Usage>(&row.get::<_, String>(0)?, 0)
        })?;
        let mut total = Usage::default();
        for r in rows {
            total.merge(&r?);
        }
        Ok(total)
    }

    // ------------------------------------------------------------ 运行日志

    /// 追加一条日志，`seq` 在运行内自增。返回分配到的 seq。
    pub fn append_log(
        &self,
        run_id: RunId,
        kind: RunLogKind,
        payload: &Value,
    ) -> StoreResult<i64> {
        let conn = self.db();
        let now = teamai_core::time::now_ms();
        let payload_json = write_json(payload)?;
        let kind_str = enum_str(&kind)?;
        conn.execute(
            "INSERT INTO run_logs (run_id,seq,at,kind,payload)
             VALUES (?1, (SELECT COALESCE(MAX(seq),0)+1 FROM run_logs WHERE run_id=?1), ?2,?3,?4)",
            params![run_id.to_string(), now, kind_str, payload_json],
        )?;
        Ok(conn.query_row(
            "SELECT MAX(seq) FROM run_logs WHERE run_id=?1",
            [run_id.to_string()],
            |r| r.get(0),
        )?)
    }

    pub fn list_logs(
        &self,
        run_id: RunId,
        after_seq: i64,
        limit: usize,
    ) -> StoreResult<Vec<RunLogEntry>> {
        let conn = self.db();
        let mut stmt = conn.prepare(
            "SELECT run_id,seq,at,kind,payload FROM run_logs
             WHERE run_id=?1 AND seq>?2 ORDER BY seq LIMIT ?3",
        )?;
        let rows = stmt.query_map(
            params![run_id.to_string(), after_seq, limit as i64],
            |row| {
                Ok(RunLogEntry {
                    run_id: read_id(&row.get::<_, String>(0)?, 0)?,
                    seq: row.get(1)?,
                    at: row.get(2)?,
                    kind: parse_enum::<RunLogKind>(&row.get::<_, String>(3)?, 3)?,
                    payload: read_json::<Value>(&row.get::<_, String>(4)?, 4)?,
                })
            },
        )?;
        collect(rows)
    }

    // ------------------------------------------------------------ 工具调用

    pub fn upsert_tool_call(&self, t: &ToolCallRecord) -> StoreResult<()> {
        self.db().execute(
            "INSERT INTO tool_calls (run_id,call_id,title,tool_kind,status,input,output)
             VALUES (?1,?2,?3,?4,?5,?6,?7)
             ON CONFLICT(run_id,call_id) DO UPDATE SET
                title=excluded.title, tool_kind=excluded.tool_kind, status=excluded.status,
                input=COALESCE(excluded.input, tool_calls.input),
                output=COALESCE(excluded.output, tool_calls.output)",
            params![
                t.run_id.to_string(),
                t.call_id,
                t.title,
                t.tool_kind,
                enum_str(&t.status)?,
                t.input.as_ref().map(|v| v.to_string()),
                t.output.as_ref().map(|v| v.to_string()),
            ],
        )?;
        Ok(())
    }

    pub fn list_tool_calls(&self, run_id: RunId) -> StoreResult<Vec<ToolCallRecord>> {
        let conn = self.db();
        let mut stmt = conn.prepare(
            "SELECT run_id,call_id,title,tool_kind,status,input,output FROM tool_calls
             WHERE run_id=?1 ORDER BY rowid",
        )?;
        let rows = stmt.query_map([run_id.to_string()], |row| {
            let input: Option<String> = row.get(5)?;
            let output: Option<String> = row.get(6)?;
            Ok(ToolCallRecord {
                run_id: read_id(&row.get::<_, String>(0)?, 0)?,
                call_id: row.get(1)?,
                title: row.get(2)?,
                tool_kind: row.get(3)?,
                status: parse_enum::<ToolCallStatus>(&row.get::<_, String>(4)?, 4)?,
                input: input.and_then(|s| serde_json::from_str(&s).ok()),
                output: output.and_then(|s| serde_json::from_str(&s).ok()),
            })
        })?;
        collect(rows)
    }

    // ------------------------------------------------------------ 评审

    pub fn insert_review(&self, r: &Review) -> StoreResult<()> {
        self.db().execute(
            "INSERT INTO reviews (id,issue_id,run_id,reviewer,verdict,body,created_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![
                r.id.to_string(),
                r.issue_id.to_string(),
                r.run_id.map(|x| x.to_string()),
                r.reviewer.map(|x| x.to_string()),
                enum_str(&r.verdict)?,
                r.body,
                r.created_at,
            ],
        )?;
        Ok(())
    }

    pub fn list_reviews(&self, issue_id: IssueId) -> StoreResult<Vec<Review>> {
        let conn = self.db();
        let mut stmt = conn.prepare(&format!(
            "SELECT {REVIEW_COLS} FROM reviews WHERE issue_id=?1 ORDER BY created_at DESC"
        ))?;
        let rows = stmt.query_map([issue_id.to_string()], row_to_review)?;
        collect(rows)
    }

    pub fn latest_review(&self, issue_id: IssueId) -> StoreResult<Option<Review>> {
        let conn = self.db();
        opt_one(
            &conn,
            &format!(
                "SELECT {REVIEW_COLS} FROM reviews WHERE issue_id=?1
                 ORDER BY created_at DESC, rowid DESC LIMIT 1"
            ),
            [issue_id.to_string()],
            row_to_review,
        )
    }

    // ------------------------------------------------------------ 运行中追加消息

    pub fn insert_followup(&self, f: &FollowUp) -> StoreResult<()> {
        self.db().execute(
            "INSERT INTO run_followups
             (id,workspace_id,issue_id,agent_id,comment_id,body,status,run_id,created_at,consumed_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![
                f.id.to_string(),
                f.workspace_id.to_string(),
                f.issue_id.to_string(),
                f.agent_id.to_string(),
                f.comment_id.map(|c| c.to_string()),
                f.body,
                f.status.as_str(),
                f.run_id.map(|r| r.to_string()),
                f.created_at,
                f.consumed_at,
            ],
        )?;
        Ok(())
    }

    /// 某条评论是否已经给某个 Agent 处理过（派发或排队都算）。
    pub fn followup_by_comment(
        &self,
        comment_id: CommentId,
        agent_id: AgentId,
    ) -> StoreResult<Option<FollowUp>> {
        let conn = self.db();
        opt_one(
            &conn,
            &format!(
                "SELECT {FOLLOWUP_COLS} FROM run_followups
                 WHERE comment_id=?1 AND agent_id=?2
                 ORDER BY created_at DESC, rowid DESC LIMIT 1"
            ),
            params![comment_id.to_string(), agent_id.to_string()],
            row_to_followup,
        )
    }

    /// 某任务、某 Agent 还没兑现的追加消息，按时间顺序。
    pub fn pending_followups(
        &self,
        issue_id: IssueId,
        agent_id: AgentId,
    ) -> StoreResult<Vec<FollowUp>> {
        let conn = self.db();
        let mut stmt = conn.prepare(&format!(
            "SELECT {FOLLOWUP_COLS} FROM run_followups
             WHERE issue_id=?1 AND agent_id=?2 AND status IN ('queued','included')
             ORDER BY created_at ASC, rowid ASC"
        ))?;
        let rows = stmt.query_map(
            params![issue_id.to_string(), agent_id.to_string()],
            row_to_followup,
        )?;
        collect(rows)
    }

    /// 还有排队追加消息的任务（去重），供 Agent 空闲后继续排下一轮。
    pub fn issues_with_queued_followups(&self, agent_id: AgentId) -> StoreResult<Vec<IssueId>> {
        let conn = self.db();
        let mut stmt = conn.prepare(
            "SELECT DISTINCT issue_id FROM run_followups
             WHERE agent_id=?1 AND status='queued'
             ORDER BY issue_id",
        )?;
        let rows = stmt.query_map([agent_id.to_string()], |row| {
            read_id::<IssueId>(&row.get::<_, String>(0)?, 0)
        })?;
        collect(rows)
    }

    /// 把待处理的追加消息绑定到一次运行上，表示已塞进它的提示词。
    pub fn mark_followups_included(
        &self,
        issue_id: IssueId,
        agent_id: AgentId,
        run_id: RunId,
    ) -> StoreResult<usize> {
        Ok(self.db().execute(
            "UPDATE run_followups SET status='included', run_id=?3
             WHERE issue_id=?1 AND agent_id=?2 AND status IN ('queued','included')",
            params![
                issue_id.to_string(),
                agent_id.to_string(),
                run_id.to_string(),
            ],
        )?)
    }

    /// 运行成功后兑现追加消息。
    pub fn consume_followups(&self, run_id: RunId, consumed_at: i64) -> StoreResult<usize> {
        Ok(self.db().execute(
            "UPDATE run_followups SET status='consumed', consumed_at=?2
             WHERE run_id=?1 AND status='included'",
            params![run_id.to_string(), consumed_at],
        )?)
    }

    /// 运行失败/取消后把追加消息放回队列，等下一次运行再带上去。
    pub fn release_followups(&self, run_id: RunId) -> StoreResult<usize> {
        Ok(self.db().execute(
            "UPDATE run_followups SET status='queued', run_id=NULL
             WHERE run_id=?1 AND status='included'",
            [run_id.to_string()],
        )?)
    }
}

fn row_to_run(row: &rusqlite::Row<'_>) -> rusqlite::Result<Run> {
    Ok(Run {
        id: read_id(&row.get::<_, String>(0)?, 0)?,
        workspace_id: read_id(&row.get::<_, String>(1)?, 1)?,
        issue_id: read_id(&row.get::<_, String>(2)?, 2)?,
        agent_id: read_id::<AgentId>(&row.get::<_, String>(3)?, 3)?,
        runtime_id: crate::read_opt_id::<RuntimeId>(row.get(4)?, 4)?,
        status: parse_enum::<RunStatus>(&row.get::<_, String>(5)?, 5)?,
        attempt: row.get(6)?,
        workspace_path: row.get(7)?,
        branch: row.get(8)?,
        started_at: row.get(9)?,
        ended_at: row.get(10)?,
        heartbeat_at: row.get(11)?,
        session_id: row.get(12)?,
        usage: read_json::<Usage>(&row.get::<_, String>(13)?, 13)?,
        error: row.get(14)?,
    })
}

fn row_to_review(row: &rusqlite::Row<'_>) -> rusqlite::Result<Review> {
    Ok(Review {
        id: read_id::<ReviewId>(&row.get::<_, String>(0)?, 0)?,
        issue_id: read_id(&row.get::<_, String>(1)?, 1)?,
        run_id: crate::read_opt_id::<RunId>(row.get(2)?, 2)?,
        reviewer: crate::read_opt_id::<MemberId>(row.get(3)?, 3)?,
        verdict: parse_enum::<ReviewVerdict>(&row.get::<_, String>(4)?, 4)?,
        body: row.get(5)?,
        created_at: row.get(6)?,
    })
}

fn row_to_followup(row: &rusqlite::Row<'_>) -> rusqlite::Result<FollowUp> {
    let status: String = row.get(6)?;
    Ok(FollowUp {
        id: read_id::<FollowUpId>(&row.get::<_, String>(0)?, 0)?,
        workspace_id: read_id(&row.get::<_, String>(1)?, 1)?,
        issue_id: read_id(&row.get::<_, String>(2)?, 2)?,
        agent_id: read_id::<AgentId>(&row.get::<_, String>(3)?, 3)?,
        comment_id: crate::read_opt_id::<CommentId>(row.get(4)?, 4)?,
        body: row.get(5)?,
        status: parse_enum::<FollowUpStatus>(&status, 6)?,
        run_id: crate::read_opt_id::<RunId>(row.get(7)?, 7)?,
        created_at: row.get(8)?,
        consumed_at: row.get(9)?,
    })
}
