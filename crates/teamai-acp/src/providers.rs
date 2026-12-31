//! 内置 Provider 预设与启动命令解析。
//!
//! 31 个内置预设与 Multica 支持的 CLI 清单保持一致。多数 CLI 原生支持 ACP，
//! 不原生支持的通过 npm 上的 ACP 桥接启动；少数暂时没有可用桥接的仍保留预设、
//! 探测与协议标记，启动时会给出明确提示，并允许用 `TEAMAI_PROVIDER_<NAME>`
//! 改为指向任意 ACP 适配器。

use teamai_core::provider::{ProviderInfo, ProviderProtocol};

/// 一个内置 Provider 的静态定义。
pub(crate) struct BuiltinPreset {
    pub id: &'static str,
    pub display_name: &'static str,
    /// 探测 PATH 时检查的可执行文件；npm 适配器预设检查其底层 CLI。
    pub executable: &'static str,
    pub command: &'static str,
    pub protocol: ProviderProtocol,
    pub description: &'static str,
}

pub(crate) const PRESETS: &[BuiltinPreset] = &[
    BuiltinPreset {
        id: "claude",
        display_name: "Claude Code",
        executable: "claude",
        command: "npx -y @agentclientprotocol/claude-agent-acp@latest",
        protocol: ProviderProtocol::Acp,
        description: "Anthropic Claude Code，经 claude-agent-acp 适配器接入 ACP",
    },
    BuiltinPreset {
        id: "codex",
        display_name: "OpenAI Codex",
        executable: "codex",
        command: "npx -y @agentclientprotocol/codex-acp@latest",
        protocol: ProviderProtocol::Acp,
        description: "OpenAI Codex，经 codex-acp 适配器接入 ACP",
    },
    BuiltinPreset {
        id: "cursor",
        display_name: "Cursor Agent",
        executable: "cursor-agent",
        command: "cursor-agent acp",
        protocol: ProviderProtocol::Acp,
        description: "Cursor Agent CLI（ACP 模式）",
    },
    BuiltinPreset {
        id: "copilot",
        display_name: "GitHub Copilot CLI",
        executable: "copilot",
        command: "copilot --acp --stdio",
        protocol: ProviderProtocol::Acp,
        description: "GitHub Copilot CLI（ACP over stdio）",
    },
    BuiltinPreset {
        id: "opencode",
        display_name: "OpenCode",
        executable: "opencode",
        command: "opencode acp",
        protocol: ProviderProtocol::Acp,
        description: "OpenCode 原生 ACP 服务",
    },
    BuiltinPreset {
        id: "openclaw",
        display_name: "OpenClaw",
        executable: "openclaw",
        command: "npx -y openclaw-acp",
        protocol: ProviderProtocol::Acp,
        description: "OpenClaw，经 openclaw-acp 适配器接入 ACP",
    },
    BuiltinPreset {
        id: "hermes",
        display_name: "Hermes",
        executable: "hermes",
        command: "hermes acp",
        protocol: ProviderProtocol::Acp,
        description: "Hermes 原生 ACP 子命令",
    },
    BuiltinPreset {
        id: "pi",
        display_name: "Pi",
        executable: "pi",
        command: "npx -y pi-acp",
        protocol: ProviderProtocol::Acp,
        description: "Pi coding agent，经 pi-acp 适配器接入 ACP",
    },
    BuiltinPreset {
        id: "antigravity",
        display_name: "Antigravity",
        executable: "agy",
        command: "npx -y antigravity-acp",
        protocol: ProviderProtocol::Acp,
        description: "Google Antigravity（agy），经 antigravity-acp 适配器接入 ACP",
    },
    BuiltinPreset {
        id: "codebuddy",
        display_name: "CodeBuddy",
        executable: "codebuddy",
        command: "codebuddy",
        protocol: ProviderProtocol::Json,
        description: "Tencent CodeBuddy CLI（当前使用 JSON 流协议）",
    },
    BuiltinPreset {
        id: "deveco",
        display_name: "DevEco Code",
        executable: "deveco",
        command: "deveco",
        protocol: ProviderProtocol::Json,
        description: "华为 DevEco Code（当前使用 JSON 流协议）",
    },
    BuiltinPreset {
        id: "grok",
        display_name: "Grok",
        executable: "grok",
        command: "grok --no-auto-update agent --always-approve stdio",
        protocol: ProviderProtocol::Acp,
        description: "xAI Grok Build CLI 原生 ACP",
    },
    BuiltinPreset {
        id: "kimi",
        display_name: "Kimi",
        executable: "kimi",
        command: "kimi acp",
        protocol: ProviderProtocol::Acp,
        description: "Kimi CLI 原生 ACP",
    },
    BuiltinPreset {
        id: "kiro",
        display_name: "Kiro CLI",
        executable: "kiro-cli",
        command: "kiro-cli acp --trust-all-tools",
        protocol: ProviderProtocol::Acp,
        description: "Kiro CLI 原生 ACP（托管运行由工具信任策略控制）",
    },
    BuiltinPreset {
        id: "qoder",
        display_name: "Qoder CLI",
        executable: "qodercli",
        command: "qodercli --yolo --acp",
        protocol: ProviderProtocol::Acp,
        description: "Qoder CLI 国际版原生 ACP",
    },
    BuiltinPreset {
        id: "qoderclicn",
        display_name: "Qoder CN",
        executable: "qoderclicn",
        command: "qoderclicn --yolo --acp",
        protocol: ProviderProtocol::Acp,
        description: "Qoder CLI 中国版原生 ACP",
    },
    BuiltinPreset {
        id: "qwen",
        display_name: "Qwen Code",
        executable: "qwen",
        command: "qwen",
        protocol: ProviderProtocol::Http,
        description: "Qwen Code（当前通过 qwen serve 的 HTTP/SSE ACP 服务提供）",
    },
    BuiltinPreset {
        id: "qwenpaw",
        display_name: "QwenPaw",
        executable: "qwenpaw",
        command: "qwenpaw acp",
        protocol: ProviderProtocol::Acp,
        description: "QwenPaw 原生 ACP 子命令",
    },
    BuiltinPreset {
        id: "reasonix",
        display_name: "Reasonix",
        executable: "reasonix",
        command: "reasonix acp --profile balanced --planner auto --sandbox-network auto --sandbox-bash auto --workspace-only",
        protocol: ProviderProtocol::Acp,
        description: "DeepSeek Reasonix 原生 ACP",
    },
    BuiltinPreset {
        id: "traecli",
        display_name: "Trae CLI",
        executable: "traecli",
        command: "traecli acp serve --yolo --disallowed-tool EnterPlanMode --disallowed-tool ExitPlanMode",
        protocol: ProviderProtocol::Acp,
        description: "Trae CLI 原生 ACP serve",
    },
    BuiltinPreset {
        id: "dsh",
        display_name: "DeepSeek Harness",
        executable: "dsh",
        command: "npx -y dsh-acp",
        protocol: ProviderProtocol::Acp,
        description: "DeepSeek Harness，经 dsh-acp 适配器接入 ACP",
    },
    BuiltinPreset {
        id: "omp",
        display_name: "Oh-My-Pi",
        executable: "omp",
        command: "npx -y omp-acp",
        protocol: ProviderProtocol::Acp,
        description: "Oh-My-Pi，经 omp-acp 适配器接入 ACP",
    },
    BuiltinPreset {
        id: "mcode",
        display_name: "MiniMax Code",
        executable: "mcode",
        command: "npx -y @minimax-ai/code-acp@latest acp",
        protocol: ProviderProtocol::Acp,
        description: "MiniMax Code，经 code-acp 适配器接入 ACP",
    },
    BuiltinPreset {
        id: "dim",
        display_name: "Dim",
        executable: "dim",
        command: "dim acp",
        protocol: ProviderProtocol::Acp,
        description: "Dim Code 原生 ACP",
    },
    BuiltinPreset {
        id: "codearts",
        display_name: "Huawei Cloud CodeArts",
        executable: "codearts",
        command: "codearts",
        protocol: ProviderProtocol::Json,
        description: "华为云 CodeArts（当前使用 JSON 流协议）",
    },
    BuiltinPreset {
        id: "zeroclaw",
        display_name: "ZeroClaw",
        executable: "zeroclaw",
        command: "zeroclaw acp",
        protocol: ProviderProtocol::Acp,
        description: "ZeroClaw 原生 ACP",
    },
    BuiltinPreset {
        id: "muse",
        display_name: "Muse Code",
        executable: "muse",
        command: "npx -y muse-acp",
        protocol: ProviderProtocol::Acp,
        description: "Meta Muse Code，经 muse-acp 适配器接入 ACP",
    },
    BuiltinPreset {
        id: "devin",
        display_name: "Devin CLI",
        executable: "devin",
        command: "devin acp",
        protocol: ProviderProtocol::Acp,
        description: "Devin CLI 原生 ACP",
    },
    BuiltinPreset {
        id: "amp",
        display_name: "Amp",
        executable: "amp",
        command: "npx -y amp-acp",
        protocol: ProviderProtocol::Acp,
        description: "Amp Code，经 amp-acp 适配器接入 ACP",
    },
    BuiltinPreset {
        id: "droid",
        display_name: "Factory Droid",
        executable: "droid",
        command: "npx -y droid-acp",
        protocol: ProviderProtocol::Acp,
        description: "Factory Droid，经 droid-acp 适配器接入 ACP",
    },
    BuiltinPreset {
        id: "zcode",
        display_name: "ZCode",
        executable: "zcode",
        command: "zcode",
        protocol: ProviderProtocol::Json,
        description: "ZCode CLI（当前使用私有协议）",
    },
];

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
    pub display_name: String,
    pub executable: String,
    pub protocol: ProviderProtocol,
    pub description: String,
    pub builtin: bool,
}

