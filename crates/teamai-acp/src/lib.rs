//! teamai-acp：ACP v1 客户端封装。
//!
//! 职责边界：
//! - 只负责「把一个 Agent 进程跑起来，喂一个 prompt，收回事件流」。
//! - 不关心任务、存储、UI；这些由上层（teamai-runner / teamai-app）负责。
//! - 只使用 ACP v1 稳定协议，不开任何 `unstable_*` feature。

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::v1::schema::{
    ContentBlock, InitializeRequest, LoadSessionRequest, NewSessionRequest,
    PermissionOptionKind as AcpPermissionKind, PromptRequest, RequestPermissionOutcome,
    RequestPermissionRequest, RequestPermissionResponse, SelectedPermissionOutcome,
    SessionNotification, SessionUpdate, StopReason, TextContent, ToolCallStatus, UsageUpdate,
};
use agent_client_protocol::{AcpAgent, AcpAgentConfig, Agent};
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use thiserror::Error;
use tokio::sync::{mpsc, oneshot};

/// ACP 相关错误。
#[derive(Debug, Error)]
pub enum AcpError {
    #[error("启动 Agent 失败: {0}")]
    Spawn(String),
    #[error("ACP 协议错误: {0}")]
    Protocol(String),
    #[error("Agent 未返回会话 ID")]
    NoSessionId,
    #[error("Agent 提前退出: {0}")]
    AgentExited(String),
}

pub type AcpResult<T> = Result<T, AcpError>;

/// 一个 Agent provider 的启动配置。
///
/// `command` 是可直接执行的命令行；多个参数用空格分隔，`AcpAgent::from_str`
/// 会做 shell words 解析。
#[derive(Debug, Clone)]
pub struct ProviderSpec {
    /// provider 标识，写进任务的 `provider` 字段
    pub name: String,
    /// 启动命令
    pub command: String,
    /// 附加环境变量
    pub env: Vec<(String, String)>,
}

impl ProviderSpec {
    pub fn new(name: impl Into<String>, command: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            command: command.into(),
            env: Vec::new(),
        }
    }

    pub fn with_env(mut self, k: impl Into<String>, v: impl Into<String>) -> Self {
        self.env.push((k.into(), v.into()));
        self
    }

    /// 内置 provider 预设。
    pub fn builtin(name: &str) -> Option<Self> {
        match name {
            // MiniMax Code 自带 ACP server（注意必须带 `acp` 子命令）
            "mcode" => Some(Self::new(
                "mcode",
                "npx -y @minimax-ai/code-acp@latest acp",
            )),
            // OpenAI Codex 的 ACP 适配器
            "codex" => Some(Self::new(
                "codex",
                "npx -y @agentclientprotocol/codex-acp@latest",
            )),
            // Claude Agent SDK 的 ACP 适配器
            "claude" | "claude-code" => Some(Self::new(
                "claude",
                "npx -y @agentclientprotocol/claude-agent-acp@latest",
            )),
            // 原生支持 ACP 的 CLI
            "gemini" => Some(Self::new("gemini", "gemini --acp")),
            "copilot" => Some(Self::new("copilot", "copilot --acp --stdio")),
            "kimi" => Some(Self::new("kimi", "kimi acp")),
            "opencode" => Some(Self::new("opencode", "opencode acp")),
            "cursor" => Some(Self::new("cursor", "cursor-agent acp")),
            _ => None,
        }
    }

    pub fn all_builtin() -> Vec<Self> {
        [
            "mcode", "codex", "claude", "gemini", "copilot", "kimi", "opencode", "cursor",
        ]
        .into_iter()
        .filter_map(Self::builtin)
        .collect()
    }

    /// 按名字解析 provider：先看内置预设，再看环境变量。
    ///
    /// 环境变量名为 `TEAMAI_PROVIDER_<大写名>`（连字符换成下划线），
    /// 值是完整的启动命令，例如：
    /// `TEAMAI_PROVIDER_MYAGENT="my-agent --acp"`。
    /// 这样接入任意 ACP agent 不必改代码。
    pub fn resolve(name: &str) -> Option<Self> {
        if let Some(spec) = Self::builtin(name) {
            return Some(spec);
        }
        let key = format!(
            "TEAMAI_PROVIDER_{}",
            name.to_uppercase().replace('-', "_")
        );
        let cmd = std::env::var(key).ok()?;
        if cmd.trim().is_empty() {
            return None;
        }
        Some(Self::new(name, cmd))
    }
}

