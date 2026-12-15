//! 租约机制端到端验证：自动认领 + 心跳超时回收。

use std::sync::Arc;
use std::time::Duration;
use teamai_core::agent::{Agent, AgentStatus};
use teamai_core::exec::{Run, RunStatus};
use teamai_core::ids::MemberId;
use teamai_core::org::Squad;
use teamai_core::workflow::StateCategory;
use teamai_service::{NewIssue, Team, TeamConfig};

fn fixture(name: &str) -> Arc<Team> {
    let dir = std::env::temp_dir().join(format!(
        "teamai-lease-{name}-{}-{}",
        std::process::id(),
        teamai_core::time::now_ms()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    Team::bootstrap(
        dir.join("t.db"),
        TeamConfig {
            repo: dir.clone(),
            worktree_root: dir.join("worktrees"),
            // 拉长退避：这些测试只关心有没有认领/回收，不该被异步重试干扰
            retry_base_backoff: Duration::from_secs(60),
            ..Default::default()
        },
    )
    .unwrap()
}

/// 建一个 agent，返回 (agent, 对应的 agent 成员 id)。
fn agent_with_member(team: &Arc<Team>, name: &str) -> (Agent, MemberId) {
    let agent = team
        .create_agent(Agent::new(
            team.workspace().id,
            name,
            "no-such-provider-lease-test",
        ))
        .unwrap();
    let member = team
        .members()
        .unwrap()
        .into_iter()
        .find(|m| m.agent_id == Some(agent.id))
        .unwrap();
    (agent, member.id)
}

#[tokio::test]
async fn 排队中指派给agent的任务被自动认领() {
    let team = fixture("claim");
    let (agent, member_id) = agent_with_member(&team, "小码");
    let issue = team
        .create_issue(NewIssue::new("自动认领测试").assignee(member_id))
        .unwrap();

    assert!(matches!(
        team.state(issue.state_id).unwrap().category,
        StateCategory::Todo
    ));

    let claimed = team.claim_ready_issues();

    assert_eq!(claimed, 1, "指派给 agent 的排队任务应被认领");
    let runs = team.runs(issue.id, 10).unwrap();
    assert_eq!(runs.len(), 1, "认领即派活，应建一条运行");
    assert_eq!(runs[0].agent_id, agent.id);
    assert_eq!(
        team.state(team.issue(issue.id).unwrap().state_id).unwrap().category,
        StateCategory::InProgress,
        "认领后任务应进入执行中"
    );

    // 再扫一次不应重复认领（已有活跃运行）
    assert_eq!(team.claim_ready_issues(), 0);
    assert_eq!(team.runs(issue.id, 10).unwrap().len(), 1);
}

#[tokio::test]
async fn 建完任务立刻认领不等调度器() {
    let team = fixture("claim-now");
    let (agent, member_id) = agent_with_member(&team, "小码");
    let issue = team
        .create_issue(NewIssue::new("立刻认领").assignee(member_id))
        .unwrap();

    assert!(team.claim_issue(issue.id), "排队中指派给 agent 应立刻派出");
    let runs = team.runs(issue.id, 10).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].agent_id, agent.id);
    // 已有活跃运行，再调不重复派
    assert!(!team.claim_issue(issue.id));
    assert_eq!(team.runs(issue.id, 10).unwrap().len(), 1);
}

#[tokio::test]
async fn 调度循环会自动认领待办任务() {
    let team = fixture("scheduler");
    let (_agent, member_id) = agent_with_member(&team, "小码");
    let issue = team
        .create_issue(NewIssue::new("调度循环认领").assignee(member_id))
        .unwrap();

    // 走真正的调度入口，而不是直接调 claim_ready_issues
    team.tick_scheduler();

    assert_eq!(
        team.runs(issue.id, 10).unwrap().len(),
        1,
        "scheduler tick 应触发认领"
    );
}

#[tokio::test]
async fn 指派给人的任务不被agent抢走() {
    let team = fixture("human");
    agent_with_member(&team, "小码");
    // owner 是人
    let human = team.me().id;
    let issue = team
        .create_issue(NewIssue::new("人自己做的活").assignee(human))
        .unwrap();

    assert_eq!(team.claim_ready_issues(), 0, "指派给人的任务 agent 不该碰");
    assert!(team.runs(issue.id, 10).unwrap().is_empty());
}

#[tokio::test]
async fn 挂小队的任务由agent队长接活() {
    let team = fixture("squad-leader-agent");
    let (agent, member_id) = agent_with_member(&team, "队长");
    let mut squad = Squad::new(team.workspace().id, "后端组");
    squad.leader_id = Some(member_id);
    let squad = team.create_squad(squad).unwrap();
    team.add_squad_member(squad.id, member_id).unwrap();
    let issue = team
        .create_issue(NewIssue::new("小队任务").squad(squad.id))
        .unwrap();
    assert_eq!(issue.assignee, Some(member_id), "没指派时负责人应归队长");

    let claimed = team.claim_ready_issues();
    assert_eq!(claimed, 1, "队长是智能体成员的应被自动认领");
    let runs = team.runs(issue.id, 10).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].agent_id, agent.id);
}

