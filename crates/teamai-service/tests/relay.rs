//! 评论 @agent 接力的端到端验证。
//!
//! 这是 Multica「评论即协议」的核心：评论不是给人看的备注，
//! 写 `@小码` 就等于把球传给小码，让它立刻接手这条任务。

use std::sync::Arc;
use std::time::Duration;
use teamai_core::agent::Agent;
use teamai_service::{NewIssue, Team, TeamConfig};

fn fixture(name: &str) -> Arc<Team> {
    let dir = std::env::temp_dir().join(format!(
        "teamai-relay-{name}-{}-{}",
        std::process::id(),
        teamai_core::time::now_ms()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    Team::bootstrap(
        dir.join("t.db"),
        TeamConfig {
            repo: dir.clone(),
            worktree_root: dir.join("worktrees"),
            // 拉长退避：这些测试只关心「有没有派出去」，不该被异步重试干扰计数
            retry_base_backoff: Duration::from_secs(60),
            ..Default::default()
        },
    )
    .unwrap()
}

fn agent_member(team: &Arc<Team>, name: &str) -> Agent {
    let agent = team
        .create_agent(Agent::new(
            team.workspace().id,
            name,
            "no-such-provider-relay-test",
        ))
        .unwrap();
    // create_agent 会自动建同名 agent 成员，评论里 @名字 因此能匹配到它
    agent
}

#[tokio::test]
async fn 评论_at_智能体立刻派活() {
    let team = fixture("dispatch");
    let agent = agent_member(&team, "小码");
    let issue = team.create_issue(NewIssue::new("接力测试")).unwrap();

    let comment = team.comment(issue.id, "@小码 这个你接手").unwrap();
    let relayed = team.relay_mentions(issue.id, &comment).unwrap();

    assert_eq!(relayed, vec!["小码"], "回执里要说清派给了谁");
    let runs = team.runs(issue.id, 10).unwrap();
    assert_eq!(runs.len(), 1, "评论 @ 后应当真的建了一条运行");
    assert_eq!(runs[0].agent_id, agent.id);
}

#[tokio::test]
async fn 没有_at_不派活() {
    let team = fixture("no-mention");
    agent_member(&team, "小码");
    let issue = team.create_issue(NewIssue::new("只是记录")).unwrap();

    let comment = team.comment(issue.id, "记一笔，不找人").unwrap();
    let relayed = team.relay_mentions(issue.id, &comment).unwrap();

    assert!(relayed.is_empty(), "没 @ 人就不该烧钱");
    assert!(team.runs(issue.id, 10).unwrap().is_empty());
}

#[tokio::test]
async fn 同一个评论重复处理不重复派活() {
    let team = fixture("dedupe");
    agent_member(&team, "小码");
    let issue = team.create_issue(NewIssue::new("去重测试")).unwrap();
    let comment = team.comment(issue.id, "@小码 看一眼").unwrap();

    assert_eq!(team.relay_mentions(issue.id, &comment).unwrap(), vec!["小码"]);
    // 同一条评论可能被 GUI 和 MCP 两个入口各处理一次；第二次必须空手而归
    assert!(team.relay_mentions(issue.id, &comment).unwrap().is_empty());
    assert_eq!(team.runs(issue.id, 10).unwrap().len(), 1);
}

#[tokio::test]
async fn at_待办里的任务也能接力() {
    let team = fixture("backlog");
    agent_member(&team, "小码");
    let issue = team.create_issue(NewIssue::new("还在待办")).unwrap();
    // 建出来默认在排队，这里再推回待办，验证 Backlog 不会卡住接力
    let backlog = team
        .states()
        .unwrap()
        .into_iter()
        .find(|s| s.category == teamai_core::workflow::StateCategory::Backlog)
        .unwrap();
    team.move_issue(issue.id, backlog.id).unwrap();

    let comment = team.comment(issue.id, "@小码 从待办直接接").unwrap();
    let relayed = team.relay_mentions(issue.id, &comment).unwrap();

    assert_eq!(relayed, vec!["小码"]);
    assert_eq!(team.runs(issue.id, 10).unwrap().len(), 1);
}
