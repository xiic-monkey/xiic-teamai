//! 权限链路集成测试：用夹具 agent 复现「请求权限 → 挂起 → 回复 → 继续」。
//!
//! 真实 agent（mcode / codex）不一定发权限请求，
//! 所以用 `tests/fixtures/fake_agent.py` 走完整的 ACP 握手。

use std::time::Duration;
use teamai_acp::{
    AcpEvent, PermissionDecision, PermissionOptionKind, ProviderSpec, start, start_with_session,
};

fn fake_provider() -> ProviderSpec {
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/fake_agent.py");
    ProviderSpec::new("fake", format!("python3 '{script}'"))
}

/// 权限请求必须能送到上层，且在回复之前 Agent 一直挂着。
#[tokio::test]
async fn 权限请求未回复时_agent_保持挂起() {
    let mut session = start(fake_provider(), std::env::temp_dir(), "hello".into())
        .await
        .expect("假 agent 应该能启动");

    let ask = tokio::time::timeout(Duration::from_secs(20), session.permissions.recv())
        .await
        .expect("应当收到权限请求")
        .expect("权限通道不应关闭");

    assert_eq!(ask.title, "写入 perm.txt");
    assert!(
        ask.options
            .iter()
            .any(|o| o.kind == PermissionOptionKind::AllowOnce),
        "应当有「允许一次」选项"
    );

    // 不回复：agent 不该结束
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(
        !session.done.is_finished(),
        "未回复权限请求时 agent 不应结束"
    );

    // 回复后 agent 继续并正常收尾
    let allow = ask
        .options
        .iter()
        .find(|o| o.kind == PermissionOptionKind::AllowOnce)
        .unwrap()
        .id
        .clone();
    ask.decide(PermissionDecision::Select(allow));

    let outcome = tokio::time::timeout(Duration::from_secs(20), &mut session.done)
        .await
        .expect("回复后 agent 应当结束")
        .expect("任务不应 panic")
        .expect("任务应当成功");
    assert_eq!(outcome.stop_reason, "end_turn");
}

/// 拒绝也要能走通：Agent 收到 cancelled 后照常结束本轮。
#[tokio::test]
async fn 拒绝权限后_agent_正常收尾() {
    let mut session = start(fake_provider(), std::env::temp_dir(), "hello".into())
        .await
        .expect("假 agent 应该能启动");

    let ask = tokio::time::timeout(Duration::from_secs(20), session.permissions.recv())
        .await
        .expect("应当收到权限请求")
        .expect("权限通道不应关闭");

    ask.decide(PermissionDecision::Cancel);

    let outcome = tokio::time::timeout(Duration::from_secs(20), &mut session.done)
        .await
        .expect("回复后 agent 应当结束")
        .expect("任务不应 panic")
        .expect("任务应当成功");
    assert_eq!(outcome.stop_reason, "end_turn");
}

/// Agent 声明 loadSession 时，可以续接指定会话。
#[tokio::test]
async fn 支持续接已有会话() {
    let mut session = start_with_session(
        fake_provider(),
        std::env::temp_dir(),
        "hello".into(),
        Some("sess-fake-existing".into()),
    )
    .await
    .expect("假 agent 应该能启动");

    let first = tokio::time::timeout(Duration::from_secs(20), session.events.recv())
        .await
        .expect("应当收到会话开始事件")
        .expect("事件通道不应关闭");
    match first {
        AcpEvent::SessionStarted { session_id, resumed } => {
            assert_eq!(session_id, "sess-fake-existing");
            assert!(resumed, "应当走 session/load 而不是新建会话");
        }
        other => panic!("第一个事件应当是会话开始，实际 {other:?}"),
    }

    let ask = tokio::time::timeout(Duration::from_secs(20), session.permissions.recv())
        .await
        .expect("应当收到权限请求")
        .expect("权限通道不应关闭");
    let allow = ask
        .options
        .iter()
        .find(|o| o.kind == PermissionOptionKind::AllowOnce)
        .unwrap()
        .id
        .clone();
    ask.decide(PermissionDecision::Select(allow));

    let outcome = tokio::time::timeout(Duration::from_secs(20), &mut session.done)
        .await
        .expect("回复后 agent 应当结束")
        .expect("任务不应 panic")
        .expect("任务应当成功");
    assert_eq!(outcome.session_id, "sess-fake-existing");
}

/// Agent 不支持 loadSession 时退回新建会话，不阻断运行。
#[tokio::test]
async fn 不支持续接时退回新建会话() {
    let mut provider = fake_provider();
    provider
        .env
        .push(("FAKE_AGENT_NO_LOAD".into(), "1".into()));
    let mut session = start_with_session(
        provider,
        std::env::temp_dir(),
        "hello".into(),
        Some("sess-fake-existing".into()),
    )
    .await
    .expect("假 agent 应该能启动");

    let first = tokio::time::timeout(Duration::from_secs(20), session.events.recv())
        .await
        .expect("应当收到会话开始事件")
        .expect("事件通道不应关闭");
    match first {
        AcpEvent::SessionStarted { session_id, resumed } => {
            assert_eq!(session_id, "sess-fake-0001");
            assert!(!resumed, "不支持 loadSession 时应当新建会话");
        }
        other => panic!("第一个事件应当是会话开始，实际 {other:?}"),
    }

    let ask = tokio::time::timeout(Duration::from_secs(20), session.permissions.recv())
        .await
        .expect("应当收到权限请求")
        .expect("权限通道不应关闭");
    ask.decide(PermissionDecision::Cancel);
    tokio::time::timeout(Duration::from_secs(20), &mut session.done)
        .await
        .expect("拒绝后 agent 应当结束")
        .expect("任务不应 panic")
        .expect("任务应当成功");
}
