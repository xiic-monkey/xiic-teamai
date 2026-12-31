//! 服务端 ↔ 远程 runtime 的线协议。
//!
//! 放两个方向的消息枚举在这里，是因为服务端与 daemon 各是一个 crate，
//! 谁依赖谁都会把对方的重依赖（axum / 进程管理）拖进来。领域模型是两边共同语言，
//! 协议也就跟着落在 `teamai-core`。
//!
//! 设计取舍：
//! - **一次运行的结果整批回传**（[`RunReport`]），不是每条日志都发一帧。
//!   远程运行本来就只在结束时对服务端有意义（任务进评审、收件箱通知），
//!   批量回传让 daemon 少一半状态机，也天然能跨断线重放。
//! - **权限请求必须实时**：Agent 会挂在那里等，所以 [`RuntimeToServer::PermissionAsked`]
//!   与 [`ServerToRuntime::PermissionDecision`] 是一问一答，不跟着结果一起走。
//! - 运行规格只传「跟本机环境无关」的部分，repo / worktree / provider 命令
//!   一律由 daemon 按自己机器上的配置解析。

use serde::{Deserialize, Serialize};

use crate::agent::RuntimeStatus;
use crate::event::PermissionPrompt;
use crate::exec::{Run, RunLogEntry};
use crate::ids::{AgentId, IssueId, RunId, RuntimeId, WorkspaceId};
use crate::org::SkillContext;

/// 服务端 → runtime。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerToRuntime {
    /// 开工。收到就该在本机建 worktree、起 ACP 会话。
    StartRun(RunRequest),
    /// 取消：daemon 应尽快收尾，并把最终结果回传。
    CancelRun { run_id: RunId },
    /// 对某条权限请求的回答。`request_id` 是 daemon 自己生成的，服务端原样带回。
    PermissionDecision {
        request_id: String,
        decision: WireDecision,
    },
}

/// runtime → 服务端。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RuntimeToServer {
    /// 连上就注册：我是谁、能跑哪些 provider。
    Register(RuntimeHello),
    /// 心跳，服务端据此更新 `last_seen_at`，超时即认定掉线。
    Heartbeat { at: i64 },
    /// Agent 在等人工确认。
    PermissionAsked { prompt: PermissionPrompt },
    /// 一次运行的最终结果：运行状态 + 全量日志。
    RunReport(RunReport),
    /// 运行态自报：服务端据此把 runtime 标成繁忙 / 空闲。
    Status { status: RuntimeStatus },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeHello {
    /// daemon 固定的 runtime 编号（`--runtime-id`）。重连、重启都复用同一条记录；
    /// 不给就由服务端新建。
    #[serde(default)]
    pub runtime_id: Option<RuntimeId>,
    /// 展示名，例如「构建机 2 号」
    pub name: String,
    /// 主机标识，仅用于展示与排查
    pub host: String,
    /// 本机能启动的 provider 名（`mcode`、`codex`、自定义都算）
    #[serde(default)]
    pub providers: Vec<String>,
}

/// 一次远程运行的规格。字段与 `teamai_runner::RunSpec` 对齐，
/// 但不含路径、进程句柄这些只在本机有意义的东西。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunRequest {
    pub run_id: RunId,
    pub workspace_id: WorkspaceId,
    pub issue_id: IssueId,
    pub agent_id: AgentId,
    /// 交付分支名，例如 `TEAM-12`
    pub branch_key: String,
    pub title: String,
    pub body: String,
    /// 上一次交接的评论，拼进提示词
    pub handoff: Option<String>,
    /// 启用的技能上下文；运行时按 provider 写成原生 SKILL.md。
    #[serde(default)]
    pub skills: Vec<SkillContext>,
    /// 项目文档上下文（已按标题渲染好）
    #[serde(default)]
    pub docs: Vec<String>,
    /// 小队上下文（任务挂了小队时才有）
    #[serde(default)]
    pub squad: Option<String>,
    pub system_prompt: Option<String>,
    /// daemon 在本机按这个名字解析 provider
    pub provider: String,
    /// 要切换到的模型；None 表示沿用 provider 默认。
    #[serde(default)]
    pub model: Option<String>,
    /// 要切换到的思考/推理级别；None 表示沿用 provider 默认。
    #[serde(default)]
    pub thinking_level: Option<String>,
    /// Agent 级 MCP 配置；None 表示不注入。
    #[serde(default)]
    pub mcp_config: Option<serde_json::Value>,
    /// 等人工确认的上限（秒）
    pub permission_timeout_secs: u64,
    /// 单次运行的最长时长（秒）。0 表示不限制。
    #[serde(default = "default_run_timeout_secs")]
    pub run_timeout_secs: u64,
    /// 上一次运行留下的 ACP 会话编号；有就尝试续接。
    #[serde(default)]
    pub resume_session: Option<String>,
}

