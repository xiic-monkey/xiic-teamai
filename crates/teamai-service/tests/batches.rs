//! 批量编辑与撤销：字段落库、事务、乐观冲突、权限和标签增减。

use std::sync::Arc;

use teamai_core::issue::ActivityKind;
use teamai_core::ids::IssueId;
use teamai_core::issue::IssuePriority;
use teamai_core::org::{Role, Squad};
use teamai_core::project::Project;
use teamai_core::workflow::StateCategory;
use teamai_service::{BatchIssuePatch, NewIssue, ServiceError, Team, TeamConfig};

fn fixture(name: &str) -> Arc<Team> {
    let dir = std::env::temp_dir().join(format!(
        "teamai-batches-{name}-{}-{}",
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
fn 批量编辑落库并可完整撤销() {
    let team = fixture("roundtrip");
    let owner = team.me();
    let alice = team
        .create_member(
            "alice",
            Some("alice@example.com".into()),
            Role::Member,
        )
        .unwrap();

    let project = team
        .create_project(Project::new(team.workspace().id, "项目甲", "BAT"))
        .unwrap();
    let target_project = team
        .create_project(Project::new(team.workspace().id, "项目乙", "BAT2"))
        .unwrap();
    let _seed = team
        .create_issue(NewIssue::new("目标项目已有任务").project(target_project.id))
        .unwrap();
    let label = team.create_label("紧急", "#ff0000").unwrap();
    let mut squad = Squad::new(team.workspace().id, "后端组");
    squad.leader_id = Some(alice.id);
    let squad = team.create_squad(squad).unwrap();

    let first = team
        .create_issue(NewIssue::new("任务一").project(project.id))
        .unwrap();
    let mut second_new = NewIssue::new("任务二");
    second_new.priority = IssuePriority::Low;
    second_new.assignee = Some(alice.id);
    second_new.stage = Some(1);
    second_new.labels.push(label.id);
    let second = team.create_issue(second_new).unwrap();

    let before_first = team.issue(first.id).unwrap();
    let before_second = team.issue(second.id).unwrap();
    let patch = BatchIssuePatch {
        state_id: Some(team.state_of_category(StateCategory::Done).unwrap()),
        priority: Some(IssuePriority::High),
        assignee: Some(Some(alice.id)),
        project_id: Some(Some(target_project.id)),
        squad_id: Some(Some(squad.id)),
        stage: Some(Some(2)),
        add_labels: vec![label.id],
        remove_labels: Vec::new(),
    };
    let batch = team
        .batch_update_issues(&owner, &[first.id, second.id], &patch)
        .unwrap();
    assert_eq!(batch.issue_count, 2);
    assert!(batch.summary.contains("状态"));
    assert!(batch.summary.contains("项目"));
    assert!(batch.undone_at.is_none());
    assert_eq!(batch.actor_id, owner.id);

    for issue in [team.issue(first.id).unwrap(), team.issue(second.id).unwrap()] {
        assert_eq!(
            team.state(issue.state_id).unwrap().category,
            StateCategory::Done
        );
        assert_eq!(issue.priority, IssuePriority::High);
        assert_eq!(issue.assignee, Some(alice.id));
        assert_eq!(issue.project_id, Some(target_project.id));
        assert_eq!(issue.squad_id, Some(squad.id));
        assert_eq!(issue.stage, Some(2));
        assert!(issue.labels.contains(&label.id));
    }
    assert_ne!(
        team.issue(first.id).unwrap().number,
        before_first.number,
        "换项目后应重新编号"
    );
    assert_eq!(team.issue(first.id).unwrap().number, 2);
    assert_eq!(team.issue(second.id).unwrap().number, 3);

    let activities = team.store().list_activities(first.id, 20).unwrap();
    assert!(activities.iter().any(|activity| matches!(
        activity.kind,
        ActivityKind::BatchEdited { .. }
    )));
    assert_eq!(
        team.latest_issue_batch(&owner).unwrap().map(|b| b.id),
        Some(batch.id)
    );
    assert_eq!(team.issue_batches(&owner, 10).unwrap().len(), 1);

    let undone = team.undo_issue_batch(&owner, batch.id).unwrap();
    assert!(undone.undone_at.is_some());
    assert_eq!(undone.undone_by, Some(owner.id));
    let restored_first = team.issue(first.id).unwrap();
    let restored_second = team.issue(second.id).unwrap();
    assert_eq!(restored_first.state_id, before_first.state_id);
    assert_eq!(restored_first.priority, before_first.priority);
    assert_eq!(restored_first.assignee, before_first.assignee);
    assert_eq!(restored_first.project_id, before_first.project_id);
    assert_eq!(restored_first.number, before_first.number);
    assert_eq!(restored_first.squad_id, before_first.squad_id);
    assert_eq!(restored_first.stage, before_first.stage);
    assert_eq!(restored_first.labels, before_first.labels);
    assert_eq!(restored_second.state_id, before_second.state_id);
    assert_eq!(restored_second.priority, before_second.priority);
    assert_eq!(restored_second.assignee, before_second.assignee);
    assert_eq!(restored_second.project_id, before_second.project_id);
    assert_eq!(restored_second.squad_id, before_second.squad_id);
    assert_eq!(restored_second.stage, before_second.stage);
    assert_eq!(restored_second.labels, before_second.labels);

    let activities = team.store().list_activities(first.id, 20).unwrap();
    assert!(activities.iter().any(|activity| matches!(
        activity.kind,
        ActivityKind::BatchUndone { .. }
    )));
    assert!(team.latest_issue_batch(&owner).unwrap().is_none());
    assert!(matches!(
        team.undo_issue_batch(&owner, batch.id),
        Err(ServiceError::Conflict(_))
    ));
}

#[test]
fn 批量编辑标签增减与校验() {
    let team = fixture("labels");
    let owner = team.me();
    let label = team.create_label("紧急", "#ff0000").unwrap();
    let first = team.create_issue(NewIssue::new("带标签一")).unwrap();
    let second = team.create_issue(NewIssue::new("带标签二")).unwrap();
    team.add_label(first.id, label.id).unwrap();
    team.add_label(second.id, label.id).unwrap();

    let removed = team
        .batch_update_issues(
            &owner,
            &[first.id, second.id],
            &BatchIssuePatch {
                remove_labels: vec![label.id],
                ..Default::default()
            },
        )
        .unwrap();
    assert!(team.issue(first.id).unwrap().labels.is_empty());
    assert!(team.issue(second.id).unwrap().labels.is_empty());
    team.undo_issue_batch(&owner, removed.id).unwrap();
    assert_eq!(team.issue(first.id).unwrap().labels, vec![label.id]);
    assert_eq!(team.issue(second.id).unwrap().labels, vec![label.id]);

    let extra_label = team.create_label("新增", "#00ff00").unwrap();
    let added = team
        .batch_update_issues(
            &owner,
            &[first.id],
            &BatchIssuePatch {
                add_labels: vec![extra_label.id],
                ..Default::default()
            },
        )
        .unwrap();
    assert!(team.issue(first.id).unwrap().labels.contains(&extra_label.id));
    team.undo_issue_batch(&owner, added.id).unwrap();
    assert_eq!(team.issue(first.id).unwrap().labels, vec![label.id]);

    let in_review = team.state_of_category(StateCategory::InReview).unwrap();
    let invalid = team.batch_update_issues(
        &owner,
        &[first.id],
        &BatchIssuePatch {
            state_id: Some(in_review),
            ..Default::default()
        },
    );
    assert!(
        matches!(invalid, Err(ServiceError::Core(_))),
        "Todo 直接到 InReview 应被状态机拒绝"
    );
    assert_eq!(
        team.state(team.issue(first.id).unwrap().state_id)
            .unwrap()
            .category,
        StateCategory::Todo
    );

    let too_many: Vec<IssueId> = (0..101).map(|_| IssueId::new()).collect();
    assert!(matches!(
        team.batch_update_issues(
            &owner,
            &too_many,
            &BatchIssuePatch {
                priority: Some(IssuePriority::High),
                ..Default::default()
            },
        ),
        Err(ServiceError::Invalid(_))
    ));
    assert!(matches!(
        team.batch_update_issues(&owner, &[first.id], &BatchIssuePatch::default()),
        Err(ServiceError::Invalid(_))
    ));
}

#[test]
fn 撤销冲突与权限() {
    let team = fixture("conflict");
    let alice = team
        .create_member("alice", Some("alice@example.com".into()), Role::Member)
        .unwrap();
    let bob = team
        .create_member("bob", Some("bob@example.com".into()), Role::Member)
        .unwrap();
    let viewer = team
        .create_member(
            "viewer",
            Some("viewer@example.com".into()),
            Role::Viewer,
        )
        .unwrap();
    let issue = team.create_issue(NewIssue::new("会冲突的任务")).unwrap();

    assert!(matches!(
        team.batch_update_issues(
            &viewer,
            &[issue.id],
            &BatchIssuePatch {
                priority: Some(IssuePriority::High),
                ..Default::default()
            },
        ),
        Err(ServiceError::Forbidden(_))
    ));

    let batch = team
        .batch_update_issues(
            &alice,
            &[issue.id],
            &BatchIssuePatch {
                priority: Some(IssuePriority::High),
                ..Default::default()
            },
        )
        .unwrap();
    assert!(matches!(
        team.undo_issue_batch(&bob, batch.id),
        Err(ServiceError::Forbidden(_))
    ));

    team.set_priority(issue.id, IssuePriority::Low).unwrap();
    assert!(matches!(
        team.undo_issue_batch(&alice, batch.id),
        Err(ServiceError::Conflict(_))
    ));
    assert_eq!(team.issue(issue.id).unwrap().priority, IssuePriority::Low);
    assert!(
        team.latest_issue_batch(&alice).unwrap().is_some(),
        "冲突未撤销时批次应仍可再次查看"
    );
}
