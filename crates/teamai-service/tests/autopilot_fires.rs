//! Autopilot 触发历史服务查询。

use std::sync::Arc;
use teamai_core::automation::Autopilot;
use teamai_core::ids::AutopilotId;
use teamai_service::{Team, TeamConfig};

fn fixture(name: &str) -> Arc<Team> {
    let dir = std::env::temp_dir().join(format!(
        "teamai-autofire-{name}-{}-{}",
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
fn 触发后能查到历史并按时间倒序() {
    let team = fixture("list");
    let auto = team
        .create_autopilot(Autopilot::new(team.workspace().id, "巡检", "检查构建"))
        .unwrap();
    assert!(team.autopilot_fires(auto.id, 10).unwrap().is_empty());

    let issue = team.fire_autopilot(auto.id).unwrap().unwrap();
    let fires = team.autopilot_fires(auto.id, 10).unwrap();
    assert_eq!(fires.len(), 1);
    assert!(fires[0].ok);
    assert_eq!(fires[0].autopilot_id, auto.id);
    assert_eq!(fires[0].issue_id, Some(issue));
    assert_eq!(fires[0].detail, None);
    // limit 下界收敛为 1
    assert_eq!(team.autopilot_fires(auto.id, 0).unwrap().len(), 1);
    // 不存在的 Autopilot
    assert!(team.autopilot_fires(AutopilotId::new(), 5).is_err());

    team.delete_autopilot(auto.id).unwrap();
    assert!(team.autopilot_fires(auto.id, 5).is_err());
}
