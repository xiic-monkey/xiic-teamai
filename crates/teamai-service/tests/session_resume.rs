//! 会话续接：第二次运行要把上次保存的 ACP session ID 传给 Agent，
//! 由 Agent 通过 `session/load` 续接；Agent 不支持时由 ACP 层退回新建会话。

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use teamai_core::agent::Agent;
use teamai_core::exec::RunStatus;
use teamai_service::{NewIssue, Team, TeamConfig};

static FILES: OnceLock<(PathBuf, PathBuf)> = OnceLock::new();

fn register_provider() -> &'static (PathBuf, PathBuf) {
    FILES.get_or_init(|| {
        let script = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../teamai-acp/tests/fixtures/fake_agent.py"
        );
        let base = std::env::temp_dir().join(format!(
            "teamai-resume-env-{}-{}",
            std::process::id(),
            teamai_core::time::now_ms()
        ));
        std::fs::create_dir_all(&base).unwrap();
        let load_out = base.join("load.txt");
        let session_out = base.join("session.txt");
        // SAFETY: 这个测试二进制只跑这一组夹具，值在 Once 内设置一次。
        unsafe {
            std::env::set_var(
                "TEAMAI_PROVIDER_P0RESUMEFAKE",
                format!("python3 '{script}'"),
            );
            std::env::set_var("FAKE_AGENT_SLEEP_SECS", "0");
            std::env::set_var("FAKE_AGENT_LOAD_OUT", &load_out);
            std::env::set_var("FAKE_AGENT_SESSION_OUT", &session_out);
        }
        (load_out, session_out)
    })
}

fn fixture(name: &str, base: &std::path::Path) -> Arc<Team> {
    let dir = base.join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    Team::bootstrap(
        dir.join("t.db"),
        TeamConfig {
            repo: dir.clone(),
            worktree_root: dir.join("worktrees"),
            retry_base_backoff: Duration::from_secs(60),
            ..Default::default()
        },
    )
    .unwrap()
}

#[tokio::test]
async fn 第二次运行会续接上次会话() {
    let (load_out, _session_out) = register_provider();
    let team = fixture("resume", load_out.parent().unwrap());
    let agent = team
        .create_agent(Agent::new(
            team.workspace().id,
            "续接码",
            "p0resumefake",
        ))
        .unwrap();
    let issue = team.create_issue(NewIssue::new("连续会话任务")).unwrap();

    team.dispatch(issue.id, agent.id).unwrap();
    let mut runs = Vec::new();
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        runs = team.runs(issue.id, 10).unwrap();
        if runs.len() == 1 && runs[0].status == RunStatus::Succeeded {
            break;
        }
    }
    assert_eq!(runs.len(), 1, "第一次运行应当只有一个成功运行：{runs:?}");
    assert_eq!(runs[0].status, RunStatus::Succeeded, "{:?}", runs[0].error);
    assert_eq!(
        runs[0].session_id.as_deref(),
        Some("sess-fake-0001"),
        "首次运行要把 ACP 会话编号落库"
    );
    let _ = std::fs::remove_file(load_out);

    team.dispatch(issue.id, agent.id).unwrap();
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        runs = team.runs(issue.id, 10).unwrap();
        if runs.len() == 2 && runs.iter().all(|r| r.status.is_terminal()) {
            break;
        }
    }
    assert_eq!(runs.len(), 2, "第二次运行应当新开一条运行：{runs:?}");
    assert!(
        runs.iter().all(|r| r.status == RunStatus::Succeeded),
        "两次运行都应当成功：{:?}",
        runs.iter().map(|r| &r.error).collect::<Vec<_>>()
    );
    let loaded = std::fs::read_to_string(load_out).expect("第二次运行应当调用 session/load");
    assert_eq!(loaded, "sess-fake-0001", "应当续接上次保存的会话");
}
