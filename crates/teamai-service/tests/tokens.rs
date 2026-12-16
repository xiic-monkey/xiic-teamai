//! 成员访问令牌：签发、哈希存储、认证与撤销。

use std::sync::Arc;
use teamai_core::agent::Agent;
use teamai_core::org::Role;
use teamai_service::{Team, TeamConfig};

fn fixture(name: &str) -> Arc<Team> {
    let dir = std::env::temp_dir().join(format!(
        "teamai-token-{name}-{}-{}",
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
fn 令牌明文只返回一次且库里只存哈希() {
    let team = fixture("issue");
    let wang = team
        .create_member("小王", Some("wang@example.com".into()), Role::Admin)
        .unwrap();
    let (info, raw) = team.create_member_token(wang.id, "个人 CLI").unwrap();
    assert!(raw.starts_with("tmt_"));
    assert_eq!(info.member_id, wang.id);
    assert_eq!(info.name, "个人 CLI");
    assert_eq!(info.token_hash.len(), 64, "SHA-256 十六进制");
    assert_ne!(info.token_hash, raw);
    let json = serde_json::to_value(&info).unwrap();
    assert!(
        json.get("token_hash").is_none(),
        "接口返回不应包含令牌哈希：{json}"
    );

    let listed = team.member_tokens().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, info.id);

    let authed = team.authenticate_token(&raw).unwrap().unwrap();
    assert_eq!(authed.id, wang.id);
    assert_eq!(authed.role, Role::Admin);
    assert!(
        team.authenticate_token("tmt_wrong").unwrap().is_none(),
        "错误令牌应当认证失败"
    );
    assert!(team.authenticate_token("   ").unwrap().is_none());
    assert!(
        team.member_tokens().unwrap()[0].last_used_at.is_some(),
        "认证成功要记录最近使用时间"
    );

    team.revoke_member_token(info.id).unwrap();
    assert!(team.member_tokens().unwrap().is_empty());
    assert!(team.authenticate_token(&raw).unwrap().is_none());
    assert!(team.revoke_member_token(info.id).is_err());
}

#[test]
fn 智能体不能拿令牌且空名字被拒绝() {
    let team = fixture("reject");
    let me = team.me().id;
    assert!(team.create_member_token(me, "  ").is_err());
    let agent = team
        .create_agent(Agent::new(team.workspace().id, "小码", "mcode"))
        .unwrap();
    let agent_member = team
        .members()
        .unwrap()
        .into_iter()
        .find(|m| m.agent_id == Some(agent.id))
        .unwrap();
    assert!(team.create_member_token(agent_member.id, "agent").is_err());
}
