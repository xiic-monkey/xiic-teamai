//! teamai-acp：ACP v1 客户端封装。
//!
//! 职责边界：
//! - 只负责「把一个 Agent 进程跑起来，喂一个 prompt，收回事件流」。
//! - 不关心任务、存储、UI；这些由上层（teamai-runner / teamai-app）负责。
//! - 只使用 ACP v1 稳定协议，不开任何 `unstable_*` feature。
//! - 模型/思考配置优先走稳定的 `session/set_config_option`；个别 provider
//!   只支持非标准 `session/set_model` 时作为兼容兜底。

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::v1::schema::{
    ContentBlock, InitializeRequest, LoadSessionRequest, NewSessionRequest,
    PermissionOptionKind as AcpPermissionKind, PromptRequest, RequestPermissionOutcome,
    RequestPermissionRequest, RequestPermissionResponse, SelectedPermissionOutcome,
    SessionConfigKind, SessionConfigOption, SessionConfigOptionCategory, SessionConfigOptionValue,
    SessionConfigSelect, SessionConfigSelectOption, SessionConfigSelectOptions, SessionNotification,
    SessionUpdate, SetSessionConfigOptionRequest, StopReason, TextContent, ToolCallStatus,
    UsageUpdate,
};
use agent_client_protocol::{AcpAgent, AcpAgentConfig, Agent};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use thiserror::Error;
use tokio::sync::{mpsc, oneshot};

mod providers;
pub mod models;
pub mod mcp;

pub use providers::{native_skills_dir, ProviderSpec};

/// ACP 相关错误。
#[derive(Debug, Error)]
pub enum AcpError {
    #[error("启动 Agent 失败: {0}")]
    Spawn(String),
    #[error("MCP 配置无效: {0}")]
    InvalidMcpConfig(String),
    #[error("ACP 协议错误: {0}")]
    Protocol(String),
    #[error("Agent 未返回会话 ID")]
    NoSessionId,
    #[error("Agent 提前退出: {0}")]
    AgentExited(String),
}

pub type AcpResult<T> = Result<T, AcpError>;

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
    /// 非致命配置提示（例如 provider 不支持所选的 thinking 级别）。
    Warning { message: String },
    /// 一轮结束
    Finished { stop_reason: String },
}

/// 会话建立后要应用的模型与思考配置。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AcpSessionOptions {
    /// 要切换到的模型 ID；None 表示沿用 provider 默认。
    pub model: Option<String>,
    /// 要切换到的思考/推理级别；None 表示沿用 provider 默认。
    pub thinking_level: Option<String>,
    /// Agent 级 MCP 配置（`mcpServers` / `mcp` 对象）；None 表示不注入。
    pub mcp_config: Option<serde_json::Value>,
}

/// 非标准 `session/set_model` 兼容请求（部分 provider 只支持它切换模型）。
#[derive(Debug, Clone, Serialize, Deserialize, agent_client_protocol::JsonRpcRequest)]
#[request(method = "session/set_model", response = serde_json::Value)]
struct SetSessionModelRequest {
    #[serde(rename = "sessionId")]
    session_id: String,
    #[serde(rename = "modelId")]
    model_id: String,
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
    start_with_options(
        spec,
        cwd,
        prompt,
        resume_session,
        AcpSessionOptions::default(),
    )
    .await
}

/// 与 [`start_with_session`] 相同，并在发送 prompt 前应用模型/思考配置。
///
/// 模型设置失败会让本次运行失败（避免用户以为选了模型却实际用了默认模型）；
/// thinking 设置失败只产生一条 [`AcpEvent::Warning`]，不阻断任务。
pub async fn start_with_options(
    spec: ProviderSpec,
    cwd: PathBuf,
    prompt: String,
    resume_session: Option<String>,
    options: AcpSessionOptions,
) -> AcpResult<AcpSession> {
    if let Err(reason) = spec.require_acp() {
        return Err(AcpError::Spawn(reason));
    }
    let mcp_servers = match options.mcp_config.as_ref() {
        Some(value) => mcp::mcp_servers_from_config(value)
            .map_err(AcpError::InvalidMcpConfig)?,
        None => Vec::new(),
    };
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
                let mut config_options: Vec<SessionConfigOption>;
                let session_id = 'session: {
                    if let Some(loaded) = resume_session.as_deref() {
                        if init.agent_capabilities.load_session
                            && let Ok(response) = connection
                                .send_request(LoadSessionRequest::new(
                                    loaded.to_string(),
                                    cwd.clone(),
                                )
                                .mcp_servers(mcp_servers.clone()))
                                .block_task()
                                .await
                        {
                            config_options = response.config_options.unwrap_or_default();
                            resumed = true;
                            break 'session loaded.to_string();
                        }
                    }
                    let session = connection
                        .send_request(NewSessionRequest::new(cwd).mcp_servers(mcp_servers.clone()))
                        .block_task()
                        .await
                        .map_err(agent_client_protocol::Error::into_internal_error)?;
                    config_options = session.config_options.unwrap_or_default();
                    session.session_id.to_string()
                };

                if let Some(model) = options
                    .model
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    apply_model(&connection, &session_id, model, &mut config_options)
                        .await
                        .map_err(config_error)?;
                }
                let warnings = apply_thinking(
                    &connection,
                    &session_id,
                    options
                        .thinking_level
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty()),
                    &mut config_options,
                )
                .await;
                for message in warnings {
                    let _ = tx_events.send(AcpEvent::Warning { message });
                }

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