impl ProviderSpec {
    pub fn new(name: impl Into<String>, command: impl Into<String>) -> Self {
        let name = name.into();
        let command = command.into();
        Self {
            display_name: name.clone(),
            executable: first_command_token(&command).unwrap_or_default(),
            protocol: ProviderProtocol::Acp,
            description: String::new(),
            builtin: false,
            name,
            command,
            env: Vec::new(),
        }
    }

    pub fn with_env(mut self, k: impl Into<String>, v: impl Into<String>) -> Self {
        self.env.push((k.into(), v.into()));
        self
    }

    fn from_preset(preset: &BuiltinPreset, override_command: Option<String>) -> Self {
        match override_command {
            Some(command) => Self {
                name: preset.id.to_string(),
                executable: first_command_token(&command).unwrap_or_default(),
                command,
                env: Vec::new(),
                display_name: preset.display_name.to_string(),
                // 环境变量覆盖的约定就是「指向一个 ACP agent」。
                protocol: ProviderProtocol::Acp,
                description: format!("{}（启动命令已由环境变量覆盖）", preset.description),
                builtin: true,
            },
            None => Self {
                name: preset.id.to_string(),
                command: preset.command.to_string(),
                executable: preset.executable.to_string(),
                env: Vec::new(),
                display_name: preset.display_name.to_string(),
                protocol: preset.protocol,
                description: preset.description.to_string(),
                builtin: true,
            },
        }
    }

