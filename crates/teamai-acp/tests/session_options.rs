//! 模型与 thinking 配置链路：优先 ACP config_options，缺失时回退 session/set_model。

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use teamai_acp::{
    AcpEvent, AcpSessionOptions, AcpSession, ProviderSpec, start_with_options,
};

static NEXT: AtomicU64 = AtomicU64::new(1);

fn out_path(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "teamai-acp-{tag}-{}-{}.jsonl",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

fn chat_provider(env: &[(&str, &str)]) -> ProviderSpec {
    let script = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/fake_chat_agent.py"
    );
    let mut spec = ProviderSpec::new("fake-chat", format!("python3 '{script}'"));
    for (k, v) in env {
        spec.env.push(((*k).into(), (*v).into()));
    }
    spec
}

async fn drain_until_finished(session: &mut AcpSession) -> Vec<AcpEvent> {
    let mut events = Vec::new();
    loop {
        let ev = tokio::time::timeout(Duration::from_secs(20), session.events.recv())
            .await
            .expect("应当收到 ACP 事件")
            .expect("事件通道不应关闭");
        if matches!(ev, AcpEvent::Finished { .. }) {
            events.push(ev);
            return events;
        }
        events.push(ev);
    }
}

#[tokio::test]
async fn config_option_按模型与thinking设置() {
    let out = out_path("config");
    let provider = chat_provider(&[
        ("FAKE_CHAT_CONFIG_OPTIONS", "1"),
        ("FAKE_CHAT_CONFIG_OUT", out.to_str().unwrap()),
    ]);
    let mut session = start_with_options(
        provider,
        std::env::temp_dir(),
        "hello".into(),
        None,
        AcpSessionOptions {
            model: Some("gpt-two".into()),
            thinking_level: Some("high".into()),
            mcp_config: None,
        },
    )
    .await
    .expect("假 agent 应当能启动");

    let events = drain_until_finished(&mut session).await;
    assert!(
        events
            .iter()
            .any(|ev| matches!(ev, AcpEvent::SessionStarted { .. }))
    );
    assert!(
        !events
            .iter()
            .any(|ev| matches!(ev, AcpEvent::Warning { .. }))
    );
    let result = tokio::time::timeout(Duration::from_secs(20), &mut session.done)
        .await
        .expect("应当正常结束")
        .expect("任务不应 panic");
    assert!(result.is_ok(), "{result:?}");

    let text = std::fs::read_to_string(&out).expect("应记录配置请求");
    let rows: Vec<serde_json::Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(rows.len(), 2, "{text}");
    assert_eq!(rows[0]["method"], "session/set_config_option");
    assert_eq!(rows[0]["configId"], "model");
    assert_eq!(rows[0]["value"], "gpt-two");
    assert_eq!(rows[1]["configId"], "thinking");
    assert_eq!(rows[1]["value"], "high");
    let _ = std::fs::remove_file(out);
}

#[tokio::test]
async fn config_option缺失时回退到_session_set_model() {
    let out = out_path("fallback");
    let provider = chat_provider(&[("FAKE_CHAT_CONFIG_OUT", out.to_str().unwrap())]);
    let mut session = start_with_options(
        provider,
        std::env::temp_dir(),
        "hello".into(),
        None,
        AcpSessionOptions {
            model: Some("legacy-model".into()),
            thinking_level: None,
            mcp_config: None,
        },
    )
    .await
    .expect("假 agent 应当能启动");
    let _ = drain_until_finished(&mut session).await;
    let result = tokio::time::timeout(Duration::from_secs(20), &mut session.done)
        .await
        .expect("应当正常结束")
        .expect("任务不应 panic");
    assert!(result.is_ok(), "{result:?}");

    let text = std::fs::read_to_string(&out).expect("应记录 set_model 请求");
    let row: serde_json::Value = serde_json::from_str(text.trim()).unwrap();
    assert_eq!(row["method"], "session/set_model");
    assert_eq!(row["modelId"], "legacy-model");
    let _ = std::fs::remove_file(out);
}