#[tokio::test]
async fn 认领时清空负责人的小队任务补交给队长() {
    let team = fixture("squad-leader-reclaim");
    let (agent, member_id) = agent_with_member(&team, "队长");
    let mut squad = Squad::new(team.workspace().id, "后端组");
    squad.leader_id = Some(member_id);
    let squad = team.create_squad(squad).unwrap();
    let issue = team
        .create_issue(NewIssue::new("小队任务").squad(squad.id))
        .unwrap();
    // 模拟负责人被清掉但任务还挂在小队
    team.assign(issue.id, None).unwrap();
    assert!(team.issue(issue.id).unwrap().assignee.is_none());

    let claimed = team.claim_ready_issues();
    assert_eq!(claimed, 1);
    let after = team.issue(issue.id).unwrap();
    assert_eq!(after.assignee, Some(member_id), "认领时补交给队长");
    let runs = team.runs(issue.id, 10).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].agent_id, agent.id);
}

#[tokio::test]
async fn 队长是人的小队任务不自动派() {
    let team = fixture("squad-leader-human");
    agent_with_member(&team, "小码");
    let human = team.me().id;
    let mut squad = Squad::new(team.workspace().id, "人的小队");
    squad.leader_id = Some(human);
    let squad = team.create_squad(squad).unwrap();
    let issue = team
        .create_issue(NewIssue::new("人带的小队任务").squad(squad.id))
        .unwrap();
    assert_eq!(issue.assignee, Some(human));

    let bare = team
        .create_squad(Squad::new(team.workspace().id, "无队长"))
        .unwrap();
    let bare_issue = team
        .create_issue(NewIssue::new("无队长任务").squad(bare.id))
        .unwrap();
    assert!(bare_issue.assignee.is_none());

    assert_eq!(
        team.claim_ready_issues(),
        0,
        "队长是人或没队长都不该自动派"
    );
    assert!(team.runs(issue.id, 10).unwrap().is_empty());
    assert!(team.runs(bare_issue.id, 10).unwrap().is_empty());
}

#[tokio::test]
async fn 心跳超时的运行被回收任务退回排队() {
    let team = fixture("reclaim");
    let (agent, member_id) = agent_with_member(&team, "小码");
    let issue = team
        .create_issue(NewIssue::new("失联测试").assignee(member_id))
        .unwrap();
    team.dispatch(issue.id, agent.id).unwrap();
    team.store().set_agent_status(agent.id, AgentStatus::Busy).unwrap();

    // 造一条心跳停在很久以前的运行（时间由测试控制，不依赖真实等待）
    let stale_at = teamai_core::time::now_ms() - team.lease_ttl().as_millis() as i64 - 1000;
    let mut run = Run::new(team.workspace().id, issue.id, agent.id);
    run.heartbeat_at = Some(stale_at);
    run.transition(RunStatus::Running);
    team.store().insert_run(&run).unwrap();

    // 心跳 task 也在跑，但 ttl 远大于它，这条手工造的运行仍算超时
    let reclaimed = team.reclaim_stale_runs();
    assert!(reclaimed >= 1, "超时运行应被回收");

    let got = team.store().get_run(run.id).unwrap().unwrap();
    assert_eq!(got.status, RunStatus::Failed, "失联运行记为失败");
    assert!(
        got.error.as_deref().unwrap_or("").contains("心跳超时"),
        "失败原因要说清是心跳超时"
    );
    assert_eq!(
        team.state(team.issue(issue.id).unwrap().state_id).unwrap().category,
        StateCategory::Todo,
        "回收后任务退回排队等人认领"
    );
    // agent 仍有 dispatch 起的那条真实运行在跑，所以这里不复位——
    // 除非它也是唯一活跃运行。断言状态由后续真实运行收尾决定，不误清忙碌 agent。
}

#[tokio::test]
async fn 未超时的运行不被回收() {
    let team = fixture("fresh");
    let (agent, member_id) = agent_with_member(&team, "小码");
    let issue = team
        .create_issue(NewIssue::new("活着的任务").assignee(member_id))
        .unwrap();
    team.dispatch(issue.id, agent.id).unwrap();

    let mut run = Run::new(team.workspace().id, issue.id, agent.id);
    run.heartbeat_at = Some(teamai_core::time::now_ms());
    run.transition(RunStatus::Running);
    team.store().insert_run(&run).unwrap();

    assert_eq!(team.reclaim_stale_runs(), 0, "心跳新鲜的运行不该被回收");
    assert_eq!(
        team.store().get_run(run.id).unwrap().unwrap().status,
        RunStatus::Running
    );
}