/// Agent 侧产生的事件（已从 ACP 的 wire 结构里归一化）。
#[derive(Debug, Clone)]
pub enum AcpEvent {
    /// ACP 会话已经建好或续接成功。发出后上层就能持久化 session ID。
    SessionStarted { session_id: String, resumed: bool },
    /// Agent 回复的文本片段
    Output { text: String },
    /// Agent 的思考片段
    Thought { text: String },
    /// 工具调用开始或更新
    ToolCall {
        id: String,
        title: String,
        kind: String,
        status: String,
    },
    /// 上下文用量更新
    Usage {
        used: u64,
        size: u64,
        /// 累计成本（USD）。只有 currency=USD 时才给出。
        cost_usd: Option<f64>,
    },
    /// 一轮结束
    Finished { stop_reason: String },
}

/// 权限选项（本地语义，不暴露 ACP 类型）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionOptionKind {
    AllowOnce,
    AllowAlways,
    RejectOnce,
    RejectAlways,
}

impl PermissionOptionKind {
    fn from_acp(k: AcpPermissionKind) -> Self {
        match k {
            AcpPermissionKind::AllowOnce => Self::AllowOnce,
            AcpPermissionKind::AllowAlways => Self::AllowAlways,
            AcpPermissionKind::RejectOnce => Self::RejectOnce,
            AcpPermissionKind::RejectAlways => Self::RejectAlways,
            _ => Self::RejectOnce,
        }
    }
}

#[derive(Debug, Clone)]
pub struct PermissionOption {
    pub id: String,
    pub name: String,
    pub kind: PermissionOptionKind,
}

/// 上层对权限请求的回复。
#[derive(Debug, Clone)]
pub enum PermissionDecision {
    /// 选中某个选项（用 `PermissionOption.id`）
    Select(String),
    /// 直接取消
    Cancel,
}

impl PermissionDecision {
    /// 这个决策是否等同于「允许」。
    ///
    /// ACP 里「拒绝一次 / 总是拒绝」也是**选项**，同样走 `Select`，
    /// 只看 `Select` 就判断会把拒绝记成批准，所以必须回查选项的 kind。
    pub fn is_allow(&self, options: &[PermissionOption]) -> bool {
        match self {
            PermissionDecision::Select(id) => options
                .iter()
                .find(|o| &o.id == id)
                .map(|o| {
                    matches!(
                        o.kind,
                        PermissionOptionKind::AllowOnce | PermissionOptionKind::AllowAlways
                    )
                })
                .unwrap_or(false),
            PermissionDecision::Cancel => false,
        }
    }
}

/// Agent 发起的权限请求。上层必须回复，否则 Agent 会一直等待，任务卡死。
#[derive(Debug)]
pub struct PermissionRequest {
    pub id: u64,
    pub title: String,
    pub tool_call_id: String,
    pub options: Vec<PermissionOption>,
    reply: std::sync::Mutex<Option<oneshot::Sender<PermissionDecision>>>,
}

impl PermissionRequest {
    /// 构造一个权限请求。
    ///
    /// 正常流程里请求由 Agent 通过反向 RPC 发起；
    /// 这个构造器主要给测试和模拟 Agent 的场景用。
    pub fn new(
        id: u64,
        title: impl Into<String>,
        tool_call_id: impl Into<String>,
        options: Vec<PermissionOption>,
    ) -> Self {
        let (tx, _rx) = oneshot::channel();
        Self {
            id,
            title: title.into(),
            tool_call_id: tool_call_id.into(),
            options,
            reply: std::sync::Mutex::new(Some(tx)),
        }
    }

    /// 回复授权决策。可重复调用，但只有第一次生效。
    pub fn decide(&self, decision: PermissionDecision) {
        if let Some(tx) = self.reply.lock().unwrap().take() {
            let _ = tx.send(decision);
        }
    }
}

/// 一次 ACP 运行的结果。
#[derive(Debug, Clone)]
pub struct AcpOutcome {
    pub session_id: String,
    pub stop_reason: String,
}