fn default_run_timeout_secs() -> u64 {
    3600
}

/// 运行结束的回传。日志按本机顺序给全量，服务端重新编号后落库。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunReport {
    pub run: Run,
    #[serde(default)]
    pub logs: Vec<RunLogEntry>,
}

/// 权限回答。刻意不复用 ACP 的决策类型：core 不该依赖 ACP 的 wire 结构。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireDecision {
    Select { option_id: String },
    Cancel,
}

impl WireDecision {
    /// 这个回答算不算「允许」。判断依据是选项语义，不是字符串。
    pub fn is_allow(&self, options: &[crate::event::PermissionChoice]) -> bool {
        match self {
            Self::Cancel => false,
            Self::Select { option_id } => options
                .iter()
                .find(|o| &o.id == option_id)
                .map(|o| o.kind.is_allow())
                .unwrap_or(false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{PermissionChoice, PermissionChoiceKind};

    fn choices() -> Vec<PermissionChoice> {
        vec![
            PermissionChoice {
                id: "allow-once".into(),
                label: "允许一次".into(),
                kind: PermissionChoiceKind::AllowOnce,
            },
            PermissionChoice {
                id: "reject-once".into(),
                label: "拒绝".into(),
                kind: PermissionChoiceKind::RejectOnce,
            },
        ]
    }

    #[test]
    fn wire_messages_round_trip() {
        let msg = ServerToRuntime::CancelRun {
            run_id: RunId::new(),
        };
        let text = serde_json::to_string(&msg).unwrap();
        assert!(text.contains("cancel_run"), "tag 应当是 snake_case：{text}");
        let back: ServerToRuntime = serde_json::from_str(&text).unwrap();
        assert!(matches!(back, ServerToRuntime::CancelRun { .. }));
    }

    #[test]
    fn decision_allow_follows_option_kind() {
        let opts = choices();
        assert!(WireDecision::Select {
            option_id: "allow-once".into()
        }
        .is_allow(&opts));
        assert!(!WireDecision::Select {
            option_id: "reject-once".into()
        }
        .is_allow(&opts));
        assert!(!WireDecision::Select {
            option_id: "不存在".into()
        }
        .is_allow(&opts));
        assert!(!WireDecision::Cancel.is_allow(&opts));
    }

    #[test]
    fn run_request_defaults_skills() {
        let req: RunRequest = serde_json::from_value(serde_json::json!({
            "run_id": RunId::new(),
            "workspace_id": WorkspaceId::new(),
            "issue_id": IssueId::new(),
            "agent_id": AgentId::new(),
            "branch_key": "TEAM-1",
            "title": "t",
            "body": "",
            "handoff": null,
            "system_prompt": null,
            "provider": "mcode",
            "permission_timeout_secs": 600,
        }))
        .unwrap();
        assert!(req.skills.is_empty(), "skills 缺省应当为空");
        assert!(req.docs.is_empty(), "docs 缺省应当为空");
        assert!(req.squad.is_none(), "squad 缺省应当为空");
    }
}
