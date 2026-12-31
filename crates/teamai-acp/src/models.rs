//! 静态模型目录与 thinking 级别。
//!
//! 目录只作为离线兜底和界面提示：运行时真正生效的模型/思考配置仍由
//! provider 通过 ACP `config_options` 或 `session/set_model` 决定。
//! 对没有静态目录的 provider，可以使用 `TEAMAI_MODELS_<NAME>` 手工补充
//! （逗号分隔的模型 ID，例如 `TEAMAI_MODELS_QWEN="qwen3-coder-plus,qwen3-coder-flash"`）。

use teamai_core::provider::{ModelInfo, ThinkingLevelInfo};

fn level(id: &str, label: &str) -> ThinkingLevelInfo {
    ThinkingLevelInfo {
        id: id.to_string(),
        label: label.to_string(),
        description: None,
    }
}

fn level_with(
    id: &str,
    label: &str,
    description: &str,
) -> ThinkingLevelInfo {
    ThinkingLevelInfo {
        id: id.to_string(),
        label: label.to_string(),
        description: Some(description.to_string()),
    }
}

fn standard_thinking(include_max: bool, include_ultra: bool) -> Vec<ThinkingLevelInfo> {
    let mut levels = vec![
        level_with(
            "low",
            "Low",
            "Fast responses with lighter reasoning",
        ),
        level_with(
            "medium",
            "Medium",
            "Balances speed and reasoning depth for everyday tasks",
        ),
        level_with(
            "high",
            "High",
            "Greater reasoning depth for complex problems",
        ),
        level_with(
            "xhigh",
            "Extra high",
            "Extra high reasoning depth for complex problems",
        ),
    ];
    if include_max {
        levels.push(level_with(
            "max",
            "Max",
            "Maximum reasoning depth for the hardest problems",
        ));
    }
    if include_ultra {
        levels.push(level_with(
            "ultra",
            "Ultra",
            "Maximum reasoning with automatic task delegation",
        ));
    }
    levels
}

fn claude_thinking() -> Vec<ThinkingLevelInfo> {
    vec![
        level("low", "Low"),
        level("medium", "Medium"),
        level("high", "High"),
        level("xhigh", "Extra high"),
        level("max", "Max"),
    ]
}

fn model(
    id: &str,
    label: &str,
    is_default: bool,
    default_thinking: Option<&str>,
    thinking_levels: Vec<ThinkingLevelInfo>,
) -> ModelInfo {
    ModelInfo {
        id: id.to_string(),
        label: label.to_string(),
        is_default,
        default_thinking: default_thinking.map(str::to_string),
        thinking_levels,
    }
}

fn claude_models() -> Vec<ModelInfo> {
    let thinking = claude_thinking();
    [
        ("claude-opus-5-5", "Claude Opus 5.5"),
        ("claude-sonnet-5", "Claude Sonnet 5"),
        ("claude-sonnet-4-6", "Claude Sonnet 4.6"),
        ("claude-fable-5-1", "Claude Fable 5.1"),
        ("claude-fable-5", "Claude Fable 5"),
        ("claude-opus-5", "Claude Opus 5"),
        ("claude-opus-4-8", "Claude Opus 4.8"),
        ("claude-opus-4-7", "Claude Opus 4.7"),
        ("claude-haiku-4-5-20251001", "Claude Haiku 4.5"),
        ("claude-opus-4-6", "Claude Opus 4.6"),
        ("claude-sonnet-4-5", "Claude Sonnet 4.5"),
    ]
    .into_iter()
    .map(|(id, label)| {
        model(
            id,
            label,
            id == "claude-sonnet-4-6",
            Some("medium"),
            thinking.clone(),
        )
    })
    .collect()
}

fn codex_models() -> Vec<ModelInfo> {
    [
        ("gpt-6-astra", "GPT-6 Astra", "low", true, true),
        ("gpt-6.1-sol", "GPT-6.1 Sol", "low", true, true),
        ("gpt-6.1-terra", "GPT-6.1 Terra", "low", true, true),
        ("gpt-6-sol", "GPT-6 Sol", "medium", true, true),
        ("gpt-6-luna", "GPT-6 Luna", "medium", true, false),
        ("gpt-5.6-sol", "GPT-5.6 Sol", "low", true, true),
        ("gpt-5.6-terra", "GPT-5.6 Terra", "medium", true, true),
        ("gpt-5.6-luna", "GPT-5.6 Luna", "medium", true, false),
        ("gpt-5.5", "GPT-5.5", "medium", false, false),
        ("gpt-5.4", "GPT-5.4", "medium", false, false),
        ("gpt-5.4-mini", "GPT-5.4-Mini", "medium", false, false),
        ("gpt-5.3-codex", "GPT-5.3-Codex", "medium", false, false),
        ("gpt-5.2", "GPT-5.2", "medium", false, false),
    ]
    .into_iter()
    .map(|(id, label, default_level, include_max, include_ultra)| {
        model(
            id,
            label,
            id == "gpt-6-astra",
            Some(default_level),
            standard_thinking(include_max, include_ultra),
        )
    })
    .collect()
}

fn cursor_models() -> Vec<ModelInfo> {
    vec![model("auto", "Auto", true, None, Vec::new())]
}