/// 权限**自动**处理策略。
///
/// 只覆盖「立刻决策」的场景：CLI 的 `--yolo` / 默认拒绝。
/// GUI 默认走人工确认（把 Agent 挂起等用户点），不经过这里 ——
/// 需要等待用户时，上层改为消费 [`AcpSession::permissions`] 自己回复。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionPolicy {
    /// 全部拒绝（最保守）
    Deny,
    /// 优先 `allow_once`，其次 `allow_always`
    Yolo,
}

impl PermissionPolicy {
    /// 按策略计算某个权限请求的决策。
    pub fn decide(&self, options: &[PermissionOption]) -> PermissionDecision {
        match self {
            Self::Deny => PermissionDecision::Cancel,
            Self::Yolo => options
                .iter()
                .find(|o| o.kind == PermissionOptionKind::AllowOnce)
                .or_else(|| options.iter().find(|o| o.kind == PermissionOptionKind::AllowAlways))
                .map(|o| PermissionDecision::Select(o.id.clone()))
                .unwrap_or(PermissionDecision::Cancel),
        }
    }
}

/// 运行中的 ACP 会话句柄。
pub struct AcpSession {
    pub events: mpsc::UnboundedReceiver<AcpEvent>,
    pub permissions: mpsc::UnboundedReceiver<PermissionRequest>,
    pub done: tokio::task::JoinHandle<AcpResult<AcpOutcome>>,
    /// 会话结束信号：Agent 退出（或连接断开）时变为 `true`。
    ///
    /// 上层在等用户确认权限时用它脱困 —— 否则 Agent 挂了就没人回复，
    /// 等待会永远挂着。
    pub closed: tokio::sync::watch::Receiver<bool>,
}

/// 发起一次 ACP 运行。
///
/// 返回句柄后：
/// - `events` 持续流出 Agent 事件；
/// - `permissions` 流出权限请求，**必须**逐个 `decide`，否则 Agent 挂起；
/// - `done` 等待最终结果。
pub async fn start(spec: ProviderSpec, cwd: PathBuf, prompt: String) -> AcpResult<AcpSession> {
    start_with_session(spec, cwd, prompt, None).await
}