    fn custom_from_env(name: &str, command: String) -> Self {
        Self {
            display_name: name.to_string(),
            executable: first_command_token(&command).unwrap_or_default(),
            protocol: ProviderProtocol::Acp,
            description: "通过环境变量接入的自定义 ACP provider".to_string(),
            builtin: false,
            name: name.to_string(),
            command,
            env: Vec::new(),
        }
    }

    /// 内置 provider 预设。
    ///
    /// 另外保留已下线的 `gemini` 作为兼容别名，不进入 31 个官方预设列表，
    /// 避免老配置直接失效。
    pub fn builtin(name: &str) -> Option<Self> {
        if let Some(preset) = preset(name) {
            return Some(Self::from_preset(preset, None));
        }
        if name == "gemini" {
            return Some(Self {
                name: "gemini".into(),
                command: "gemini --acp".into(),
                env: Vec::new(),
                display_name: "Gemini CLI（旧预设）".into(),
                executable: "gemini".into(),
                protocol: ProviderProtocol::Acp,
                description: "Gemini CLI 旧预设，保留用于兼容已有智能体".into(),
                builtin: true,
            });
        }
        None
    }

    /// 31 个内置 CLI 预设。
    pub fn all_builtin() -> Vec<Self> {
        PRESETS
            .iter()
            .map(|preset| Self::from_preset(preset, None))
            .collect()
    }

    /// 内置预设 + 环境变量覆盖/新增的 provider，按稳定顺序返回。
    pub fn all_known() -> Vec<Self> {
        let mut out: Vec<Self> = PRESETS
            .iter()
            .map(|preset| {
                let command = env_override_for_preset(preset);
                Self::from_preset(preset, command)
            })
            .collect();
        let mut custom = Vec::new();
        for (key, value) in std::env::vars() {
            let Some(suffix) = key.strip_prefix("TEAMAI_PROVIDER_") else {
                continue;
            };
            if suffix.is_empty() || value.trim().is_empty() {
                continue;
            }
            let name = suffix.to_ascii_lowercase().replace('_', "-");
            if preset(&name).is_some() {
                continue;
            }
            custom.push(Self::custom_from_env(&name, value));
        }
        custom.sort_by(|a, b| a.name.cmp(&b.name));
        custom.dedup_by(|a, b| a.name == b.name);
        out.extend(custom);
        out
    }

