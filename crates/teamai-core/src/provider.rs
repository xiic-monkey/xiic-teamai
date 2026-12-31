//! Agent Provider 目录。
//!
//! 这里只描述「一台机器上可能装了什么 CLI、它用什么协议和 agent 通讯」，
//! 不包含启动命令；具体命令由 `teamai-acp` 解析，避免把本机进程细节写进领域层。
//! 目录既用于设置页/CLI 展示，也用于启动前给出明确的协议不支持提示。

use serde::{Deserialize, Serialize};

/// Provider CLI 与 daemon 通讯的基础协议。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderProtocol {
    /// ACP（Agent Client Protocol）stdio，本运行时直接支持。
    Acp,
    /// 行分隔 JSON / stream-json 事件流，需要额外适配器。
    Json,
    /// 私有 RPC（如 Pi 的 JSON RPC），需要额外适配器。
    Rpc,
    /// HTTP/SSE 服务，需要额外适配器。
    Http,
}

impl ProviderProtocol {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Acp => "acp",
            Self::Json => "json",
            Self::Rpc => "rpc",
            Self::Http => "http",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Acp => "ACP",
            Self::Json => "JSON（需 ACP 适配器）",
            Self::Rpc => "RPC（需 ACP 适配器）",
            Self::Http => "HTTP（需 ACP 适配器）",
        }
    }

    pub fn is_acp(&self) -> bool {
        *self == Self::Acp
    }
}

/// 一个可选的思考/推理级别。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThinkingLevelInfo {
    /// 传给 provider 的原始值，例如 `low`、`medium`、`high`。
    pub id: String,
    /// 界面展示名。
    pub label: String,
    /// 说明文字（可选）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Provider 的模型目录项。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelInfo {
    /// 传给 provider 的模型 ID。
    pub id: String,
    /// 界面展示名。
    pub label: String,
    /// 是否是目录推荐的默认模型。
    #[serde(default)]
    pub is_default: bool,
    /// 未显式指定 thinking 时该模型使用的默认级别（可选）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_thinking: Option<String>,
    /// 该模型支持的 thinking 级别；为空表示未知/不支持。
    #[serde(default)]
    pub thinking_levels: Vec<ThinkingLevelInfo>,
}

/// 一个可展示/可解析的 Provider。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderInfo {
    /// 稳定的 provider id，写进智能体配置。
    pub name: String,
    /// 界面展示名。
    pub display_name: String,
    /// 实际启动命令（通过环境变量覆盖时是覆盖后的命令）。
    pub command: String,
    /// 自动探测时检查的可执行文件。
    pub executable: String,
    /// 本机 CLI 的通讯协议。
    pub protocol: ProviderProtocol,
    /// 说明文字。
    pub description: String,
    /// 是否内置预设（环境变量新增的 provider 为 false）。
    pub builtin: bool,
    /// 覆盖启动命令用的环境变量名。
    pub env_key: String,
    /// 静态模型目录（可能为空，表示需要手工填写模型或运行时动态发现）。
    #[serde(default)]
    pub models: Vec<ModelInfo>,
}

impl ProviderInfo {
    /// 当前运行时能否直接启动这个 provider。
    pub fn can_run_locally(&self) -> bool {
        self.protocol.is_acp()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acp_is_the_only_directly_runnable_protocol() {
        assert!(ProviderProtocol::Acp.is_acp());
        for protocol in [
            ProviderProtocol::Json,
            ProviderProtocol::Rpc,
            ProviderProtocol::Http,
        ] {
            assert!(!protocol.is_acp());
        }
    }
}
