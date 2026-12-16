//! 审计事件查询：工作区事件流与单任务事件流。

use std::sync::Arc;
use teamai_core::event::EventKind;
use teamai_core::ids::IssueId;
use teamai_service::{NewIssue, Team, TeamConfig};

fn fixture(name: &str) -> Arc<Team> {
    let dir = std::env::temp_dir().join(format!(
        "teamai-audit-{name}-{}-{}",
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
fn 最近事件与任务事件流按预期筛选() {
    let team = fixture("list");
    let a = team.create_issue(NewIssue::new("任务甲")).unwrap();
    let b = team.create_issue(NewIssue::new("任务乙")).unwrap();

    let events = team.recent_events(100).unwrap();
    assert!(events.iter().any(|e| matches!(
        e.kind,
        EventKind::IssueCreated { issue, .. } if issue == a.id
    )));
    assert!(events.iter().any(|e| matches!(
        e.kind,
        EventKind::IssueCreated { issue, .. } if issue == b.id
    )));
    assert!(events.windows(2).all(|w| w[0].seq <= w[1].seq));
    assert_eq!(team.recent_events(1).unwrap().len(), 1);

    let a_events = team.issue_events(a.id, 50).unwrap();
    assert!(!a_events.is_empty());
    assert!(a_events.iter().all(|e| e.issue_id == Some(a.id)));
    assert!(team.issue_events(IssueId::new(), 10).is_err());
}
