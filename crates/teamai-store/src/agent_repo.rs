//! 智能体 / 运行时 / 探测到的 provider CLI。

use crate::{
    Store, StoreResult, collect, enum_str, opt_one, parse_enum, read_id, read_json, write_json,
};
use rusqlite::params;
use teamai_core::agent::{Agent, AgentStatus, Runtime, RuntimeApp, RuntimeKind, RuntimeStatus};
use teamai_core::ids::{AgentId, RuntimeId, WorkspaceId};

const AGENT_COLS: &str =
    "id,workspace_id,name,provider,model,system_prompt,runtime_id,avatar,status,max_concurrency,created_at,updated_at,thinking_level,mcp_config";
const RUNTIME_COLS: &str = "id,workspace_id,name,kind,host,status,last_seen_at,created_at";

impl Store {
    // ------------------------------------------------------------ 智能体

    pub fn insert_agent(&self, a: &Agent) -> StoreResult<()> {
        self.db().execute(
            "INSERT INTO agents
             (id,workspace_id,name,provider,model,system_prompt,avatar,status,max_concurrency,created_at,updated_at,runtime_id,thinking_level,mcp_config)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
            params![
                a.id.to_string(),
                a.workspace_id.to_string(),
                a.name,
                a.provider,
                a.model,
                a.system_prompt,
                a.avatar,
                enum_str(&a.status)?,
                a.max_concurrency,
                a.created_at,
                a.updated_at,
                a.runtime_id.map(|x| x.to_string()),
                a.thinking_level,
                a.mcp_config.as_ref().map(write_json).transpose()?,
            ],
        )?;
        Ok(())
    }

    pub fn update_agent(&self, a: &Agent) -> StoreResult<()> {
        self.db().execute(
            "UPDATE agents SET name=?2, provider=?3, model=?4, system_prompt=?5, avatar=?6,
                status=?7, max_concurrency=?8, updated_at=?9, runtime_id=?10,
                thinking_level=?11, mcp_config=?12 WHERE id=?1",
            params![
                a.id.to_string(),
                a.name,
                a.provider,
                a.model,
                a.system_prompt,
                a.avatar,
                enum_str(&a.status)?,
                a.max_concurrency,
                a.updated_at,
                a.runtime_id.map(|x| x.to_string()),
                a.thinking_level,
                a.mcp_config.as_ref().map(write_json).transpose()?,
            ],
        )?;
        Ok(())
    }

    pub fn set_agent_status(&self, id: AgentId, status: AgentStatus) -> StoreResult<()> {
        self.db().execute(
            "UPDATE agents SET status=?2, updated_at=?3 WHERE id=?1",
            params![
                id.to_string(),
                enum_str(&status)?,
                teamai_core::time::now_ms()
            ],
        )?;
        Ok(())
    }

    pub fn get_agent(&self, id: AgentId) -> StoreResult<Option<Agent>> {
        let conn = self.db();
        opt_one(
            &conn,
            &format!("SELECT {AGENT_COLS} FROM agents WHERE id=?1"),
            [id.to_string()],
            row_to_agent,
        )
    }

    pub fn list_agents(&self, workspace_id: WorkspaceId) -> StoreResult<Vec<Agent>> {
        let conn = self.db();
        let mut stmt = conn.prepare(&format!(
            "SELECT {AGENT_COLS} FROM agents WHERE workspace_id=?1 ORDER BY created_at"
        ))?;
        let rows = stmt.query_map([workspace_id.to_string()], row_to_agent)?;
        collect(rows)
    }

    pub fn delete_agent(&self, id: AgentId) -> StoreResult<bool> {
        let n = self
            .db()
            .execute("DELETE FROM agents WHERE id=?1", [id.to_string()])?;
        Ok(n > 0)
    }

    /// 该 Agent 当前有几个活跃运行，判断能不能再接活。
    pub fn active_run_count(&self, agent_id: AgentId) -> StoreResult<i64> {
        let conn = self.db();
        Ok(conn.query_row(
            "SELECT COUNT(*) FROM runs WHERE agent_id=?1
             AND status IN ('queued','preparing','running','waiting_permission')",
            [agent_id.to_string()],
            |r| r.get(0),
        )?)
    }

    // ------------------------------------------------------------ 运行时

    pub fn insert_runtime(&self, r: &Runtime) -> StoreResult<()> {
        self.db().execute(
            "INSERT INTO runtimes (id,workspace_id,name,kind,host,status,last_seen_at,created_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
            params![
                r.id.to_string(),
                r.workspace_id.to_string(),
                r.name,
                enum_str(&r.kind)?,
                r.host,
                enum_str(&r.status)?,
                r.last_seen_at,
                r.created_at,
            ],
        )?;
        Ok(())
    }

    pub fn update_runtime(&self, r: &Runtime) -> StoreResult<()> {
        self.db().execute(
            "UPDATE runtimes SET name=?2, kind=?3, host=?4, status=?5, last_seen_at=?6 WHERE id=?1",
            params![
                r.id.to_string(),
                r.name,
                enum_str(&r.kind)?,
                r.host,
                enum_str(&r.status)?,
                r.last_seen_at,
            ],
        )?;
        Ok(())
    }

    pub fn set_runtime_status(&self, id: RuntimeId, status: RuntimeStatus) -> StoreResult<()> {
        let now = teamai_core::time::now_ms();
        self.db().execute(
            "UPDATE runtimes SET status=?2, last_seen_at=?3 WHERE id=?1",
            params![id.to_string(), enum_str(&status)?, now],
        )?;
        Ok(())
    }

