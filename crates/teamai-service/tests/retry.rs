//! 失败自动重试的端到端验证。
//!
//! 用一个解析不出启动配置的 provider，保证第一次尝试就失败；
//! 退避基数压到 20ms，让整条重试链在几十毫秒里走完。

use std::time::Duration;
use teamai_core::agent::Agent;
use teamai_core::exec::RunStatus;
use teamai_service::{NewIssue, Team, TeamConfig};

#[tokio::test]
async fn 失败的运行会按次数自动重试并通知人() {
    let dir = std::env::temp_dir().join(format!(
        "teamai-retry-{}-{}",
        std::process::id(),
        teamai_core::time::now_ms()
    ));
    std::fs::create_dir_all(&dir).unwrap();

    let team = Team::bootstrap(
        dir.join("t.db"),
        TeamConfig {
            repo: dir.clone(),
            worktree_root: dir.join("worktrees"),
            retry_base_backoff: Duration::from_millis(20),
            ..Default::default()
        },
    )
    .unwrap();

    let agent = team
        .create_agent(Agent::new(
            team.workspace().id,
            "坏码",
            "no-such-provider-for-retry-test",
        ))
        .unwrap();
    let issue = team.create_issue(NewIssue::new("必然失败")).unwrap();

    team.dispatch(issue.id, agent.id).unwrap();

    // 首次 + 两次重试：退避 20ms、80ms，加启动开销，给足 5 秒
    let mut runs = Vec::new();
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        runs = team.runs(issue.id, 10).unwrap();
        if runs.len() >= 3 && runs.iter().all(|r| r.status.is_terminal()) {
            break;
        }
    }

    assert_eq!(runs.len(), 3, "应当恰好尝试 3 次，实际 {}", runs.len());
    let mut attempts: Vec<u32> = runs.iter().map(|r| r.attempt).collect();
    attempts.sort_unstable();
    assert_eq!(attempts, vec![1, 2, 3], "尝试序号应当连续递增");
    assert!(
        runs.iter().all(|r| r.status == RunStatus::Failed),
        "三次都应记为失败，而不是取消：{:?}",
        runs.iter().map(|r| r.status).collect::<Vec<_>>()
    );

    // 不能静悄悄失败：人要收到一条带原因的收件箱。
    // 收件箱是在运行收尾之后写的，所以这里要再多等一会儿，不能一看到终态就读。
    let mut inbox = Vec::new();
    for _ in 0..40 {
        inbox = team.inbox(false, 10).unwrap();
        if inbox.iter().any(|i| i.title.contains("执行失败")) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        inbox.iter().any(|i| i.title.contains("执行失败")),
        "应当投一条失败通知，实际 {:?}",
        inbox.iter().map(|i| i.title.clone()).collect::<Vec<_>>()
    );

    // 智能体不能停在 busy，否则后续派发会被并发上限卡住
    let agents = team.agents().unwrap();
    assert_eq!(
        agents[0].status,
        teamai_core::agent::AgentStatus::Idle,
        "跑完要把智能体放回空闲"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn 取消之后不再重试() {
    let dir = std::env::temp_dir().join(format!(
        "teamai-cancel-{}-{}",
        std::process::id(),
        teamai_core::time::now_ms()
    ));
    std::fs::create_dir_all(&dir).unwrap();

    // 退避拉长，让人有机会在重试之前叫停
    let team = Team::bootstrap(
        dir.join("t.db"),
        TeamConfig {
            repo: dir.clone(),
            worktree_root: dir.join("worktrees"),
            retry_base_backoff: Duration::from_secs(30),
            ..Default::default()
        },
    )
    .unwrap();

    let agent = team
        .create_agent(Agent::new(
            team.workspace().id,
            "坏码",
            "no-such-provider-for-retry-test",
        ))
        .unwrap();
    let issue = team.create_issue(NewIssue::new("跑一半叫停")).unwrap();
    let run = team.dispatch(issue.id, agent.id).unwrap();

    // 等第一次失败进入退避
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        if let Ok(Some(r)) = team.store().get_run(run) {
            if r.status.is_terminal() {
                break;
            }
        }
    }

    assert!(team.cancel_run(run), "运行应当还挂在退避里，可以被叫停");
    tokio::time::sleep(Duration::from_millis(400)).await;

    let runs = team.runs(issue.id, 10).unwrap();
    assert_eq!(runs.len(), 1, "叫停之后不应再生成新的运行");
    assert_eq!(
        team.agents().unwrap()[0].status,
        teamai_core::agent::AgentStatus::Idle
    );

    let _ = std::fs::remove_dir_all(&dir);
}
