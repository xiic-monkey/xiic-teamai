//! 人类成员与邀请链路的服务层测试。

use std::sync::Arc;
use teamai_core::agent::Agent;
use teamai_core::org::{InvitationStatus, Role};
use teamai_service::{Team, TeamConfig};

fn fixture(name: &str) -> Arc<Team> {
    let dir = std::env::temp_dir().join(format!(
        "teamai-members-{name}-{}-{}",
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
fn 成员能直接创建且邮箱归一化并防重() {
    let team = fixture("create");
    assert_eq!(team.members().unwrap().len(), 1, "初始只有内置的「我」");

    let wang = team
        .create_member("小王", Some(" Wang@Example.COM ".into()), Role::Member)
        .unwrap();
    assert_eq!(wang.email.as_deref(), Some("wang@example.com"));
    assert_eq!(wang.role, Role::Member);
    assert_eq!(team.member(wang.id).unwrap().name, "小王");

    assert!(
        team.create_member("另一个", Some("wang@example.com".into()), Role::Member)
            .is_err(),
        "邮箱重复要拒绝"
    );
    assert!(
        team.create_member("  ", None, Role::Member).is_err(),
        "空名字要拒绝"
    );
    assert!(
        team.create_member("坏邮箱", Some("not-an-email".into()), Role::Member)
            .is_err(),
        "坏邮箱要拒绝"
    );
}

#[test]
fn 邀请_接受_撤销全流程() {
    let team = fixture("invite");
    let inv = team.invite(" Li@Example.com ", Role::Admin).unwrap();
    assert_eq!(inv.email, "li@example.com");
    assert_eq!(inv.status, InvitationStatus::Pending);
    assert!(
        team.invite("li@example.com", Role::Member).is_err(),
        "同一邮箱已有待接受邀请要拒绝"
    );
    assert!(team.invite("bad", Role::Member).is_err());

    let li = team.accept_invitation(inv.id, "小李").unwrap();
    assert_eq!(li.email.as_deref(), Some("li@example.com"));
    assert_eq!(li.role, Role::Admin);
    assert_eq!(team.invitation(inv.id).unwrap().status, InvitationStatus::Accepted);
    assert!(
        team.accept_invitation(inv.id, "重复").is_err(),
        "已接受的邀请不能再接受"
    );
    assert!(
        team.invite("li@example.com", Role::Member).is_err(),
        "已是成员的邮箱不应再发邀请"
    );

    let inv2 = team.invite("zhao@example.com", Role::Member).unwrap();
    let revoked = team.revoke_invitation(inv2.id).unwrap();
    assert_eq!(revoked.status, InvitationStatus::Revoked);
    assert_eq!(team.invitation(inv2.id).unwrap().status, InvitationStatus::Revoked);
    assert!(
        team.accept_invitation(inv2.id, "小赵").is_err(),
        "已撤销的邀请不能接受"
    );
    assert!(team.revoke_invitation(inv2.id).is_err());
}

#[test]
fn 成员编辑删除有保护() {
    let team = fixture("guard");
    let wang = team
        .create_member("小王", Some("wang@example.com".into()), Role::Member)
        .unwrap();
    let li = team
        .create_member("小李", None, Role::Viewer)
        .unwrap();
    assert!(
        team.create_member("重邮箱", Some("wang@example.com".into()), Role::Member)
            .is_err()
    );

    let mut edited = wang.clone();
    edited.name = "王工".into();
    edited.role = Role::Admin;
    edited.email = Some("boss@example.com".into());
    let edited = team.update_member(edited).unwrap();
    assert_eq!(edited.name, "王工");
    assert_eq!(edited.role, Role::Admin);

    // 当前登录成员不能在这里改或删
    let me = team.me().clone();
    let mut self_edit = me.clone();
    self_edit.name = "改自己".into();
    assert!(team.update_member(self_edit).is_err());
    assert!(team.delete_member(me.id).is_err());

    // 智能体成员由智能体模块管理
    let agent = team
        .create_agent(Agent::new(team.workspace().id, "小码", "mcode"))
        .unwrap();
    let agent_member = team
        .members()
        .unwrap()
        .into_iter()
        .find(|m| m.agent_id == Some(agent.id))
        .unwrap();
    assert!(team.update_member(agent_member.clone()).is_err());
    assert!(team.delete_member(agent_member.id).is_err());

    team.delete_member(li.id).unwrap();
    assert!(team.member(li.id).is_err());
}