    pub fn get_runtime(&self, id: RuntimeId) -> StoreResult<Option<Runtime>> {
        let conn = self.db();
        opt_one(
            &conn,
            &format!("SELECT {RUNTIME_COLS} FROM runtimes WHERE id=?1"),
            [id.to_string()],
            row_to_runtime,
        )
    }

    pub fn list_runtimes(&self, workspace_id: WorkspaceId) -> StoreResult<Vec<Runtime>> {
        let conn = self.db();
        let mut stmt = conn.prepare(&format!(
            "SELECT {RUNTIME_COLS} FROM runtimes WHERE workspace_id=?1 ORDER BY created_at"
        ))?;
        let rows = stmt.query_map([workspace_id.to_string()], row_to_runtime)?;
        collect(rows)
    }

    /// 找不到本机运行时就用这条兜底，避免每次启动重复建。
    pub fn ensure_local_runtime(&self, workspace_id: WorkspaceId) -> StoreResult<Runtime> {
        let conn = self.db();
        let existing = opt_one(
            &conn,
            &format!("SELECT {RUNTIME_COLS} FROM runtimes WHERE workspace_id=?1 AND kind='local'"),
            [workspace_id.to_string()],
            row_to_runtime,
        )?;
        drop(conn);
        if let Some(r) = existing {
            return Ok(r);
        }
        let r = Runtime::local(workspace_id);
        self.insert_runtime(&r)?;
        Ok(r)
    }

    // ------------------------------------------------------------ 探测到的 CLI

    pub fn upsert_runtime_app(&self, app: &RuntimeApp) -> StoreResult<()> {
        self.db().execute(
            "INSERT INTO runtime_apps (runtime_id,provider,version,path,detected_at)
             VALUES (?1,?2,?3,?4,?5)
             ON CONFLICT(runtime_id,provider) DO UPDATE SET
                version=excluded.version, path=excluded.path, detected_at=excluded.detected_at",
            params![
                app.runtime_id.to_string(),
                app.provider,
                app.version,
                app.path,
                app.detected_at,
            ],
        )?;
        Ok(())
    }

    pub fn list_runtime_apps(&self, runtime_id: RuntimeId) -> StoreResult<Vec<RuntimeApp>> {
        let conn = self.db();
        let mut stmt = conn.prepare(
            "SELECT runtime_id,provider,version,path,detected_at FROM runtime_apps
             WHERE runtime_id=?1 ORDER BY provider",
        )?;
        let rows = stmt.query_map([runtime_id.to_string()], |row| {
            Ok(RuntimeApp {
                runtime_id: read_id(&row.get::<_, String>(0)?, 0)?,
                provider: row.get(1)?,
                version: row.get(2)?,
                path: row.get(3)?,
                detected_at: row.get(4)?,
            })
        })?;
        collect(rows)
    }

    /// 清掉已消失的 CLI（本轮探测没报告的）。
    pub fn prune_runtime_apps(
        &self,
        runtime_id: RuntimeId,
        keep: &[String],
    ) -> StoreResult<()> {
        let conn = self.db();
        if keep.is_empty() {
            conn.execute(
                "DELETE FROM runtime_apps WHERE runtime_id=?1",
                [runtime_id.to_string()],
            )?;
            return Ok(());
        }
        let placeholders = std::iter::repeat_n("?", keep.len())
            .collect::<Vec<_>>()
            .join(",");
        let mut args: Vec<String> = vec![runtime_id.to_string()];
        args.extend(keep.iter().cloned());
        conn.execute(
            &format!(
                "DELETE FROM runtime_apps WHERE runtime_id=?1 AND provider NOT IN ({placeholders})"
            ),
            rusqlite::params_from_iter(args),
        )?;
        Ok(())
    }
}

fn row_to_agent(row: &rusqlite::Row<'_>) -> rusqlite::Result<Agent> {
    Ok(Agent {
        id: read_id(&row.get::<_, String>(0)?, 0)?,
        workspace_id: read_id(&row.get::<_, String>(1)?, 1)?,
        name: row.get(2)?,
        provider: row.get(3)?,
        model: row.get(4)?,
        system_prompt: row.get(5)?,
        runtime_id: crate::read_opt_id::<RuntimeId>(row.get(6)?, 6)?,
        avatar: row.get(7)?,
        status: parse_enum::<AgentStatus>(&row.get::<_, String>(8)?, 8)?,
        max_concurrency: row.get(9)?,
        created_at: row.get(10)?,
        updated_at: row.get(11)?,
        thinking_level: row.get(12)?,
        mcp_config: row
            .get::<_, Option<String>>(13)?
            .map(|s| read_json(&s, 13))
            .transpose()?,
    })
}

fn row_to_runtime(row: &rusqlite::Row<'_>) -> rusqlite::Result<Runtime> {
    Ok(Runtime {
        id: read_id(&row.get::<_, String>(0)?, 0)?,
        workspace_id: read_id(&row.get::<_, String>(1)?, 1)?,
        name: row.get(2)?,
        kind: parse_enum::<RuntimeKind>(&row.get::<_, String>(3)?, 3)?,
        host: row.get(4)?,
        status: parse_enum::<RuntimeStatus>(&row.get::<_, String>(5)?, 5)?,
        last_seen_at: row.get(6)?,
        created_at: row.get(7)?,
    })
}

// 让 write_json / read_json 的导入不被优化掉（其他 repo 会用到，这里显式引用一次）。
#[allow(dead_code)]
fn _assert_helpers() {
    let _ = write_json::<Vec<String>>(&Vec::new());
    let _ = read_json::<Vec<String>>("[]", 0);
}
