//! 成员可运行智能体范围：白名单、兜底与校验。

use std::sync::Arc;
use teamai_core::agent::Agent;
use teamai_core::org::Role;
use teamai_service::{Team, TeamConfig};

fn fixture(name: &str) -> Arc<Team> {
    let dir = std::env::temp_dir().join(format!(
        "teamai-agent-access-{name}-{}-{}",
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

#[test]
fn 智能体访问范围可配置并限制非管理员() {
    let team = fixture("scope");
    let wang = team
        .create_member("小王", Some("wang@example.com".into()), Role::Member)
        .unwrap();
    let a = team
        .create_agent(Agent::new(team.workspace().id, "小码", "mcode"))
        .unwrap();
    let b = team
        .create_agent(Agent::new(team.workspace().id, "小测", "mcode"))
        .unwrap();

    assert!(team.member_agent_access(wang.id).unwrap().is_empty());
    // 未配置时按角色兜底：两个都能跑
    assert!(team.member_can_run_agent(&wang, a.id).unwrap());
    assert!(team.member_can_run_agent(&wang, b.id).unwrap());

    team.set_agent_access(wang.id, a.id).unwrap();
    let list = team.member_agent_access(wang.id).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].agent_id, a.id);
    assert!(team.member_can_run_agent(&wang, a.id).unwrap());
    assert!(!team.member_can_run_agent(&wang, b.id).unwrap());

    // owner/admin 不受白名单限制
    let me = team.me().clone();
    assert!(team.member_can_run_agent(&me, b.id).unwrap());

    // 智能体成员不能作为被授权对象
    let agent_member = team
        .members()
        .unwrap()
        .into_iter()
        .find(|m| m.agent_id == Some(a.id))
        .unwrap();
    assert!(team.member_agent_access(agent_member.id).is_err());
    assert!(team.set_agent_access(agent_member.id, b.id).is_err());

    team.remove_agent_access(wang.id, a.id).unwrap();
    assert!(team.remove_agent_access(wang.id, a.id).is_err());
    assert!(team.member_can_run_agent(&wang, b.id).unwrap());
}
