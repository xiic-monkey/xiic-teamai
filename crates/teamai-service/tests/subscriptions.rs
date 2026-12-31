//! 任务订阅、订阅通知与收件箱增强。

use std::sync::Arc;

use teamai_core::collab::{InboxItem, InboxKind};
use teamai_core::issue::IssuePriority;
use teamai_core::org::Role;
use teamai_service::{NewIssue, ServiceError, Team, TeamConfig};

fn fixture(name: &str) -> Arc<Team> {
    let dir = std::env::temp_dir().join(format!(
        "teamai-subscriptions-{name}-{}-{}",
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

fn count_kind(items: &[InboxItem], kind: InboxKind) -> usize {
    items.iter().filter(|item| item.kind == kind).count()
}

#[test]
fn 创建指派与评论会自动订阅并可手动退订() {
    let team = fixture("auto");
    let owner = team.me();
    let alice = team
        .create_member("alice", Some("alice@example.com".into()), Role::Member)
        .unwrap();
    let bob = team
        .create_member("bob", Some("bob@example.com".into()), Role::Member)
        .unwrap();

    let mut new = NewIssue::new("无负责人任务");
    new.assignee = Some(alice.id);
    let issue = team.create_issue(new).unwrap();
    assert!(team.is_issue_subscribed(&owner, issue.id).unwrap());
    assert!(team.is_issue_subscribed(&alice, issue.id).unwrap());
    assert!(!team.is_issue_subscribed(&bob, issue.id).unwrap());
    let names: Vec<String> = team
        .issue_subscribers(issue.id)
        .unwrap()
        .into_iter()
        .map(|member| member.name)
        .collect();
    assert_eq!(names, vec![owner.name.clone(), alice.name.clone()]);

    // 幂等订阅，不会重复插入。
    assert!(team.subscribe_issue(&alice, issue.id).unwrap());
    assert_eq!(team.issue_subscribers(issue.id).unwrap().len(), 2);

    // 指派新负责人会顺带关注，即使之前没有显式订阅。
    team.assign(issue.id, Some(bob.id)).unwrap();
    assert!(team.is_issue_subscribed(&bob, issue.id).unwrap());

    // 评论者自动订阅。
    team.comment(issue.id, "我先看一下").unwrap();
    assert!(team.is_issue_subscribed(&owner, issue.id).unwrap());

    assert!(!team.unsubscribe_issue(&alice, issue.id).unwrap());
    assert!(!team.is_issue_subscribed(&alice, issue.id).unwrap());
    assert!(!team.unsubscribe_issue(&alice, issue.id).unwrap());
    assert_eq!(team.issue_subscribers(issue.id).unwrap().len(), 2);
}

#[test]
fn 订阅者收到评论状态与字段通知且不重复() {
    let team = fixture("notify");
    let owner = team.me();
    let alice = team
        .create_member("alice", Some("alice@example.com".into()), Role::Member)
        .unwrap();
    let issue = team.create_issue(NewIssue::new("关注我")).unwrap();
    team.subscribe_issue(&alice, issue.id).unwrap();

    team.comment(issue.id, "第一条进展").unwrap();
    let items = team.inbox_for(&alice, false, 100).unwrap();
    assert_eq!(count_kind(&items, InboxKind::Subscribed), 1);
    let item = items
        .iter()
        .find(|item| item.kind == InboxKind::Subscribed)
        .unwrap();
    assert_eq!(item.issue_id, Some(issue.id));
    assert!(item.title.contains("评论了"));

    // 被 @ 的人只收一条提及通知，不再重复收订阅通知。
    team.comment(issue.id, "@alice 请确认").unwrap();
    let items = team.inbox_for(&alice, false, 100).unwrap();
    assert_eq!(count_kind(&items, InboxKind::Mentioned), 1);
    assert_eq!(count_kind(&items, InboxKind::Subscribed), 1);

    team.set_priority(issue.id, IssuePriority::High).unwrap();
    let items = team.inbox_for(&alice, false, 100).unwrap();
    assert_eq!(count_kind(&items, InboxKind::Subscribed), 2);

    team.move_issue_to(issue.id, teamai_core::workflow::StateCategory::Done)
        .unwrap();
    let items = team.inbox_for(&alice, false, 100).unwrap();
    assert_eq!(count_kind(&items, InboxKind::Subscribed), 3);
    assert!(
        items
            .iter()
            .any(|item| item.kind == InboxKind::Subscribed && item.title.contains("状态"))
    );

    // 动作发起者自己不收订阅通知。
    let owner_items = team.inbox_for(&owner, false, 100).unwrap();
    assert_eq!(count_kind(&owner_items, InboxKind::Subscribed), 0);
}

#[test]
fn 收件箱可按本人标记未读删除与清理已读() {
    let team = fixture("inbox");
    let owner = team.me();
    let alice = team
        .create_member("alice", Some("alice@example.com".into()), Role::Member)
        .unwrap();

    let first = InboxItem::new(
        team.workspace().id,
        alice.id,
        InboxKind::Subscribed,
        "订阅任务有更新",
    );
    let second = InboxItem::new(
        team.workspace().id,
        alice.id,
        InboxKind::Assigned,
        "派给你的任务",
    );
    team.store().insert_inbox(&first).unwrap();
    team.store().insert_inbox(&second).unwrap();
    assert_eq!(team.inbox_for(&alice, true, 100).unwrap().len(), 2);

    team.mark_inbox_read_for(&alice, first.id).unwrap();
    assert_eq!(team.unread_count_for(&alice).unwrap(), 1);
    assert!(matches!(
        team.mark_inbox_unread_for(&owner, first.id),
        Err(ServiceError::Forbidden(_))
    ));
    team.mark_inbox_unread_for(&alice, first.id).unwrap();
    assert_eq!(team.unread_count_for(&alice).unwrap(), 2);

    team.mark_inbox_read_for(&alice, first.id).unwrap();
    team.mark_inbox_read_for(&alice, second.id).unwrap();
    let leftover = InboxItem::new(
        team.workspace().id,
        alice.id,
        InboxKind::Mentioned,
        "还有未读",
    );
    team.store().insert_inbox(&leftover).unwrap();
    assert_eq!(team.clear_read_inbox_for(&alice).unwrap(), 2);
    let items = team.inbox_for(&alice, false, 100).unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].id, leftover.id);

    team.delete_inbox_for(&alice, leftover.id).unwrap();
    assert!(team.inbox_for(&alice, false, 100).unwrap().is_empty());
    assert!(matches!(
        team.delete_inbox_for(&owner, leftover.id),
        Err(ServiceError::NotFound { .. })
    ));
}