    /// 按名字解析 provider：内置预设可被环境变量覆盖，自定义 provider 走环境变量。
    ///
    /// 环境变量名为 `TEAMAI_PROVIDER_<大写名>`（连字符换成下划线），
    /// 值是完整的启动命令，例如：
    /// `TEAMAI_PROVIDER_MYAGENT="my-agent --acp"`。
    pub fn resolve(name: &str) -> Option<Self> {
        if let Some(preset) = preset(name) {
            return Some(Self::from_preset(preset, env_override_for_preset(preset)));
        }
        let key = env_key(name);
        if let Ok(cmd) = std::env::var(&key)
            && !cmd.trim().is_empty()
        {
            return Some(Self::custom_from_env(name, cmd));
        }
        // 已下线的 gemini 仍允许用旧配置直接解析；官方 31 个预设已在上面返回。
        Self::builtin(name)
    }

    pub fn info(&self) -> ProviderInfo {
        ProviderInfo {
            name: self.name.clone(),
            display_name: self.display_name.clone(),
            command: self.command.clone(),
            executable: self.executable.clone(),
            protocol: self.protocol,
            description: self.description.clone(),
            builtin: self.builtin,
            env_key: self.env_key(),
            models: crate::models::catalog(&self.name),
        }
    }

    /// 这个 provider 的静态模型目录（含 `TEAMAI_MODELS_<NAME>` 覆盖）。
    pub fn models(&self) -> Vec<teamai_core::provider::ModelInfo> {
        crate::models::catalog(&self.name)
    }

    pub fn env_key(&self) -> String {
        env_key(&self.name)
    }

    /// 运行工作区里该 provider 的原生技能目录。
    pub fn native_skills_dir(&self) -> &'static str {
        native_skills_dir(&self.name)
    }

    /// 当前运行时只直接支持 ACP；给不支持协议的 provider 一个可操作的提示。
    pub fn require_acp(&self) -> Result<(), String> {
        if self.protocol.is_acp() {
            return Ok(());
        }
        Err(format!(
            "provider「{}」（{}）使用 {}，当前运行时只支持 ACP；安装 ACP 适配器后可用 {} 覆盖启动命令",
            self.display_name,
            self.name,
            self.protocol.label(),
            self.env_key()
        ))
    }
}

/// provider 原生发现技能的项目级目录（相对工作区根）。
///
/// 多数 ACP CLI 会从各自的隐藏目录自动加载 `skills/<name>/SKILL.md`；
/// 没有已知约定的 provider（含自定义 provider）落到 `.agent_context/skills`，
/// 由提示词列出路径让 Agent 自行读取。
pub fn native_skills_dir(provider: &str) -> &'static str {
    let provider = if provider == "claude-code" {
        "claude"
    } else {
        provider
    };
    match provider {
        "claude" => ".claude/skills",
        "codex" => ".agents/skills",
        "cursor" => ".cursor/skills",
        "copilot" => ".github/skills",
        "opencode" => ".opencode/skills",
        "openclaw" => "skills",
        "pi" => ".pi/skills",
        "antigravity" => ".agents/skills",
        "codebuddy" => ".codebuddy/skills",
        "deveco" => ".deveco/skills",
        "grok" => ".grok/skills",
        "kimi" => ".kimi/skills",
        "kiro" => ".kiro/skills",
        "qoder" | "qoderclicn" => ".qoder/skills",
        "qwen" => ".qwen/skills",
        "qwenpaw" => "skill_pool",
        "reasonix" => ".reasonix/skills",
        "traecli" => ".traecli/skills",
        "dsh" => ".dsh/skills",
        "omp" => ".omp/skills",
        "mcode" => ".minimax/skills",
        "codearts" => ".codeartsdoer/skills",
        "muse" | "gemini" => ".agents/skills",
        "devin" => ".devin/skills",
        "amp" => ".agents/skills",
        "droid" => ".factory/skills",
        "zcode" => ".zcode/skills",
        _ => ".agent_context/skills",
    }
}

