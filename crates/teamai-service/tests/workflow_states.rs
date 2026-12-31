//! 状态库与项目工作流。

use std::sync::Arc;

use teamai_core::ids::StateId;
use teamai_core::project::Project;
use teamai_core::workflow::StateCategory;
use teamai_service::{BatchIssuePatch, NewIssue, ServiceError, Team, TeamConfig};

fn fixture(name: &str) -> Arc<Team> {
    let dir = std::env::temp_dir().join(format!(
        "teamai-workflow-{name}-{}-{}",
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
fn 状态新建重名校验颜色并保护删除() {
    let team = fixture("states");
    let defaults = team.states().unwrap();
    let backlog = defaults
        .iter()
        .find(|state| state.category == StateCategory::Backlog)
        .unwrap()
        .clone();
    let in_review = defaults
        .iter()
        .find(|state| state.category == StateCategory::InReview)
        .unwrap()
        .clone();
    let in_progress = defaults
        .iter()
        .find(|state| state.category == StateCategory::InProgress)
        .unwrap()
        .clone();

    let created = team
        .create_workflow_state(" 评审中 ", StateCategory::InReview, None)
        .unwrap();
    assert_eq!(created.name, "评审中");
    assert_eq!(created.category, StateCategory::InReview);
    assert_eq!(created.color, StateCategory::InReview.color());
    assert!(created.position > in_review.position);

    let duplicate = team.create_workflow_state("评审中", StateCategory::Done, None);
    assert!(matches!(duplicate, Err(ServiceError::Invalid(_))));
    let bad_color = team.create_workflow_state("坏颜色", StateCategory::Todo, Some("red"));
    assert!(matches!(bad_color, Err(ServiceError::Invalid(_))));
    let custom_color = team
        .create_workflow_state("检查中", StateCategory::InReview, Some("#12abEF"))
        .unwrap();
    assert_eq!(custom_color.color, "#12abEF");

    // 同一类别至少保留一个状态列。
    let last = team.delete_workflow_state(in_progress.id);
    assert!(matches!(last, Err(ServiceError::Invalid(_))));

    let removed = team.delete_workflow_state(custom_color.id).unwrap();
    assert_eq!(removed.id, custom_color.id);
    assert!(matches!(
        team.delete_workflow_state(custom_color.id),
        Err(ServiceError::NotFound { .. })
    ));

    // 被任务引用的状态列不能删除。
    let blocked = team
        .create_workflow_state("阻塞", StateCategory::Backlog, None)
        .unwrap();
    let mut new = NewIssue::new("占用阻塞状态的任务");
    new.state_id = Some(blocked.id);
    team.create_issue(new).unwrap();
    let referenced = team.delete_workflow_state(blocked.id);
    assert!(matches!(referenced, Err(ServiceError::Conflict(_))));

    // 未被引用的自定义状态可以删除；Backlog 仍保留默认列。
    assert!(team.states().unwrap().iter().any(|state| state.id == backlog.id));
}

#[test]
fn 项目工作流设置顺序校验类别与重置() {
    let team = fixture("project-workflow");
    let defaults = team.states().unwrap();
    let mut base = std::collections::HashMap::new();
    for state in &defaults {
        base.entry(state.category).or_insert(state.id);
    }
    let project = team
        .create_project(Project::new(team.workspace().id, "Alpha", "ALPHA"))
        .unwrap();

    let default_workflow = team.project_workflow_info(project.id).unwrap();
    assert!(!default_workflow.custom);
    assert_eq!(default_workflow.states, defaults);

    let triage = team
        .create_workflow_state("分诊", StateCategory::Todo, None)
        .unwrap();
    let qc = team
        .create_workflow_state("质检", StateCategory::InReview, None)
        .unwrap();
    let ids = vec![
        triage.id,
        base[&StateCategory::Backlog],
        base[&StateCategory::InProgress],
        qc.id,
        base[&StateCategory::Done],
        base[&StateCategory::Cancelled],
    ];
    let workflow = team.set_project_workflow(project.id, &ids).unwrap();
    assert!(workflow.custom);
    assert_eq!(workflow.states.iter().map(|s| s.id).collect::<Vec<_>>(), ids);
    assert_eq!(
        team.state_of_category_for(Some(project.id), StateCategory::Todo)
            .unwrap(),
        triage.id
    );
    assert_eq!(
        team.state_of_category_for(None, StateCategory::Todo).unwrap(),
        base[&StateCategory::Todo]
    );

    // 缺少类别、未知编号与重复编号都拒绝。
    let missing_done = vec![
        triage.id,
        base[&StateCategory::Backlog],
        base[&StateCategory::InProgress],
        qc.id,
        base[&StateCategory::Cancelled],
    ];
    assert!(matches!(
        team.set_project_workflow(project.id, &missing_done),
        Err(ServiceError::Invalid(_))
    ));
    let unknown = vec![
        StateId::new(),
        triage.id,
        base[&StateCategory::Backlog],
        base[&StateCategory::InProgress],
        qc.id,
        base[&StateCategory::Done],
        base[&StateCategory::Cancelled],
    ];
    assert!(matches!(
        team.set_project_workflow(project.id, &unknown),
        Err(ServiceError::NotFound { .. })
    ));
    let duplicate = vec![
        triage.id,
        triage.id,
        base[&StateCategory::Backlog],
        base[&StateCategory::InProgress],
        qc.id,
        base[&StateCategory::Done],
        base[&StateCategory::Cancelled],
    ];
    assert!(matches!(
        team.set_project_workflow(project.id, &duplicate),
        Err(ServiceError::Invalid(_))
    ));

    // 被项目工作流引用的状态列不能删除。
    assert!(matches!(
        team.delete_workflow_state(triage.id),
        Err(ServiceError::Conflict(_))
    ));

    let reset = team.reset_project_workflow(project.id).unwrap();
    assert!(!reset.custom);
    assert!(reset.states.iter().any(|state| state.id == triage.id));
    // 重置后状态列不再被项目引用，可以删除。
    team.delete_workflow_state(triage.id).unwrap();
}

#[test]
fn 项目工作流约束任务创建流转与跨项目迁移() {
    let team = fixture("issue-workflow");
    let defaults = team.states().unwrap();
    let mut base = std::collections::HashMap::new();
    for state in &defaults {
        base.entry(state.category).or_insert(state.id);
    }
    let p1 = team
        .create_project(Project::new(team.workspace().id, "Alpha", "ALPHA"))
        .unwrap();
    let p2 = team
        .create_project(Project::new(team.workspace().id, "Beta", "BETA"))
        .unwrap();
    let p1_todo = team
        .create_workflow_state("Alpha准备", StateCategory::Todo, None)
        .unwrap();
    let p1_doing = team
        .create_workflow_state("Alpha开发", StateCategory::InProgress, None)
        .unwrap();
    let p1_done = team
        .create_workflow_state("Alpha上线", StateCategory::Done, None)
        .unwrap();
    let p2_todo = team
        .create_workflow_state("Beta准备", StateCategory::Todo, None)
        .unwrap();
    let p2_doing = team
        .create_workflow_state("Beta施工", StateCategory::InProgress, None)
        .unwrap();
    team.set_project_workflow(
        p1.id,
        &[
            base[&StateCategory::Backlog],
            p1_todo.id,
            p1_doing.id,
            base[&StateCategory::InReview],
            p1_done.id,
            base[&StateCategory::Cancelled],
        ],
    )
    .unwrap();
    team.set_project_workflow(
        p2.id,
        &[
            base[&StateCategory::Backlog],
            p2_todo.id,
            p2_doing.id,
            base[&StateCategory::InReview],
            base[&StateCategory::Done],
            base[&StateCategory::Cancelled],
        ],
    )
    .unwrap();

    let mut new = NewIssue::new("项目默认状态");
    new.project_id = Some(p1.id);
    let issue = team.create_issue(new).unwrap();
    assert_eq!(issue.state_id, p1_todo.id);

    let mut bad = NewIssue::new("显式状态不在工作流");
    bad.project_id = Some(p1.id);
    bad.state_id = Some(base[&StateCategory::Todo]);
    assert!(matches!(
        team.create_issue(bad),
        Err(ServiceError::Invalid(_))
    ));

    // move_issue 拒绝不在项目工作流里的状态；move_issue_to 用项目里的类别状态。
    assert!(matches!(
        team.move_issue(issue.id, base[&StateCategory::InProgress]),
        Err(ServiceError::Invalid(_))
    ));
    let moved = team.move_issue_to(issue.id, StateCategory::InProgress).unwrap();
    assert_eq!(moved.state_id, p1_doing.id);
    let reviewed = team.move_issue_to(issue.id, StateCategory::InReview).unwrap();
    assert_eq!(reviewed.state_id, base[&StateCategory::InReview]);
    let back = team.move_issue_to(issue.id, StateCategory::InProgress).unwrap();
    assert_eq!(back.state_id, p1_doing.id);

    // 跨项目时任务状态按同类别自动映射到目标项目工作流。
    let migrated = team.set_project(issue.id, Some(p2.id)).unwrap();
    assert_eq!(migrated.project_id, Some(p2.id));
    assert_eq!(migrated.state_id, p2_doing.id);
    assert_eq!(
        team.state(migrated.state_id).unwrap().category,
        StateCategory::InProgress
    );

    // 批量编辑按最终项目校验状态；只改项目时同类别映射。
    let mut new = NewIssue::new("批量工作流任务");
    new.project_id = Some(p1.id);
    let batch_issue = team.create_issue(new).unwrap();
    let owner = team.me();
    assert!(matches!(
        team.batch_update_issues(
            &owner,
            &[batch_issue.id],
            &BatchIssuePatch {
                state_id: Some(base[&StateCategory::InProgress]),
                ..Default::default()
            }
        ),
        Err(ServiceError::Invalid(_))
    ));
    team.batch_update_issues(
        &owner,
        &[batch_issue.id],
        &BatchIssuePatch {
            state_id: Some(p1_doing.id),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(team.issue(batch_issue.id).unwrap().state_id, p1_doing.id);
    team.batch_update_issues(
        &owner,
        &[batch_issue.id],
        &BatchIssuePatch {
            project_id: Some(Some(p2.id)),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(team.issue(batch_issue.id).unwrap().state_id, p2_doing.id);

    // 重置项目工作流后恢复工作区默认 Todo 状态。
    team.reset_project_workflow(p1.id).unwrap();
    let mut after_reset = NewIssue::new("重置后默认状态");
    after_reset.project_id = Some(p1.id);
    let after_reset = team.create_issue(after_reset).unwrap();
    assert_eq!(after_reset.state_id, base[&StateCategory::Todo]);
}
