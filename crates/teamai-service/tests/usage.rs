//! 用量分析：按智能体与按任务聚合。

use std::sync::Arc;
use teamai_core::agent::Agent;
use teamai_core::exec::Run;
use teamai_core::usage::Usage;
use teamai_service::{NewIssue, Team, TeamConfig};

fn fixture(name: &str) -> Arc<Team> {
    let dir = std::env::temp_dir().join(format!(
        "teamai-usage-{name}-{}-{}",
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

fn record(team: &Team, issue: teamai_core::ids::IssueId, agent: teamai_core::ids::AgentId, input: i64, output: i64, cost: i64) {
    let ws = team.workspace().id;
    let mut run = Run::new(ws, issue, agent);
    run.usage = Usage {
        input_tokens: input,
        output_tokens: output,
        cost_ticks: cost,
        ..Default::default()
    };
    team.store().insert_run(&run).unwrap();
}

#[test]
fn 按智能体与按任务聚合用量() {
    let team = fixture("agg");
    let ws = team.workspace().id;
    let a = team
        .create_agent(Agent::new(ws, "甲", "mcode"))
        .unwrap();
    let b = team
        .create_agent(Agent::new(ws, "乙", "codex"))
        .unwrap();
    let issue1 = team.create_issue(NewIssue::new("第一件")).unwrap();
    let issue2 = team.create_issue(NewIssue::new("第二件")).unwrap();

    record(&team, issue1.id, a.id, 10, 5, 100);
    record(&team, issue1.id, a.id, 4, 1, 20);
    record(&team, issue2.id, b.id, 7, 3, 30);

    let by_agent = team.usage_by_agent().unwrap();
    assert_eq!(by_agent.len(), 2);
    assert_eq!(by_agent[0].name, "甲");
    assert_eq!(by_agent[0].usage.input_tokens, 14);
    assert_eq!(by_agent[0].usage.output_tokens, 6);
    assert_eq!(by_agent[0].usage.cost_ticks, 120);
    assert_eq!(by_agent[0].usage.total_tokens(), 20);
    assert_eq!(by_agent[1].name, "乙");
    assert_eq!(by_agent[1].usage.total_tokens(), 10);

    let by_issue = team.usage_by_issue(10).unwrap();
    assert_eq!(by_issue.len(), 2);
    assert_eq!(by_issue[0].issue_id, issue1.id);
    assert_eq!(by_issue[0].usage.total_tokens(), 20);
    assert_eq!(by_issue[1].issue_id, issue2.id);
    assert_eq!(by_issue[1].usage.total_tokens(), 10);
    assert_eq!(team.usage_by_issue(1).unwrap().len(), 1);

    assert_eq!(team.issue_usage(issue1.id).unwrap().total_tokens(), 20);
    assert_eq!(team.issue_usage(issue2.id).unwrap().cost_ticks, 30);
    assert!(team.issue_usage(teamai_core::ids::IssueId::new()).is_err());
    assert_eq!(team.usage_total().unwrap().total_tokens(), 30);
}

#[test]
fn 没有运行的智能体也列出且用量为零() {
    let team = fixture("empty");
    let agent = team
        .create_agent(Agent::new(team.workspace().id, "闲置", "mcode"))
        .unwrap();
    let rows = team.usage_by_agent().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].agent_id, agent.id);
    assert_eq!(rows[0].usage.total_tokens(), 0);
    assert!(team.usage_by_issue(10).unwrap().is_empty());
}
