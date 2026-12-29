//! 运行级超时：超时按失败收尾，且不会自动重试把同样的时长再烧一遍。
//!
//! 用夹具 agent 睡 2 秒，配置 400ms 超时，验证运行不会无限挂着。

use std::sync::{Arc, Once};
use std::time::Duration;
use teamai_core::agent::Agent;
use teamai_core::exec::RunStatus;
use teamai_service::{NewIssue, Team, TeamConfig};

static INIT: Once = Once::new();

fn register_slow_provider() {
    INIT.call_once(|| {
        let script = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../teamai-acp/tests/fixtures/fake_agent.py"
        );
        // SAFETY: 这个测试二进制只启动这一种夹具，值恒定，并行读取也一致。
        unsafe {
            std::env::set_var("TEAMAI_PROVIDER_P0SLOWFAKE", format!("python3 '{script}'"));
            std::env::set_var("FAKE_AGENT_SLEEP_SECS", "2");
        }
    });
}

fn fixture(name: &str) -> Arc<Team> {
    register_slow_provider();
    let dir = std::env::temp_dir().join(format!(
        "teamai-timeout-{name}-{}-{}",
        std::process::id(),
        teamai_core::time::now_ms()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    Team::bootstrap(
        dir.join("t.db"),
        TeamConfig {
            repo: dir.clone(),
            worktree_root: dir.join("worktrees"),
            run_timeout: Duration::from_millis(400),
            retry_base_backoff: Duration::from_millis(20),
            ..Default::default()
        },
    )
    .unwrap()
}

#[tokio::test]
async fn 超时按失败收尾且不自动重试() {
    let team = fixture("no-retry");
    let agent = team
        .create_agent(Agent::new(
            team.workspace().id,
            "慢码",
            "p0slowfake",
        ))
        .unwrap();
    let issue = team.create_issue(NewIssue::new("必然超时")).unwrap();
    team.dispatch(issue.id, agent.id).unwrap();

    let mut runs = Vec::new();
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        runs = team.runs(issue.id, 10).unwrap();
        if runs.len() == 1 && runs[0].status.is_terminal() {
            break;
        }
    }
    assert_eq!(runs.len(), 1, "超时不应自动重试：{runs:?}");
    assert_eq!(runs[0].status, RunStatus::Failed, "超时按失败处理");
    assert!(
        runs[0]
            .error
            .as_deref()
            .is_some_and(|e| e.contains("超时")),
        "错误信息要说明超时：{:?}",
        runs[0].error
    );

    // 再等一会儿：如果自动重试逻辑没被挡住，这里会多出第二条运行。
    tokio::time::sleep(Duration::from_millis(300)).await;
    let runs = team.runs(issue.id, 10).unwrap();
    assert_eq!(runs.len(), 1, "超时后不应悄悄重试：{runs:?}");
}
