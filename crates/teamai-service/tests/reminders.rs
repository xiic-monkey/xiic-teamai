use std::sync::Arc;

use teamai_core::collab::InboxKind;
use teamai_core::time::parse_date_ms;
use teamai_core::workflow::StateCategory;
use teamai_service::{NewIssue, Team, TeamConfig};

fn team(name: &str) -> Arc<Team> {
    let dir = std::env::temp_dir().join(format!(
        "teamai-reminders-{name}-{}-{}",
        std::process::id(),
        teamai_core::time::now_ms()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    Team::bootstrap(
        dir.join("t.db"),
        TeamConfig {
            repo: dir.clone(),
            worktree_root: dir.join("wt"),
            ..Default::default()
        },
    )
    .unwrap()
}

#[test]
fn 逾期任务提醒一次并跳过已关闭和未到期任务() {
    let team = team("once");
    let mut overdue = NewIssue::new("逾期任务");
    overdue.due_at = Some(parse_date_ms("2020-01-01").unwrap());
    let overdue = team.create_issue(overdue).unwrap();

    let mut future = NewIssue::new("未到期任务");
    future.due_at = Some(parse_date_ms("2999-01-01").unwrap());
    team.create_issue(future).unwrap();

    let mut done = NewIssue::new("已完成逾期任务");
    done.due_at = Some(parse_date_ms("2020-01-01").unwrap());
    let done = team.create_issue(done).unwrap();
    team.move_issue_to(done.id, StateCategory::Done).unwrap();

    assert_eq!(team.remind_due_issues().unwrap(), 1);
    let inbox = team.inbox(false, 20).unwrap();
    assert_eq!(inbox.len(), 1);
    assert_eq!(inbox[0].kind, InboxKind::Overdue);
    assert_eq!(inbox[0].issue_id, Some(overdue.id));
    assert_eq!(inbox[0].recipient, team.me().id);
    assert!(inbox[0].title.contains("逾期任务"), "{}", inbox[0].title);
    assert!(team
        .recent_events(50)
        .unwrap()
        .iter()
        .any(|e| matches!(
            &e.kind,
            teamai_core::event::EventKind::OverdueReminder { title, .. } if title == "逾期任务"
        )));

    assert_eq!(team.remind_due_issues().unwrap(), 0, "同一截止日期只提醒一次");

    // 改了截止日期后再次逾期，应重新提醒
    let next_due = parse_date_ms("2020-06-01").unwrap();
    team.set_due(overdue.id, Some(next_due)).unwrap();
    assert_eq!(team.remind_due_issues().unwrap(), 1);
    assert_eq!(team.inbox(false, 20).unwrap().len(), 2);
}
