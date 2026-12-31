//! teamai-store：SQLite(WAL) 单文件持久化 + 领域事件流。
//!
//! 对应 Multica 的 `server/internal/database` + 各 `*store` 包，但：
//! - 单进程内部使用，不做并发写扩展；WAL 足以覆盖「后台写 + 前端读」。
//! - 事件表既是审计日志，也是 UI 的流式数据源；UI 只订阅事件，不轮询。
//! - schema 用 `PRAGMA user_version` 管版本，`migrate` 只跑缺失的段。

use rusqlite::Connection;
use serde::de::DeserializeOwned;
use serde::Serialize;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use teamai_core::event::DomainEvent;
use teamai_core::ids::{IssueId, MemberId, RunId, WorkspaceId};
use thiserror::Error;
use tokio::sync::broadcast;

pub mod schema;

mod agent_repo;
mod attachment_repo;
mod automation_repo;
mod batch_repo;
mod collab_repo;
mod doc_collab_repo;
mod exec_repo;
mod integration_repo;
mod issue_repo;
mod org_repo;
mod project_repo;
mod project_workflow_repo;
mod property_repo;
mod subscription_repo;
mod view_repo;

pub use issue_repo::{IssueFilter, IssueSort};

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("数据库错误: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("序列化错误: {0}")]
    Json(#[from] serde_json::Error),
    #[error("{kind} 不存在: {id}")]
    NotFound { kind: &'static str, id: String },
}

impl StoreError {
    pub fn not_found(kind: &'static str, id: impl std::fmt::Display) -> Self {
        Self::NotFound {
            kind,
            id: id.to_string(),
        }
    }
}

pub type StoreResult<T> = Result<T, StoreError>;

/// 便捷别名，方便上层 `use teamai_store::Store`。
pub type SharedStore = Arc<Store>;

/// 数据库句柄。`Arc<Store>` 可跨线程共享；事件流用 `subscribe()` 订阅。
pub struct Store {
    pub(crate) conn: Mutex<Connection>,
    tx: broadcast::Sender<DomainEvent>,
}

impl Store {
    /// 打开（并在必要时创建）数据库文件。
    pub fn open(path: impl AsRef<Path>) -> StoreResult<Self> {
        let mut conn = Connection::open(path)?;
        Self::init(&mut conn)?;
        Ok(Self::wrap(conn))
    }

    /// 内存库，用于测试。
    pub fn open_in_memory() -> StoreResult<Self> {
        let mut conn = Connection::open_in_memory()?;
        Self::init(&mut conn)?;
        Ok(Self::wrap(conn))
    }

    fn wrap(conn: Connection) -> Self {
        let (tx, _rx) = broadcast::channel(2048);
        Self {
            conn: Mutex::new(conn),
            tx,
        }
    }

    fn init(conn: &mut Connection) -> StoreResult<()> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA foreign_keys = ON;
             PRAGMA busy_timeout = 5000;
             PRAGMA synchronous = NORMAL;",
        )?;
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version < 1 {
            let tx = conn.transaction()?;
            tx.execute_batch(schema::V1)?;
            tx.pragma_update(None, "user_version", 1)?;
            tx.commit()?;
        }
        if version < 2 {
            let tx = conn.transaction()?;
            tx.execute_batch(schema::V2)?;
            tx.pragma_update(None, "user_version", 2)?;
            tx.commit()?;
        }
        if version < 3 {
            let tx = conn.transaction()?;
            tx.execute_batch(schema::V3)?;
            tx.pragma_update(None, "user_version", 3)?;
            tx.commit()?;
        }
        if version < 4 {
            let tx = conn.transaction()?;
            tx.execute_batch(schema::V4)?;
            tx.pragma_update(None, "user_version", 4)?;
            tx.commit()?;
        }
        if version < 5 {
            let tx = conn.transaction()?;
            tx.execute_batch(schema::V5)?;
            tx.pragma_update(None, "user_version", 5)?;
            tx.commit()?;
        }
        if version < 6 {
            let tx = conn.transaction()?;
            tx.execute_batch(schema::V6)?;
            tx.pragma_update(None, "user_version", 6)?;
            tx.commit()?;
        }
        if version < 7 {
            let tx = conn.transaction()?;
            tx.execute_batch(schema::V7)?;
            tx.pragma_update(None, "user_version", 7)?;
            tx.commit()?;
        }
        if version < 8 {
            let tx = conn.transaction()?;
            tx.execute_batch(schema::V8)?;
            tx.pragma_update(None, "user_version", 8)?;
            tx.commit()?;
        }
        if version < 9 {
            let tx = conn.transaction()?;
            tx.execute_batch(schema::V9)?;
            tx.pragma_update(None, "user_version", 9)?;
            tx.commit()?;
        }
        if version < 10 {
            let tx = conn.transaction()?;
            tx.execute_batch(schema::V10)?;
            tx.pragma_update(None, "user_version", 10)?;
            tx.commit()?;
        }
        if version < 11 {
            let tx = conn.transaction()?;
            tx.execute_batch(schema::V11)?;
            tx.pragma_update(None, "user_version", 11)?;
            tx.commit()?;
        }
        if version < 12 {
            let tx = conn.transaction()?;
            tx.execute_batch(schema::V12)?;
            tx.pragma_update(None, "user_version", 12)?;
            tx.commit()?;
        }
        if version < 13 {
            let tx = conn.transaction()?;
            tx.execute_batch(schema::V13)?;
            tx.pragma_update(None, "user_version", 13)?;
            tx.commit()?;
        }
        if version < 14 {
            let tx = conn.transaction()?;
            tx.execute_batch(schema::V14)?;
            tx.pragma_update(None, "user_version", 14)?;
            tx.commit()?;
        }
        if version < 15 {
            let tx = conn.transaction()?;
            tx.execute_batch(schema::V15)?;
            tx.pragma_update(None, "user_version", 15)?;
            tx.commit()?;
        }
        if version < 16 {
            let tx = conn.transaction()?;
            tx.execute_batch(schema::V16)?;
            tx.pragma_update(None, "user_version", 16)?;
            tx.commit()?;
        }
        if version < 17 {
            let tx = conn.transaction()?;
            tx.execute_batch(schema::V17)?;
            tx.pragma_update(None, "user_version", 17)?;
            tx.commit()?;
        }
        if version < 18 {
            let tx = conn.transaction()?;
            tx.execute_batch(schema::V18)?;
            tx.pragma_update(None, "user_version", 18)?;
            tx.commit()?;
        }
        if version < 19 {
            let tx = conn.transaction()?;
            tx.execute_batch(schema::V19)?;
            tx.pragma_update(None, "user_version", 19)?;
            tx.commit()?;
        }
        if version < 20 {
            let tx = conn.transaction()?;
            tx.execute_batch(schema::V20)?;
            tx.pragma_update(None, "user_version", 20)?;
            tx.commit()?;
        }
        if version < 21 {
            let tx = conn.transaction()?;
            tx.execute_batch(schema::V21)?;
            tx.pragma_update(None, "user_version", 21)?;
            tx.commit()?;
        }
        if version < 22 {
            let tx = conn.transaction()?;
            tx.execute_batch(schema::V22)?;
            tx.pragma_update(None, "user_version", 22)?;
            tx.commit()?;
        }
        Ok(())
    }

    /// 拿连接。锁中毒时不 panic，继续用里面的连接（写操作本身有事务保护）。
    pub(crate) fn db(&self) -> MutexGuard<'_, Connection> {
        self.conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    // ------------------------------------------------------------ 事件流

    /// 订阅事件流。
    pub fn subscribe(&self) -> broadcast::Receiver<DomainEvent> {
        self.tx.subscribe()
    }

    /// 落库并广播。落库失败时不广播，避免 UI 看到未持久化的状态。
    ///
    /// `seq` 由数据库自增分配，返回带 seq 的事件。
    pub fn publish(&self, mut event: DomainEvent) -> StoreResult<DomainEvent> {
        let kind_json = serde_json::to_string(&event.kind)?;
        let conn = self.db();
        // 隐藏任务（1:1 私聊）产生的事件自动归属到会话拥有者：
        // 运行输出、权限请求、状态变化都不会走公共事件流。
        if event.private_to.is_none()
            && let Some(issue_id) = event.issue_id
        {
            event.private_to = conn
                .query_row(
                    "SELECT owner FROM chat_threads
                     WHERE issue_id=?1 AND owner IS NOT NULL
                     ORDER BY created_at LIMIT 1",
                    [issue_id.to_string()],
                    |r| r.get::<_, Option<String>>(0),
                )
                .ok()
                .flatten()
                .and_then(|s| s.parse().ok());
        }
        conn.execute(
            "INSERT INTO events (workspace_id, issue_id, run_id, private_to, at, kind)
             VALUES (?1,?2,?3,?4,?5,?6)",
            rusqlite::params![
                event.workspace_id.to_string(),
                event.issue_id.map(|i| i.to_string()),
                event.run_id.map(|r| r.to_string()),
                event.private_to.map(|m| m.to_string()),
                event.at,
                kind_json,
            ],
        )?;
        event.seq = conn.last_insert_rowid();
        drop(conn);
        // 订阅者都掉线时 send 返回 Err，这里忽略即可。
        let _ = self.tx.send(event.clone());
        Ok(event)
    }

    /// 工作区内最新的事件（按 seq 升序返回）。
    pub fn recent_events(
        &self,
        workspace_id: WorkspaceId,
        limit: usize,
    ) -> StoreResult<Vec<DomainEvent>> {
        let conn = self.db();
        let mut stmt = conn.prepare(
            "SELECT seq, workspace_id, issue_id, run_id, at, kind, private_to FROM events
             WHERE workspace_id = ?1 ORDER BY seq DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(
            rusqlite::params![workspace_id.to_string(), limit as i64],
            row_to_event,
        )?;
        let mut out = collect(rows)?;
        out.reverse();
        Ok(out)
    }

    /// 某任务的事件流（活动流 + 运行输出混在一起）。
    pub fn events_for_issue(&self, issue_id: IssueId, limit: usize) -> StoreResult<Vec<DomainEvent>> {
        let conn = self.db();
        let mut stmt = conn.prepare(
            "SELECT seq, workspace_id, issue_id, run_id, at, kind, private_to FROM events
             WHERE issue_id = ?1 ORDER BY seq ASC LIMIT ?2",
        )?;
        let rows = stmt.query_map(
            rusqlite::params![issue_id.to_string(), limit as i64],
            row_to_event,
        )?;
        collect(rows)
    }

    /// 某次运行的完整事件流。
    pub fn events_for_run(&self, run_id: RunId) -> StoreResult<Vec<DomainEvent>> {
        let conn = self.db();
        let mut stmt = conn.prepare(
            "SELECT seq, workspace_id, issue_id, run_id, at, kind, private_to FROM events
             WHERE run_id = ?1 ORDER BY seq ASC",
        )?;
        let rows = stmt.query_map([run_id.to_string()], row_to_event)?;
        collect(rows)
    }
}

fn row_to_event(row: &rusqlite::Row<'_>) -> rusqlite::Result<DomainEvent> {
    let kind_json: String = row.get(5)?;
    Ok(DomainEvent {
        seq: row.get(0)?,
        workspace_id: read_id(&row.get::<_, String>(1)?, 1)?,
        issue_id: match row.get::<_, Option<String>>(2)? {
            Some(s) => Some(read_id(&s, 2)?),
            None => None,
        },
        run_id: match row.get::<_, Option<String>>(3)? {
            Some(s) => Some(read_id(&s, 3)?),
            None => None,
        },
        at: row.get(4)?,
        kind: serde_json::from_str(&kind_json).map_err(|e| conv(5, e))?,
        private_to: crate::read_opt_id::<MemberId>(row.get(6)?, 6)?,
    })
}

// ------------------------------------------------------------ 内部工具

pub(crate) fn conv(col: usize, e: impl std::error::Error + Send + Sync + 'static) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(col, rusqlite::types::Type::Text, Box::new(e))
}

/// 列 → 带 `parse` 的类型（ID）。解析失败视为数据损坏。
pub(crate) fn read_id<T>(s: &str, col: usize) -> rusqlite::Result<T>
where
    T: std::str::FromStr,
    T::Err: std::error::Error + Send + Sync + 'static,
{
    s.parse().map_err(|e| conv(col, e))
}

pub(crate) fn read_opt_id<T>(s: Option<String>, col: usize) -> rusqlite::Result<Option<T>>
where
    T: std::str::FromStr,
    T::Err: std::error::Error + Send + Sync + 'static,
{
    match s {
        Some(s) => Ok(Some(read_id(&s, col)?)),
        None => Ok(None),
    }
}

/// 列 → 枚举 / 结构体（JSON 列）。
pub(crate) fn read_json<T: DeserializeOwned>(s: &str, col: usize) -> rusqlite::Result<T> {
    serde_json::from_str(s).map_err(|e| conv(col, e))
}

pub(crate) fn write_json<T: Serialize>(v: &T) -> StoreResult<String> {
    Ok(serde_json::to_string(v)?)
}

/// 枚举 → **裸** snake_case 文本（不带 JSON 引号），这样 SQL 里能直接
/// `WHERE status='running'` 比较，不用记 JSON 引号。
pub(crate) fn enum_str<T: Serialize>(v: &T) -> StoreResult<String> {
    match serde_json::to_value(v)? {
        serde_json::Value::String(s) => Ok(s),
        other => Err(StoreError::Json(serde_json::Error::io(
            std::io::Error::other(format!("枚举序列化后不是字符串: {other}")),
        ))),
    }
}

/// 裸 snake_case 文本 → 枚举。
pub(crate) fn parse_enum<T: DeserializeOwned>(s: &str, col: usize) -> rusqlite::Result<T> {
    serde_json::from_value(serde_json::Value::String(s.to_string())).map_err(|e| conv(col, e))
}

/// 把布尔存成 0/1。
pub(crate) fn b2i(v: bool) -> i64 {
    if v { 1 } else { 0 }
}

/// 收集 `query_map` 的结果，顺手把迭代器的错误传出去。
pub(crate) fn collect<T>(
    rows: rusqlite::MappedRows<'_, impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>>,
) -> StoreResult<Vec<T>> {
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

/// 通用「查不到就 None」。
pub(crate) fn opt_one<T>(
    conn: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
    f: impl FnOnce(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
) -> StoreResult<Option<T>> {
    use rusqlite::OptionalExtension;
    Ok(conn.prepare(sql)?.query_row(params, f).optional()?)
}