/// 与 [`start`] 相同，但可以尝试续接一个已有的 ACP 会话。
///
/// Agent 不声明 `loadSession` 或续接失败时会自动新建会话，不阻断运行。
pub async fn start_with_session(
    spec: ProviderSpec,
    cwd: PathBuf,
    prompt: String,
    resume_session: Option<String>,
) -> AcpResult<AcpSession> {
    let agent = build_agent(&spec)?;

    let (event_tx, event_rx) = mpsc::unbounded_channel();
    let (perm_tx, perm_rx) = mpsc::unbounded_channel();
    let perm_id = Arc::new(AtomicU64::new(1));

    let event_tx = Arc::new(event_tx);
    let perm_tx = Arc::new(perm_tx);
    let perm_id = Arc::clone(&perm_id);

    let tx_events = Arc::clone(&event_tx);
    let tx_events_notify = Arc::clone(&event_tx);
    let tx_perms = Arc::clone(&perm_tx);

    // 会话结束信号
    let (closed_tx, closed_rx) = tokio::sync::watch::channel(false);
    let closed_tx_task = closed_tx.clone();

    let done = tokio::spawn(async move {
        let result = agent_client_protocol::Client
            .v1()
            .on_receive_notification(
                async move |notification: SessionNotification, _cx| {
                    if let Some(ev) = convert_update(&notification.update) {
                        let _ = tx_events_notify.send(ev);
                    }
                    Ok(())
                },
                agent_client_protocol::on_receive_notification!(),
            )
            .on_receive_request(
                async move |request: RequestPermissionRequest, responder, _cx| {
                    let id = perm_id.fetch_add(1, Ordering::Relaxed);
                    let (reply_tx, reply_rx) = oneshot::channel();

                    let options: Vec<PermissionOption> = request
                        .options
                        .iter()
                        .map(|o| PermissionOption {
                            id: o.option_id.to_string(),
                            name: o.name.clone(),
                            kind: PermissionOptionKind::from_acp(o.kind),
                        })
                        .collect();

                    let title = request
                        .tool_call
                        .fields
                        .title
                        .clone()
                        .unwrap_or_else(|| request.tool_call.tool_call_id.to_string());
                    let tool_call_id = request.tool_call.tool_call_id.to_string();

                    let ask = PermissionRequest {
                        id,
                        title,
                        tool_call_id,
                        options,
                        reply: std::sync::Mutex::new(Some(reply_tx)),
                    };

                    if tx_perms.send(ask).is_err() {
                        // 没人接收权限请求，直接取消，避免 Agent 永久等待。
                        return responder.respond(RequestPermissionResponse::new(
                            RequestPermissionOutcome::Cancelled,
                        ));
                    }

                    let decision = reply_rx.await.unwrap_or(PermissionDecision::Cancel);
                    match decision {
                        PermissionDecision::Select(id) => {
                            // 只接受请求里真实存在的选项 id。
                            let matched = request
                                .options
                                .iter()
                                .find(|o| o.option_id.to_string() == id)
                                .cloned();
                            match matched {
                                Some(o) => responder.respond(RequestPermissionResponse::new(
                                    RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(
                                        o.option_id,
                                    )),
                                )),
                                None => responder.respond(RequestPermissionResponse::new(
                                    RequestPermissionOutcome::Cancelled,
                                )),
                            }
                        }
                        PermissionDecision::Cancel => responder.respond(RequestPermissionResponse::new(
                            RequestPermissionOutcome::Cancelled,
                        )),
                    }
                },
                agent_client_protocol::on_receive_request!(),
            )
            .connect_with(agent, async move |connection: ConnectionTo<Agent>| {
                let init = connection
                    .send_request(InitializeRequest::new(ProtocolVersion::V1))
                    .block_task()
                    .await
                    .map_err(agent_client_protocol::Error::into_internal_error)?;

                let mut resumed = false;
                let session_id = 'session: {
                    if let Some(loaded) = resume_session.as_deref()
                        && init.agent_capabilities.load_session
                        && connection
                            .send_request(LoadSessionRequest::new(
                                loaded.to_string(),
                                cwd.clone(),
                            ))
                            .block_task()
                            .await
                            .is_ok()
                    {
                        resumed = true;
                        break 'session loaded.to_string();
                    }
                    let session = connection
                        .send_request(NewSessionRequest::new(cwd))
                        .block_task()
                        .await
                        .map_err(agent_client_protocol::Error::into_internal_error)?;
                    session.session_id.to_string()
                };
                let _ = tx_events.send(AcpEvent::SessionStarted {
                    session_id: session_id.clone(),
                    resumed,
                });

                let response = connection
                    .send_request(PromptRequest::new(
                        session_id.clone(),
                        vec![ContentBlock::Text(TextContent::new(prompt))],
                    ))
                    .block_task()
                    .await
                    .map_err(agent_client_protocol::Error::into_internal_error)?;

                let stop_reason = stop_reason_str(&response.stop_reason);
                let _ = tx_events.send(AcpEvent::Finished {
                    stop_reason: stop_reason.clone(),
                });

                Ok(AcpOutcome {
                    session_id,
                    stop_reason,
                })
            })
            .await
            .map_err(|e| AcpError::Protocol(e.to_string()));
        // 无论正常结束还是异常退出都发信号：上层可能正卡在等用户确认权限，
        // 没有这个信号它会永远挂着。
        let _ = closed_tx_task.send(true);
        result
    });

    Ok(AcpSession {
        events: event_rx,
        permissions: perm_rx,
        done,
        closed: closed_rx,
    })
}

fn build_agent(spec: &ProviderSpec) -> AcpResult<AcpAgent> {
    // 优先用结构化配置：显式 env 比命令行里塞 KEY=VALUE 更可靠。
    let config = if spec.env.is_empty() {
        let agent = AcpAgent::from_str(&spec.command)
            .map_err(|e| AcpError::Spawn(format!("{}: {e}", spec.command)))?;
        agent.into_config()
    } else {
        let mut parts = shell_split(&spec.command)
            .ok_or_else(|| AcpError::Spawn(format!("无法解析命令: {}", spec.command)))?;
        if parts.is_empty() {
            return Err(AcpError::Spawn("命令为空".into()));
        }
        let command = parts.remove(0);
        let mut cfg = AcpAgentConfig::new(command).args(parts);
        for (k, v) in &spec.env {
            cfg = cfg.env(k.clone(), v.clone());
        }
        cfg
    };

    Ok(AcpAgent::new(config))
}

