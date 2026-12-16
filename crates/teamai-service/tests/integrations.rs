//! 集成、聊天渠道与 PR 回链的服务层测试。

use std::sync::Arc;
use teamai_core::integration::{
    Channel, ChannelKind, Integration, IntegrationKind, PullRequest, PullRequestStatus,
};
use teamai_service::{NewIssue, Team, TeamConfig};

fn fixture(name: &str) -> Arc<Team> {
    let dir = std::env::temp_dir().join(format!(
        "teamai-integrations-{name}-{}-{}",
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
fn 集成与渠道能增改删并校验() {
    let team = fixture("crud");
    let ws = team.workspace().id;

    let mut it = Integration::new(ws, IntegrationKind::GitHub, " GitHub 企业 ");
    it.base_url = Some(" https://git.example.com ".into());
    it.config = serde_json::json!({"org": "teamai"});
    let it = team.create_integration(it).unwrap();
    assert_eq!(it.name, "GitHub 企业");
    assert_eq!(it.base_url.as_deref(), Some("https://git.example.com"));
    assert_eq!(team.integration(it.id).unwrap().id, it.id);

    assert!(
        team.create_integration(Integration::new(ws, IntegrationKind::GitLab, "  "))
            .is_err()
    );
    let mut bad = Integration::new(ws, IntegrationKind::Gitea, "坏配置");
    bad.config = serde_json::json!([1, 2]);
    assert!(team.create_integration(bad).is_err(), "config 非对象要拒绝");

    let mut edited = it.clone();
    edited.name = "GitHub 改".into();
    edited.kind = IntegrationKind::GitLab;
    edited.base_url = Some("   ".into());
    edited.enabled = false;
    let edited = team.update_integration(edited).unwrap();
    assert_eq!(edited.name, "GitHub 改");
    assert_eq!(edited.kind, IntegrationKind::GitLab);
    assert_eq!(edited.base_url, None);
    assert!(!edited.enabled);
    assert_eq!(team.integrations().unwrap().len(), 1);

    team.delete_integration(it.id).unwrap();
    assert!(team.integrations().unwrap().is_empty());
    assert!(team.delete_integration(it.id).is_err());

    // 渠道
    let mut ch = Channel::new(ws, ChannelKind::Slack, " 研发群 ");
    ch.room = Some(" #dev ".into());
    ch.config = serde_json::json!({"mode": "notify"});
    let ch = team.create_channel(ch).unwrap();
    assert_eq!(ch.name, "研发群");
    assert_eq!(ch.room.as_deref(), Some("#dev"));
    assert!(!ch.enabled, "渠道默认不启用");
    assert_eq!(team.channel(ch.id).unwrap().id, ch.id);

    assert!(
        team.create_channel(Channel::new(ws, ChannelKind::Feishu, " "))
            .is_err()
    );
    let mut bad = Channel::new(ws, ChannelKind::Telegram, "坏");
    bad.config = serde_json::json!("oops");
    assert!(team.create_channel(bad).is_err());

    let mut edited = ch.clone();
    edited.name = "前端群".into();
    edited.room = Some("  ".into());
    edited.enabled = true;
    let edited = team.update_channel(edited).unwrap();
    assert_eq!(edited.name, "前端群");
    assert_eq!(edited.room, None);
    assert!(edited.enabled);
    assert_eq!(team.channels().unwrap().len(), 1);

    team.delete_channel(ch.id).unwrap();
    assert!(team.channels().unwrap().is_empty());
    assert!(team.delete_channel(ch.id).is_err());
}

#[test]
fn pr回链能关联查询改状态并解绑() {
    let team = fixture("pr");
    let ws = team.workspace().id;
    let issue = team.create_issue(NewIssue::new("任务")).unwrap();
    let other = team.create_issue(NewIssue::new("别的任务")).unwrap();
    let it = team
        .create_integration(Integration::new(ws, IntegrationKind::GitHub, "GitHub"))
        .unwrap();

    let mut pr = PullRequest::new(issue.id, " github ", 12, " https://github.com/a/b/pull/12 ");
    pr.integration_id = Some(it.id);
    pr.head = Some(" feat/pr ".into());
    pr.base = Some(" main ".into());
    let pr = team.link_pull_request(pr).unwrap();
    assert_eq!(pr.provider, "github");
    assert_eq!(pr.url, "https://github.com/a/b/pull/12");
    assert_eq!(pr.head.as_deref(), Some("feat/pr"));
    assert_eq!(pr.status, PullRequestStatus::Open);
    assert_eq!(team.pull_requests(issue.id).unwrap().len(), 1);

    let mut bad = PullRequest::new(issue.id, "github", 0, "https://x");
    assert!(team.link_pull_request(bad.clone()).is_err(), "编号要为正");
    bad = PullRequest::new(issue.id, "  ", 1, "https://x");
    assert!(team.link_pull_request(bad).is_err(), "provider 不能空");
    let bad_url = PullRequest::new(issue.id, "github", 1, "  ");
    assert!(team.link_pull_request(bad_url).is_err());
    let mut bad_it = PullRequest::new(issue.id, "github", 1, "https://x");
    bad_it.integration_id = Some(teamai_core::ids::IntegrationId::new());
    assert!(team.link_pull_request(bad_it).is_err(), "不存在的集成要拒绝");

    let merged = team
        .update_pull_request_status(issue.id, pr.id, PullRequestStatus::Merged)
        .unwrap();
    assert_eq!(merged.status, PullRequestStatus::Merged);
    assert_eq!(
        team.pull_request(issue.id, pr.id).unwrap().status,
        PullRequestStatus::Merged
    );
    assert!(
        team.update_pull_request_status(other.id, pr.id, PullRequestStatus::Closed)
            .is_err(),
        "不能通过别的任务改 PR"
    );
    assert!(team.unlink_pull_request(other.id, pr.id).is_err());
    team.unlink_pull_request(issue.id, pr.id).unwrap();
    assert!(team.pull_requests(issue.id).unwrap().is_empty());
    assert!(team.unlink_pull_request(issue.id, pr.id).is_err());
    assert!(team.pull_requests(teamai_core::ids::IssueId::new()).is_err());
}