fn config_error(message: String) -> agent_client_protocol::Error {
    agent_client_protocol::Error::internal_error().data(Some(serde_json::Value::String(message)))
}

fn is_model_option(option: &SessionConfigOption) -> bool {
    if matches!(
        option.category,
        Some(SessionConfigOptionCategory::ThoughtLevel)
    ) {
        return false;
    }
    matches!(option.category, Some(SessionConfigOptionCategory::Model))
        || option.id.to_string().eq_ignore_ascii_case("model")
        || option.name.trim().eq_ignore_ascii_case("model")
        || option.name.contains("模型")
}

fn is_thinking_option(option: &SessionConfigOption) -> bool {
    if is_model_option(option) {
        return false;
    }
    if matches!(
        option.category,
        Some(SessionConfigOptionCategory::ThoughtLevel)
    ) {
        return true;
    }
    let id = option.id.to_string().to_ascii_lowercase();
    let name = option.name.to_ascii_lowercase();
    id.contains("thinking")
        || id.contains("reasoning")
        || id.contains("effort")
        || name.contains("thinking")
        || name.contains("reasoning")
        || name.contains("effort")
        || name.contains("思考")
        || name.contains("推理")
}

fn select_options(select: &SessionConfigSelect) -> Vec<&SessionConfigSelectOption> {
    match &select.options {
        SessionConfigSelectOptions::Ungrouped(items) => items.iter().collect(),
        SessionConfigSelectOptions::Grouped(groups) => groups
            .iter()
            .flat_map(|group| group.options.iter())
            .collect(),
        _ => Vec::new(),
    }
}

fn select_value(option: &SessionConfigOption, requested: &str) -> Result<String, String> {
    let SessionConfigKind::Select(select) = &option.kind else {
        return Err(format!(
            "provider 的配置项「{}」不是可选项，无法设置为「{requested}」",
            option.name
        ));
    };
    let items = select_options(select);
    let found = items
        .iter()
        .find(|item| item.value.to_string() == requested)
        .or_else(|| {
            items
                .iter()
                .find(|item| item.value.to_string().eq_ignore_ascii_case(requested))
        })
        .or_else(|| {
            items
                .iter()
                .find(|item| item.name.eq_ignore_ascii_case(requested))
        });
    match found {
        Some(item) => Ok(item.value.to_string()),
        None => {
            let available: Vec<String> = items.iter().map(|item| item.value.to_string()).collect();
            Err(format!(
                "provider 的「{}」不支持「{requested}」；可选值：{}",
                option.name,
                if available.is_empty() {
                    "（无）".to_string()
                } else {
                    available.join(", ")
                }
            ))
        }
    }
}

async fn set_select_option(
    connection: &ConnectionTo<Agent>,
    session_id: &str,
    option: &SessionConfigOption,
    requested: &str,
    config_options: &mut Vec<SessionConfigOption>,
) -> Result<(), String> {
    let value = select_value(option, requested)?;
    let option_id = option.id.clone();
    let response = connection
        .send_request(SetSessionConfigOptionRequest::new(
            session_id.to_string(),
            option_id.clone(),
            SessionConfigOptionValue::value_id(value.clone()),
        ))
        .block_task()
        .await
        .map_err(|e| format!("设置「{}」为「{requested}」失败：{e}", option.name))?;
    *config_options = response.config_options;
    if let Some(updated) = config_options.iter().find(|item| item.id == option_id)
        && let SessionConfigKind::Select(select) = &updated.kind
        && select.current_value.to_string() != value
    {
        return Err(format!(
            "provider 没有确认「{}」已切换到「{requested}」（当前为「{}」）",
            option.name, select.current_value
        ));
    }
    Ok(())
}

async fn apply_model(
    connection: &ConnectionTo<Agent>,
    session_id: &str,
    requested: &str,
    config_options: &mut Vec<SessionConfigOption>,
) -> Result<(), String> {
    if let Some(index) = config_options.iter().position(is_model_option) {
        let option = config_options[index].clone();
        set_select_option(connection, session_id, &option, requested, config_options).await
    } else {
        connection
            .send_request(SetSessionModelRequest {
                session_id: session_id.to_string(),
                model_id: requested.to_string(),
            })
            .block_task()
            .await
            .map(|_| ())
            .map_err(|e| format!("provider 无法切换到模型「{requested}」：{e}"))
    }
}

async fn apply_thinking(
    connection: &ConnectionTo<Agent>,
    session_id: &str,
    requested: Option<&str>,
    config_options: &mut Vec<SessionConfigOption>,
) -> Vec<String> {
    let Some(requested) = requested else {
        return Vec::new();
    };
    let Some(index) = config_options.iter().position(is_thinking_option) else {
        return vec![format!(
            "provider 未提供 thinking 配置，已忽略「{requested}」"
        )];
    };
    let option = config_options[index].clone();
    match set_select_option(connection, session_id, &option, requested, config_options).await {
        Ok(()) => Vec::new(),
        Err(message) => vec![format!("{message}，已继续使用 provider 默认值")],
    }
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