fn copilot_models() -> Vec<ModelInfo> {
    [
        ("gpt-5.5", "GPT-5.5"),
        ("gpt-5.4", "GPT-5.4"),
        ("gpt-5.4-mini", "GPT-5.4 mini"),
        ("gpt-5.3-codex", "GPT-5.3-Codex"),
        ("gpt-5.2-codex", "GPT-5.2-Codex"),
        ("gpt-5.2", "GPT-5.2"),
        ("gpt-5-mini", "GPT-5 mini"),
        ("gpt-4.1", "GPT-4.1"),
        ("claude-opus-4.7", "Claude Opus 4.7"),
        ("claude-sonnet-4.6", "Claude Sonnet 4.6"),
        ("claude-sonnet-4.5", "Claude Sonnet 4.5"),
        ("claude-haiku-4.5", "Claude Haiku 4.5"),
    ]
    .into_iter()
    .map(|(id, label)| model(id, label, false, None, Vec::new()))
    .collect()
}

fn grok_models() -> Vec<ModelInfo> {
    let levels = |include_xhigh: bool| {
        let mut out = vec![
            level("low", "Low"),
            level("medium", "Medium"),
            level("high", "High"),
        ];
        if include_xhigh {
            out.push(level("xhigh", "Extra high"));
        }
        out
    };
    vec![
        model("grok-4.6", "Grok 4.6", true, None, levels(true)),
        model("grok-4.5", "Grok 4.5", false, None, levels(false)),
        model(
            "grok-composer-2.5-fast",
            "Grok Composer 2.5 Fast",
            false,
            None,
            Vec::new(),
        ),
    ]
}

fn codebuddy_models() -> Vec<ModelInfo> {
    [
        ("claude-sonnet-4.6", "Claude Sonnet 4.6"),
        ("claude-opus-4.7", "Claude Opus 4.7"),
        ("gemini-3.1-pro", "Gemini 3.1 Pro"),
        ("gpt-5.5", "GPT 5.5"),
        ("deepseek-v3-2-volc-ioa", "Deepseek V3 2 Volc IOA"),
    ]
    .into_iter()
    .map(|(id, label)| {
        model(
            id,
            label,
            id == "claude-sonnet-4.6",
            None,
            Vec::new(),
        )
    })
    .collect()
}

fn static_models(provider: &str) -> Vec<ModelInfo> {
    match provider {
        "claude" | "claude-code" => claude_models(),
        "codex" => codex_models(),
        "cursor" => cursor_models(),
        "copilot" => copilot_models(),
        "grok" => grok_models(),
        "codebuddy" => codebuddy_models(),
        _ => Vec::new(),
    }
}

fn env_key(provider: &str) -> String {
    format!(
        "TEAMAI_MODELS_{}",
        provider.to_uppercase().replace('-', "_")
    )
}

/// 解析环境变量里的模型列表：逗号分隔，去空白、去重，首项为默认。
fn parse_model_override(raw: &str) -> Vec<ModelInfo> {
    let mut out: Vec<ModelInfo> = Vec::new();
    for id in raw.split(',') {
        let id = id.trim();
        if id.is_empty() || out.iter().any(|m| m.id == id) {
            continue;
        }
        let is_default = out.is_empty();
        out.push(model(id, id, is_default, None, Vec::new()));
    }
    out
}

/// 返回某个 provider 的模型目录。
///
/// 优先级：`TEAMAI_MODELS_<NAME>` 覆盖 > 内置静态目录 > 空目录。
pub fn catalog(provider: &str) -> Vec<ModelInfo> {
    if let Ok(raw) = std::env::var(env_key(provider))
        && !raw.trim().is_empty()
    {
        let overridden = parse_model_override(&raw);
        if !overridden.is_empty() {
            return overridden;
        }
    }
    static_models(provider)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 静态目录包含claude与codex的模型和thinking() {
        let claude = static_models("claude");
        assert_eq!(claude.len(), 11);
        let default = claude.iter().find(|m| m.is_default).unwrap();
        assert_eq!(default.id, "claude-sonnet-4-6");
        assert_eq!(default.default_thinking.as_deref(), Some("medium"));
        assert_eq!(default.thinking_levels.len(), 5);

        let codex = static_models("codex");
        assert_eq!(codex.len(), 13);
        assert!(codex.iter().any(|m| m.is_default && m.id == "gpt-6-astra"));
        let astra = codex.iter().find(|m| m.id == "gpt-6-astra").unwrap();
        assert!(
            astra
                .thinking_levels
                .iter()
                .any(|l| l.id == "ultra")
        );
        let gpt52 = codex.iter().find(|m| m.id == "gpt-5.2").unwrap();
        assert!(!gpt52.thinking_levels.iter().any(|l| l.id == "max"));
    }

    #[test]
    fn grok思考级别按模型区分() {
        let grok = static_models("grok");
        let g46 = grok.iter().find(|m| m.id == "grok-4.6").unwrap();
        assert!(g46.thinking_levels.iter().any(|l| l.id == "xhigh"));
        let g45 = grok.iter().find(|m| m.id == "grok-4.5").unwrap();
        assert!(!g45.thinking_levels.iter().any(|l| l.id == "xhigh"));
        let composer = grok
            .iter()
            .find(|m| m.id == "grok-composer-2.5-fast")
            .unwrap();
        assert!(composer.thinking_levels.is_empty());
    }

    #[test]
    fn 模型覆盖解析去重并标记首个默认() {
        let models = parse_model_override(" qwen-a, qwen-b ,, qwen-a ");
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].id, "qwen-a");
        assert!(models[0].is_default);
        assert_eq!(models[1].id, "qwen-b");
        assert!(!models[1].is_default);
    }
}