#[tokio::test]
async fn 模型切换失败时本次运行失败() {
    let mut spec = chat_provider(&[("FAKE_CHAT_REJECT_MODEL", "1")]);
    spec.display_name = "fake".into();
    let mut session = start_with_options(
        spec,
        std::env::temp_dir(),
        "hello".into(),
        None,
        AcpSessionOptions {
            model: Some("bad-model".into()),
            thinking_level: None,
            mcp_config: None,
        },
    )
    .await
    .expect("假 agent 应当能启动");
    let result = tokio::time::timeout(Duration::from_secs(20), &mut session.done)
        .await
        .expect("应当返回失败")
        .expect("任务不应 panic");
    let err = result.expect_err("模型切换失败应当让运行失败");
    assert!(err.to_string().contains("bad-model"), "{err}");
}

#[tokio::test]
async fn thinking不受支持时只发warning() {
    let provider = chat_provider(&[]);
    let mut session = start_with_options(
        provider,
        std::env::temp_dir(),
        "hello".into(),
        None,
        AcpSessionOptions {
            model: None,
            thinking_level: Some("high".into()),
            mcp_config: None,
        },
    )
    .await
    .expect("假 agent 应当能启动");
    let events = drain_until_finished(&mut session).await;
    let warning = events
        .iter()
        .find_map(|ev| match ev {
            AcpEvent::Warning { message } => Some(message.clone()),
            _ => None,
        })
        .expect("应当有 warning 事件");
    assert!(warning.contains("thinking"), "{warning}");
    let result = tokio::time::timeout(Duration::from_secs(20), &mut session.done)
        .await
        .expect("应当正常结束")
        .expect("任务不应 panic");
    assert!(result.is_ok(), "{result:?}");
}

#[tokio::test]
async fn mcp配置注入session_new与load() {
    let config = serde_json::json!({
        "mcpServers": {
            "local": {
                "command": "npx",
                "args": ["-y", "demo-mcp"],
                "env": {"TOKEN": "secret"}
            },
            "remote": {
                "type": "http",
                "url": "https://example.com/mcp",
                "headers": {"Authorization": "Bearer x"}
            },
            "events": {
                "type": "sse",
                "url": "https://example.com/sse"
            },
            "off": {
                "command": "should-not-run",
                "enabled": false
            }
        }
    });

    for (resume, expected_method, tag) in [
        (None, "session/new", "new"),
        (Some("sess-chat-0001".to_string()), "session/load", "load"),
    ] {
        let out = out_path(&format!("mcp-{tag}"));
        let provider = chat_provider(&[("FAKE_CHAT_MCP_OUT", out.to_str().unwrap())]);
        let mut session = start_with_options(
            provider,
            std::env::temp_dir(),
            "hello".into(),
            resume,
            AcpSessionOptions {
                model: None,
                thinking_level: None,
                mcp_config: Some(config.clone()),
            },
        )
        .await
        .expect("假 agent 应当能启动");
        let _ = drain_until_finished(&mut session).await;
        let result = tokio::time::timeout(Duration::from_secs(20), &mut session.done)
            .await
            .expect("应当正常结束")
            .expect("任务不应 panic");
        assert!(result.is_ok(), "{result:?}");

        let text = std::fs::read_to_string(&out).expect("应记录 mcpServers");
        let recorded: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(recorded["method"], expected_method);
        let servers = recorded["mcpServers"].as_array().unwrap();
        assert_eq!(servers.len(), 3, "{recorded}");
        assert!(servers.iter().all(|server| server["name"] != "off"));
        let local = servers.iter().find(|s| s["name"] == "local").unwrap();
        assert_eq!(local["command"], "npx");
        assert_eq!(local["args"], serde_json::json!(["-y", "demo-mcp"]));
        assert_eq!(local["env"][0]["name"], "TOKEN");
        assert_eq!(local["env"][0]["value"], "secret");
        let remote = servers.iter().find(|s| s["name"] == "remote").unwrap();
        assert_eq!(remote["type"], "http");
        assert_eq!(remote["url"], "https://example.com/mcp");
        assert_eq!(remote["headers"][0]["name"], "Authorization");
        let events = servers.iter().find(|s| s["name"] == "events").unwrap();
        assert_eq!(events["type"], "sse");
        let _ = std::fs::remove_file(out);
    }
}