/// 极简 shell words 解析：支持引号包裹，不支持变量展开。
fn shell_split(s: &str) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut has_token = false;
    for ch in s.chars() {
        match quote {
            Some(q) => {
                if ch == q {
                    quote = None;
                } else {
                    cur.push(ch);
                }
            }
            None => match ch {
                '"' | '\'' => {
                    quote = Some(ch);
                    has_token = true;
                }
                c if c.is_whitespace() => {
                    if has_token {
                        out.push(std::mem::take(&mut cur));
                        has_token = false;
                    }
                }
                c => {
                    cur.push(c);
                    has_token = true;
                }
            },
        }
    }
    if quote.is_some() {
        return None;
    }
    if has_token {
        out.push(cur);
    }
    Some(out)
}

fn stop_reason_str(r: &StopReason) -> String {
    match r {
        StopReason::EndTurn => "end_turn".into(),
        StopReason::MaxTokens => "max_tokens".into(),
        StopReason::MaxTurnRequests => "max_turn_requests".into(),
        StopReason::Refusal => "refusal".into(),
        StopReason::Cancelled => "cancelled".into(),
        _ => "unknown".into(),
    }
}

fn convert_update(update: &SessionUpdate) -> Option<AcpEvent> {
    match update {
        SessionUpdate::AgentMessageChunk(chunk) => Some(AcpEvent::Output {
            text: chunk_text(&chunk.content),
        }),
        SessionUpdate::AgentThoughtChunk(chunk) => Some(AcpEvent::Thought {
            text: chunk_text(&chunk.content),
        }),
        SessionUpdate::ToolCall(call) => Some(AcpEvent::ToolCall {
            id: call.tool_call_id.to_string(),
            title: call.title.clone(),
            kind: format!("{:?}", call.kind).to_lowercase(),
            status: format!("{:?}", call.status).to_lowercase(),
        }),
        SessionUpdate::ToolCallUpdate(u) => {
            let title = u.fields.title.clone()?;
            Some(AcpEvent::ToolCall {
                id: u.tool_call_id.to_string(),
                title,
                kind: u
                    .fields
                    .kind
                    .map(|k| format!("{k:?}").to_lowercase())
                    .unwrap_or_else(|| "other".into()),
                status: u
                    .fields
                    .status
                    .map(|s| format!("{s:?}").to_lowercase())
                    .unwrap_or_else(|| "pending".into()),
            })
        }
        SessionUpdate::UsageUpdate(UsageUpdate { used, size, cost, .. }) => Some(AcpEvent::Usage {
            used: *used,
            size: *size,
            cost_usd: cost
                .as_ref()
                .filter(|c| c.currency.eq_ignore_ascii_case("USD"))
                .map(|c| c.amount),
        }),
        _ => None,
    }
}

fn chunk_text(block: &ContentBlock) -> String {
    match block {
        ContentBlock::Text(t) => t.text.clone(),
        _ => String::new(),
    }
}

/// 工具状态的可读名，供上层展示。
pub fn tool_status_label(status: &ToolCallStatus) -> &'static str {
    match status {
        ToolCallStatus::Pending => "等待中",
        ToolCallStatus::InProgress => "执行中",
        ToolCallStatus::Completed => "已完成",
        ToolCallStatus::Failed => "失败",
        _ => "未知",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_presets_cover_common_agent_clis() {
        for name in [
            "mcode", "codex", "claude", "gemini", "copilot", "kimi", "opencode", "cursor",
        ] {
            let spec = ProviderSpec::builtin(name).unwrap_or_else(|| panic!("缺少预设 {name}"));
            assert!(!spec.command.trim().is_empty());
        }
        assert_eq!(
            ProviderSpec::builtin("claude-code").unwrap().command,
            ProviderSpec::builtin("claude").unwrap().command
        );
        assert!(ProviderSpec::builtin("claude").unwrap().command.contains("claude-agent-acp"));
        assert_eq!(ProviderSpec::all_builtin().len(), 8);
    }
}