fn preset(name: &str) -> Option<&'static BuiltinPreset> {
    let name = if name == "claude-code" { "claude" } else { name };
    PRESETS.iter().find(|preset| preset.id == name)
}

fn env_key(name: &str) -> String {
    format!(
        "TEAMAI_PROVIDER_{}",
        name.to_uppercase().replace('-', "_")
    )
}

fn env_override_for_preset(preset: &BuiltinPreset) -> Option<String> {
    let mut keys = vec![env_key(preset.id)];
    if preset.id == "claude" {
        keys.push(env_key("claude-code"));
    }
    for key in keys {
        if let Ok(value) = std::env::var(key)
            && !value.trim().is_empty()
        {
            return Some(value);
        }
    }
    None
}

fn first_command_token(command: &str) -> Option<String> {
    // 复用 lib.rs 里的 shell words 解析，避免路径里有空格时探测错位。
    crate::shell_split(command).and_then(|mut parts| {
        if parts.is_empty() {
            None
        } else {
            Some(parts.remove(0))
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_presets_cover_official_31_clis() {
        let names = [
            "claude",
            "codex",
            "cursor",
            "copilot",
            "opencode",
            "openclaw",
            "hermes",
            "pi",
            "antigravity",
            "codebuddy",
            "deveco",
            "grok",
            "kimi",
            "kiro",
            "qoder",
            "qoderclicn",
            "qwen",
            "qwenpaw",
            "reasonix",
            "traecli",
            "dsh",
            "omp",
            "mcode",
            "dim",
            "codearts",
            "zeroclaw",
            "muse",
            "devin",
            "amp",
            "droid",
            "zcode",
        ];
        assert_eq!(names.len(), 31);
        assert_eq!(ProviderSpec::all_builtin().len(), names.len());
        for name in names {
            let spec = ProviderSpec::builtin(name).unwrap_or_else(|| panic!("缺少预设 {name}"));
            assert_eq!(spec.name, name);
            assert!(!spec.command.trim().is_empty());
            assert!(!spec.display_name.trim().is_empty());
            assert!(!spec.executable.trim().is_empty());
        }
    }

    #[test]
    fn all_builtin_ids_are_unique() {
        let specs = ProviderSpec::all_builtin();
        let mut names: Vec<&str> = specs.iter().map(|s| s.name.as_str()).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), specs.len());
    }

    #[test]
    fn claude_code_alias_points_to_claude() {
        assert_eq!(
            ProviderSpec::builtin("claude-code").unwrap().name,
            "claude"
        );
        assert_eq!(
            ProviderSpec::builtin("claude-code").unwrap().command,
            ProviderSpec::builtin("claude").unwrap().command
        );
        assert!(ProviderSpec::builtin("claude").unwrap().command.contains("claude-agent-acp"));
    }

    #[test]
    fn legacy_gemini_is_still_resolvable_but_not_in_official_catalog() {
        let gemini = ProviderSpec::builtin("gemini").expect("兼容旧 gemini 配置");
        assert!(gemini.command.contains("--acp"));
        assert!(ProviderSpec::all_builtin().iter().all(|s| s.name != "gemini"));
    }

    #[test]
    fn unsupported_protocol_has_actionable_error() {
        let spec = ProviderSpec::builtin("qwen").unwrap();
        assert!(!spec.protocol.is_acp());
        let err = spec.require_acp().unwrap_err();
        assert!(err.contains("TEAMAI_PROVIDER_QWEN"), "{err}");
        assert!(ProviderSpec::builtin("claude").unwrap().require_acp().is_ok());
    }

    #[test]
    fn native_skills_dir_按provider映射并回退() {
        assert_eq!(native_skills_dir("claude"), ".claude/skills");
        assert_eq!(native_skills_dir("claude-code"), ".claude/skills");
        assert_eq!(native_skills_dir("codex"), ".agents/skills");
        assert_eq!(native_skills_dir("codebuddy"), ".codebuddy/skills");
        assert_eq!(native_skills_dir("qoderclicn"), ".qoder/skills");
        assert_eq!(native_skills_dir("omp"), ".omp/skills");
        assert_eq!(native_skills_dir("mcode"), ".minimax/skills");
        assert_eq!(native_skills_dir("custom-provider"), ".agent_context/skills");
        for spec in ProviderSpec::all_builtin() {
            assert!(!spec.native_skills_dir().is_empty());
        }
    }
}
