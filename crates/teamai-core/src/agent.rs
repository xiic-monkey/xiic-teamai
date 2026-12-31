//! 智能体与运行时。
//!
//! - `Agent` 是配置（谁、用哪个 provider、什么系统提示词），不绑定进程。
//! - `Runtime` 是真正跑 Agent 进程的地方。第一版只有 `Local`，但表结构预留
//!   远程主机，这样以后加多机不用改 schema。
//! - `RuntimeApp` 记录某台机器上探测到哪些 provider CLI 可用（Multica 的
//!   daemon 干的事）。

use crate::ids::{AgentId, RuntimeId, WorkspaceId};
use crate::time::now_ms;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentStatus {
    /// 空闲，可接活
    Idle,
    /// 正在执行
    Busy,
    /// 未接线（provider 不可用）
    Offline,
    Disabled,
}

impl AgentStatus {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Idle => "空闲",
            Self::Busy => "执行中",
            Self::Offline => "离线",
            Self::Disabled => "已停用",
        }
    }

    pub fn dot(&self) -> &'static str {
        match self {
            Self::Idle => "🟢",
            Self::Busy => "🔵",
            Self::Offline => "⚪",
            Self::Disabled => "⚫",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Agent {
    pub id: AgentId,
    pub workspace_id: WorkspaceId,
    pub name: String,
    /// provider 标识，例如 `mcode`、`codex-acp`、`claude-code`。
    pub provider: String,
    pub model: Option<String>,
    /// provider 的思考/推理级别（如 low / medium / high），None 表示用默认。
    #[serde(default)]
    pub thinking_level: Option<String>,
    /// Agent 级 MCP 配置（`mcpServers` / `mcp` 对象）；None 表示不注入。
    #[serde(default)]
    pub mcp_config: Option<serde_json::Value>,
    /// 追加在技能之后的系统提示词。
    pub system_prompt: String,
    /// 绑定的运行时；`None` / 本机 runtime 走本机执行，远程 runtime 会把运行推过去。
    #[serde(default)]
    pub runtime_id: Option<RuntimeId>,
    pub avatar: Option<String>,
    pub status: AgentStatus,
    /// 同一个人可同时跑几个任务，默认 1。
    pub max_concurrency: u32,
    pub created_at: i64,
    pub updated_at: i64,
}

impl Agent {
    pub fn new(workspace_id: WorkspaceId, name: impl Into<String>, provider: impl Into<String>) -> Self {
        let now = now_ms();
        Self {
            id: AgentId::new(),
            workspace_id,
            name: name.into(),
            provider: provider.into(),
            model: None,
            thinking_level: None,
            mcp_config: None,
            system_prompt: String::new(),
            runtime_id: None,
            avatar: None,
            status: AgentStatus::Idle,
            max_concurrency: 1,
            created_at: now,
            updated_at: now,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeKind {
    /// 本机进程，直接 spawn
    Local,
    /// 远程主机（SSH / 自建 agent），第一版不实现
    Remote,
}

impl RuntimeKind {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Local => "本机",
            Self::Remote => "远程",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeStatus {
    Online,
    Busy,
    Offline,
}

impl RuntimeStatus {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Online => "在线",
            Self::Busy => "繁忙",
            Self::Offline => "离线",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Runtime {
    pub id: RuntimeId,
    pub workspace_id: WorkspaceId,
    pub name: String,
    pub kind: RuntimeKind,
    /// `local` 或远程地址，仅作展示与排查用。
    pub host: String,
    pub status: RuntimeStatus,
    pub last_seen_at: i64,
    pub created_at: i64,
}

impl Runtime {
    pub fn local(workspace_id: WorkspaceId) -> Self {
        let now = now_ms();
        Self {
            id: RuntimeId::new(),
            workspace_id,
            name: "本机".into(),
            kind: RuntimeKind::Local,
            host: "local".into(),
            status: RuntimeStatus::Online,
            last_seen_at: now,
            created_at: now,
        }
    }
}

/// 某台机器上探测到的 provider CLI。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeApp {
    pub runtime_id: RuntimeId,
    pub provider: String,
    pub version: String,
    pub path: Option<String>,
    pub detected_at: i64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_agent_is_idle() {
        let a = Agent::new(WorkspaceId::new(), "小码", "mcode");
        assert_eq!(a.status, AgentStatus::Idle);
        assert_eq!(a.max_concurrency, 1);
    }
}
