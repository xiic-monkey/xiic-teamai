//! 子任务阶段：校验、隐式阶段阻塞、阶段屏障通知与派发守卫。

use std::sync::{Arc, Mutex};

use teamai_core::agent::{Agent, Runtime, RuntimeKind, RuntimeStatus};
use teamai_core::collab::InboxKind;
use teamai_core::ids::RuntimeId;
use teamai_core::issue::ActivityKind;
use teamai_core::org::Role;
use teamai_core::wire::RunRequest;
use teamai_core::workflow::StateCategory;
use teamai_service::{NewIssue, Team, TeamConfig};

fn fixture(name: &str) -> Arc<Team> {
    let dir = std::env::temp_dir().join(format!(
        "teamai-stage-{name}-{}-{}",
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

fn child(parent: teamai_core::ids::IssueId, title: &str, stage: Option<i32>) -> NewIssue {
    let mut issue = NewIssue::new(title);
    issue.parent = Some(parent);
    issue.stage = stage;
    issue
}

#[test]
fn 阶段校验与活动记录() {
    let team = fixture("validation");
    let parent = team.create_issue(NewIssue::new("父")).unwrap();

    let mut invalid = child(parent.id, "坏阶段", Some(0));
    invalid.title = "坏阶段".into();
    assert!(team.create_issue(invalid).is_err(), "0 不是合法阶段");

    let issue = team.create_issue(child(parent.id, "子任务", Some(2))).unwrap();
    assert_eq!(issue.stage, Some(2));
    assert!(team.set_stage(issue.id, Some(0)).is_err());
    assert_eq!(team.issue(issue.id).unwrap().stage, Some(2));

    let updated = team.set_stage(issue.id, Some(3)).unwrap();
    assert_eq!(updated.stage, Some(3));
    let activities = team.store().list_activities(issue.id, 10).unwrap();
    assert!(activities.iter().any(|activity| matches!(
        activity.kind,
        ActivityKind::StageChanged { stage: Some(3) }
    )));

    let cleared = team.set_stage(issue.id, None).unwrap();
    assert_eq!(cleared.stage, None);
    let activities = team.store().list_activities(issue.id, 10).unwrap();
    assert!(activities.iter().any(|activity| matches!(
        activity.kind,
        ActivityKind::StageChanged { stage: None }
    )));
}

#[test]
fn 低阶段未完成会隐式阻塞高阶段并拒绝派发() {
    let team = fixture("blockers");
    let now = teamai_core::time::now_ms();
    let rt = Runtime {
        id: RuntimeId::new(),
        workspace_id: team.workspace().id,
        name: "远程".into(),
        kind: RuntimeKind::Remote,
        host: "remote".into(),
        status: RuntimeStatus::Online,
        last_seen_at: now,
        created_at: now,
    };
    team.store().insert_runtime(&rt).unwrap();
    let mut agent = Agent::new(team.workspace().id, "小码", "mcode");
    agent.runtime_id = Some(rt.id);
    let agent = team.create_agent(agent).unwrap();

    let parent = team.create_issue(NewIssue::new("父")).unwrap();
    let stage1 = team.create_issue(child(parent.id, "阶段一", Some(1))).unwrap();
    let stage2 = team.create_issue(child(parent.id, "阶段二", Some(2))).unwrap();
    let loose = team.create_issue(child(parent.id, "未分阶段", None)).unwrap();

    assert!(team.open_blockers(stage1.id).unwrap().is_empty());
    assert_eq!(team.open_blockers(stage2.id).unwrap(), vec![stage1.id]);
    assert!(team.open_blockers(loose.id).unwrap().is_empty());

    // 顶层任务的 stage 值惰性，不参与任何隐式阻塞。
    let mut top_issue = NewIssue::new("顶层");
    top_issue.stage = Some(2);
    let top_issue = team.create_issue(top_issue).unwrap();
    assert!(team.open_blockers(top_issue.id).unwrap().is_empty());

    let captured: Arc<Mutex<Vec<RunRequest>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&captured);
    team.set_remote_dispatcher(move |_rt, req| {
        sink.lock().unwrap().push(req);
        true
    });
    let err = team.dispatch(stage2.id, agent.id).unwrap_err();
    assert!(err.to_string().contains("阻塞"), "{err}");
    assert!(captured.lock().unwrap().is_empty());

    team.move_issue_to(stage1.id, StateCategory::Done).unwrap();
    assert!(team.open_blockers(stage2.id).unwrap().is_empty());
    let run_id = team.dispatch(stage2.id, agent.id).unwrap();
    assert_eq!(captured.lock().unwrap().len(), 1);
    let _ = team.fail_pending_run(run_id, "test end");
}

#[test]
fn 阶段屏障关闭时通知父任务负责人并汇总最后阶段() {
    let team = fixture("barrier");
    let parent = team.create_issue(NewIssue::new("父任务")).unwrap();
    let owner = team
        .create_member("负责人", Some("owner@example.com".into()), Role::Member)
        .unwrap();
    team.assign(parent.id, Some(owner.id)).unwrap();

    let a1 = team.create_issue(child(parent.id, "阶段一一", Some(1))).unwrap();
    let a2 = team.create_issue(child(parent.id, "阶段一二", Some(1))).unwrap();
    let b = team.create_issue(child(parent.id, "阶段二", Some(2))).unwrap();
    let loose = team.create_issue(child(parent.id, "未分阶段", None)).unwrap();

    let children_done = |team: &Team| -> Vec<String> {
        team.store()
            .list_inbox(owner.id, false, 50)
            .unwrap()
            .into_iter()
            .filter(|item| item.kind == InboxKind::ChildrenDone)
            .map(|item| item.title)
            .rev()
            .collect()
    };

    team.move_issue_to(a1.id, StateCategory::Done).unwrap();
    assert!(children_done(&team).is_empty(), "阶段一还有一个子任务没结束");

    team.move_issue_to(a2.id, StateCategory::Cancelled).unwrap();
    let titles = children_done(&team);
    assert_eq!(titles.len(), 1, "{titles:?}");
    assert!(titles[0].contains("第 1 阶段"), "{titles:?}");
    assert!(titles[0].contains("父任务"), "{titles:?}");

    // 阶段二结束时只剩未分阶段子任务，不单独通知，等全部结束再汇总。
    team.move_issue_to(b.id, StateCategory::Done).unwrap();
    assert_eq!(children_done(&team).len(), 1);

    team.move_issue_to(loose.id, StateCategory::Done).unwrap();
    let titles = children_done(&team);
    assert_eq!(titles.len(), 2, "{titles:?}");
    assert!(titles[1].contains("子任务全部完成"), "{titles:?}");

    // 重新打开再关闭，会作为新的完成事实再次通知。
    team.move_issue_to(loose.id, StateCategory::InProgress).unwrap();
    assert_eq!(children_done(&team).len(), 2);
    team.move_issue_to(loose.id, StateCategory::Done).unwrap();
    let titles = children_done(&team);
    assert_eq!(titles.len(), 3, "{titles:?}");
    assert!(titles[2].contains("子任务全部完成"), "{titles:?}");
}

#[test]
fn 父任务关闭后不再发送阶段通知() {
    let team = fixture("closed-parent");
    let parent = team.create_issue(NewIssue::new("父任务")).unwrap();
    let owner = team
        .create_member("负责人", Some("owner2@example.com".into()), Role::Member)
        .unwrap();
    team.assign(parent.id, Some(owner.id)).unwrap();
    let child = team.create_issue(child(parent.id, "子任务", Some(1))).unwrap();

    team.move_issue_to(parent.id, StateCategory::Done).unwrap();
    team.move_issue_to(child.id, StateCategory::Done).unwrap();
    let count = team
        .store()
        .list_inbox(owner.id, false, 50)
        .unwrap()
        .into_iter()
        .filter(|item| item.kind == InboxKind::ChildrenDone)
        .count();
    assert_eq!(count, 0);
}
