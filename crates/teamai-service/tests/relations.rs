//! 任务关系与被阻塞派发守卫。

use std::sync::{Arc, Mutex};
use teamai_core::agent::{Agent, Runtime, RuntimeKind, RuntimeStatus};
use teamai_core::ids::RuntimeId;
use teamai_core::issue::RelationKind;
use teamai_core::wire::RunRequest;
use teamai_core::workflow::StateCategory;
use teamai_service::{NewIssue, Team, TeamConfig};

fn fixture(name: &str) -> Arc<Team> {
    let dir = std::env::temp_dir().join(format!(
        "teamai-rel-{name}-{}-{}",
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
fn 任务关系双向落库并能列出与删除() {
    let team = fixture("crud");
    let a = team.create_issue(NewIssue::new("A")).unwrap();
    let b = team.create_issue(NewIssue::new("B")).unwrap();

    let rel = team
        .add_issue_relation(a.id, b.id, RelationKind::Blocks)
        .unwrap();
    assert_eq!(rel.kind, RelationKind::Blocks);
    let a_rels = team.issue_relations(a.id).unwrap();
    assert_eq!(a_rels.len(), 1);
    assert_eq!(a_rels[0].to, b.id);
    assert_eq!(a_rels[0].kind, RelationKind::Blocks);
    let b_rels = team.issue_relations(b.id).unwrap();
    assert_eq!(b_rels.len(), 1);
    assert_eq!(b_rels[0].to, a.id);
    assert_eq!(b_rels[0].kind, RelationKind::BlockedBy);
    assert_eq!(team.open_blockers(b.id).unwrap(), vec![a.id]);
    assert!(team.open_blockers(a.id).unwrap().is_empty());

    assert!(
        team.add_issue_relation(a.id, a.id, RelationKind::Relates)
            .is_err(),
        "不能自关联"
    );
    assert!(
        team.remove_issue_relation(b.id, a.id, RelationKind::Blocks)
            .is_err(),
        "方向/类型不对的关系不存在"
    );
    team.remove_issue_relation(a.id, b.id, RelationKind::Blocks)
        .unwrap();
    assert!(team.issue_relations(a.id).unwrap().is_empty());
    assert!(team.issue_relations(b.id).unwrap().is_empty());
    assert!(team.remove_issue_relation(a.id, b.id, RelationKind::Blocks).is_err());
}

#[test]
fn 被未完成任务阻塞时拒绝派发() {
    let team = fixture("block");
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

    let blocker = team.create_issue(NewIssue::new("前置")).unwrap();
    let blocked = team.create_issue(NewIssue::new("被阻塞")).unwrap();
    team.add_issue_relation(blocker.id, blocked.id, RelationKind::Blocks)
        .unwrap();

    let captured: Arc<Mutex<Vec<RunRequest>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&captured);
    team.set_remote_dispatcher(move |_rt, req| {
        sink.lock().unwrap().push(req);
        true
    });
    let err = team.dispatch(blocked.id, agent.id).unwrap_err();
    assert!(err.to_string().contains("阻塞"), "{err}");
    assert!(captured.lock().unwrap().is_empty());

    team.move_issue_to(blocker.id, StateCategory::Done).unwrap();
    assert!(team.open_blockers(blocked.id).unwrap().is_empty());
    let run_id = team.dispatch(blocked.id, agent.id).unwrap();
    assert_eq!(captured.lock().unwrap().len(), 1);
    let _ = team.fail_pending_run(run_id, "test end");
}
