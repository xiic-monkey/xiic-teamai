//! 项目访问白名单：设置、查询、覆盖与校验。

use std::sync::Arc;
use teamai_core::agent::Agent;
use teamai_core::org::Role;
use teamai_core::project::AccessLevel;
use teamai_service::{Team, TeamConfig};

fn fixture(name: &str) -> Arc<Team> {
    let dir = std::env::temp_dir().join(format!(
        "teamai-access-{name}-{}-{}",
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
fn 项目白名单可设置更新移除且只允许人类成员() {
    let team = fixture("crud");
    let project = team.projects().unwrap().into_iter().next().unwrap();
    let wang = team
        .create_member("小王", Some("wang@example.com".into()), Role::Member)
        .unwrap();

    assert!(team.project_access(project.id).unwrap().is_empty());
    let first = team
        .set_project_access(project.id, wang.id, AccessLevel::Read)
        .unwrap();
    assert_eq!(first.level, AccessLevel::Read);
    assert_eq!(
        team.project_access_level(project.id, wang.id).unwrap(),
        Some(AccessLevel::Read)
    );
    let list = team.project_access(project.id).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].member_id, wang.id);
    // 只读级别：可读不可写
    assert!(
        team.member_can_access_project(&wang, project.id, false)
            .unwrap()
    );
    assert!(
        !team.member_can_access_project(&wang, project.id, true)
            .unwrap()
    );

    let updated = team
        .set_project_access(project.id, wang.id, AccessLevel::Write)
        .unwrap();
    assert_eq!(updated.level, AccessLevel::Write);
    assert_eq!(team.project_access(project.id).unwrap().len(), 1);
    assert!(
        team.member_can_access_project(&wang, project.id, true)
            .unwrap()
    );

    team.remove_project_access(project.id, wang.id).unwrap();
    assert!(team.project_access(project.id).unwrap().is_empty());
    assert!(team.remove_project_access(project.id, wang.id).is_err());
    // 清空白名单后按工作区角色兜底
    assert!(
        team.member_can_access_project(&wang, project.id, true)
            .unwrap()
    );
    let viewer = team
        .create_member("访客", Some("viewer@example.com".into()), Role::Viewer)
        .unwrap();
    team.set_project_access(project.id, viewer.id, AccessLevel::Write)
        .unwrap();
    assert!(
        !team.member_can_access_project(&viewer, project.id, true)
            .unwrap(),
        "viewer 即使被项目白名单授予 write，也不能突破工作区角色"
    );

    let agent = team
        .create_agent(Agent::new(team.workspace().id, "小码", "mcode"))
        .unwrap();
    let agent_member = team
        .members()
        .unwrap()
        .into_iter()
        .find(|m| m.agent_id == Some(agent.id))
        .unwrap();
    assert!(
        team.set_project_access(project.id, agent_member.id, AccessLevel::Admin)
            .is_err()
    );
}
