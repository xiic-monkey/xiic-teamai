//! 父子任务：设置/清除、子任务查询、成环与自引用校验。

use std::sync::Arc;
use teamai_core::ids::IssueId;
use teamai_service::{NewIssue, Team, TeamConfig};

fn fixture(name: &str) -> Arc<Team> {
    let dir = std::env::temp_dir().join(format!(
        "teamai-parent-{name}-{}-{}",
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
fn 父子任务可挂接列出清除且拒绝成环() {
    let team = fixture("crud");
    let parent = team.create_issue(NewIssue::new("父")).unwrap();
    let child = team.create_issue(NewIssue::new("子")).unwrap();
    let grand = team.create_issue(NewIssue::new("孙")).unwrap();
    assert!(team.issue_children(parent.id).unwrap().is_empty());

    let updated = team.set_parent(child.id, Some(parent.id)).unwrap();
    assert_eq!(updated.parent, Some(parent.id));
    let children = team.issue_children(parent.id).unwrap();
    assert_eq!(children.len(), 1);
    assert_eq!(children[0].id, child.id);

    // 直接通过 NewIssue 建带父任务的子任务也走校验
    let mut new = NewIssue::new("直接子任务");
    new.parent = Some(parent.id);
    let direct = team.create_issue(new).unwrap();
    assert_eq!(direct.parent, Some(parent.id));
    assert_eq!(team.issue_children(parent.id).unwrap().len(), 2);

    // 孙任务挂到子任务下，形成三层
    team.set_parent(grand.id, Some(child.id)).unwrap();
    assert_eq!(team.issue_children(child.id).unwrap()[0].id, grand.id);

    // 自引用、成环、不存在的父任务都拒绝
    assert!(team.set_parent(parent.id, Some(parent.id)).is_err());
    assert!(team.set_parent(parent.id, Some(grand.id)).is_err());
    assert!(team.set_parent(parent.id, Some(IssueId::new())).is_err());
    let mut bad = NewIssue::new("坏父任务");
    bad.parent = Some(IssueId::new());
    assert!(team.create_issue(bad).is_err());

    // 清除父任务
    let cleared = team.set_parent(child.id, None).unwrap();
    assert_eq!(cleared.parent, None);
    assert!(team
        .issue_children(parent.id)
        .unwrap()
        .iter()
        .all(|i| i.id != child.id));
}
