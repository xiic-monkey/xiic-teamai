//! 智能体绑定远程运行时后的派发路径。

use std::sync::{Arc, Mutex};
use teamai_core::agent::{Agent, Runtime, RuntimeKind, RuntimeStatus};
use teamai_core::ids::RuntimeId;
use teamai_core::wire::RunRequest;
use teamai_service::{NewIssue, Team, TeamConfig};

fn fixture(name: &str) -> Arc<Team> {
    let dir = std::env::temp_dir().join(format!(
        "teamai-binding-{name}-{}-{}",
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
            ..Default::default()
        },
    )
    .unwrap()
}

fn remote_runtime(team: &Team, name: &str) -> Runtime {
    let now = teamai_core::time::now_ms();
    let rt = Runtime {
        id: RuntimeId::new(),
        workspace_id: team.workspace().id,
        name: name.into(),
        kind: RuntimeKind::Remote,
        host: "remote.test".into(),
        status: RuntimeStatus::Online,
        last_seen_at: now,
        created_at: now,
    };
    team.store().insert_runtime(&rt).unwrap();
    rt
}

#[test]
fn 绑定远程运行时的智能体走远程派发器() {
    let team = fixture("dispatch");
    let rt = remote_runtime(&team, "云端");
    let mut agent = Agent::new(team.workspace().id, "远程小码", "mcode");
    agent.runtime_id = Some(rt.id);
    let agent = team.create_agent(agent).unwrap();
    let issue = team.create_issue(NewIssue::new("远程跑")).unwrap();

    let captured: Arc<Mutex<Vec<(RuntimeId, RunRequest)>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&captured);
    team.set_remote_dispatcher(move |runtime_id, request| {
        sink.lock().unwrap().push((runtime_id, request));
        true
    });

    let run_id = team.dispatch(issue.id, agent.id).unwrap();
    let sent = captured.lock().unwrap();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].0, rt.id);
    assert_eq!(sent[0].1.run_id, run_id);
    assert_eq!(sent[0].1.provider, "mcode");
    drop(sent);

    let run = team.store().get_run(run_id).unwrap().unwrap();
    assert_eq!(run.runtime_id, Some(rt.id));
    assert_eq!(run.issue_id, issue.id);
    assert_eq!(
        team.store().get_agent(agent.id).unwrap().unwrap().status,
        teamai_core::agent::AgentStatus::Busy
    );
    assert_eq!(
        team.state_of_category(teamai_core::workflow::StateCategory::InProgress)
            .unwrap(),
        team.issue(issue.id).unwrap().state_id
    );
    // 清理：直接把运行标失败，免得后台测试进程退出时留活跃记录
    let _ = team.fail_pending_run(run_id, "test end");
}

#[test]
fn 远程派发器拒绝时留失败运行并退回排队() {
    let team = fixture("reject");
    let rt = remote_runtime(&team, "离线机");
    let mut agent = Agent::new(team.workspace().id, "远程小码", "mcode");
    agent.runtime_id = Some(rt.id);
    let agent = team.create_agent(agent).unwrap();
    let issue = team.create_issue(NewIssue::new("发不出去")).unwrap();
    team.set_remote_dispatcher(|_, _| false);

    let err = team.dispatch(issue.id, agent.id).unwrap_err();
    assert!(err.to_string().contains("未连接"), "{err}");
    let runs = team.runs(issue.id, 10).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].status, teamai_core::exec::RunStatus::Failed);
    assert_eq!(team.issue(issue.id).unwrap().state_id, team.state_of_category(teamai_core::workflow::StateCategory::Todo).unwrap());
    assert_eq!(
        team.store().get_agent(agent.id).unwrap().unwrap().status,
        teamai_core::agent::AgentStatus::Idle
    );
}

#[test]
fn 智能体绑定不存在的运行时要拒绝() {
    let team = fixture("validate");
    let mut agent = Agent::new(team.workspace().id, "坏", "mcode");
    agent.runtime_id = Some(RuntimeId::new());
    assert!(team.create_agent(agent).is_err());

    let agent = team
        .create_agent(Agent::new(team.workspace().id, "好", "mcode"))
        .unwrap();
    let mut edited = agent;
    edited.runtime_id = Some(RuntimeId::new());
    assert!(team.update_agent(edited).is_err());
}
