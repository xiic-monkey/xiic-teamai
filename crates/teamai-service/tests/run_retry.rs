//! 手动重试：只有失败或已取消的运行可以重来，且新开一条运行而不是复用旧编号。

use std::sync::Arc;
use std::time::Duration;
use teamai_core::agent::Agent;
use teamai_core::exec::{Run, RunStatus};
use teamai_service::{NewIssue, Team, TeamConfig};

fn fixture(name: &str) -> Arc<Team> {
    let dir = std::env::temp_dir().join(format!(
        "teamai-manual-retry-{name}-{}-{}",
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
            retry_base_backoff: Duration::from_secs(60),
            ..Default::default()
        },
    )
    .unwrap()
}

fn failed_run(team: &Arc<Team>, name: &str) -> teamai_core::ids::RunId {
    let agent = team
        .create_agent(Agent::new(
            team.workspace().id,
            name,
            "no-such-provider-manual-retry",
        ))
        .unwrap();
    let issue = team.create_issue(NewIssue::new("可重试任务")).unwrap();
    let mut run = Run::new(team.workspace().id, issue.id, agent.id);
    run.status = RunStatus::Failed;
    run.error = Some("上次失败".into());
    run.ended_at = Some(teamai_core::time::now_ms());
    team.store().insert_run(&run).unwrap();
    run.id
}

#[tokio::test]
async fn 失败运行可以手动重试并新建运行() {
    let team = fixture("retry");
    let old = failed_run(&team, "小码");

    let new_run = team.retry_run(old).expect("失败运行应当能重试");
    assert_ne!(new_run, old, "重试必须新开运行，便于分别回放日志与用量");

    let runs = team.runs(failed_run_issue(&team, old), 10).unwrap();
    assert!(
        runs.iter().any(|r| r.id == new_run),
        "新运行应当已经落库：{runs:?}"
    );
    let old_run = runs.iter().find(|r| r.id == old).unwrap();
    assert_eq!(old_run.status, RunStatus::Failed, "旧运行保持失败记录");
}

fn failed_run_issue(team: &Arc<Team>, run_id: teamai_core::ids::RunId) -> teamai_core::ids::IssueId {
    team.store().get_run(run_id).unwrap().unwrap().issue_id
}

#[test]
fn 成功运行不能重试() {
    let team = fixture("succeeded");
    let agent = team
        .create_agent(Agent::new(
            team.workspace().id,
            "小码",
            "no-such-provider-manual-retry",
        ))
        .unwrap();
    let issue = team.create_issue(NewIssue::new("已完成任务")).unwrap();
    let mut run = Run::new(team.workspace().id, issue.id, agent.id);
    run.status = RunStatus::Succeeded;
    run.ended_at = Some(teamai_core::time::now_ms());
    team.store().insert_run(&run).unwrap();

    let err = team.retry_run(run.id).unwrap_err().to_string();
    assert!(err.contains("失败或已取消"), "报错要说清条件：{err}");
}
