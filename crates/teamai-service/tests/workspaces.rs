//! 多工作区：创建、列出、slug 冲突与按 slug 启动选择。

use teamai_service::{Team, TeamConfig};

fn config(name: &str) -> TeamConfig {
    let dir = std::env::temp_dir().join(format!(
        "teamai-ws-{name}-{}-{}",
        std::process::id(),
        teamai_core::time::now_ms()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    TeamConfig {
        workspace_name: "一队".into(),
        user_name: "我".into(),
        repo: dir.clone(),
        worktree_root: dir.join("worktrees"),
        ..Default::default()
    }
}

#[test]
fn 可创建多个独立工作区并按slug或id选择() {
    let cfg = config("multi");
    let db = cfg.repo.join("t.db");
    let team = Team::bootstrap(&db, cfg.clone()).unwrap();
    let first_id = team.workspace().id;
    assert_eq!(team.workspaces().unwrap().len(), 1);

    let second = team.create_workspace("二队", Some("team-b")).unwrap();
    assert_eq!(second.slug, "team-b");
    assert_eq!(second.name, "二队");
    assert_ne!(second.id, first_id);
    assert_eq!(team.workspaces().unwrap().len(), 2);
    assert_eq!(team.states().unwrap().len(), 6, "当前仍在一队");
    assert!(
        team.create_workspace("重复", Some("team-b")).is_err(),
        "显式 slug 冲突应拒绝"
    );
    assert!(team.create_workspace("  ", Some("x")).is_err());
    let auto = team.create_workspace("Team B", None).unwrap();
    assert_eq!(auto.slug, "team-b-2", "自动 slug 冲突时追加序号");
    drop(team);

    // 新工作区有独立的状态列、默认项目、本机运行时与 owner
    let selected = Team::bootstrap(
        &db,
        TeamConfig {
            workspace_selector: Some("team-b".into()),
            ..cfg.clone()
        },
    )
    .unwrap();
    assert_eq!(selected.workspace().id, second.id);
    assert_eq!(selected.workspace().slug, "team-b");
    assert_eq!(selected.me().role, teamai_core::org::Role::Owner);
    assert_eq!(selected.me().name, "我");
    assert_eq!(selected.states().unwrap().len(), 6);
    assert!(selected.projects().unwrap().iter().any(|p| p.key == "MAIN"));
    assert!(selected
        .issues(&teamai_store::IssueFilter::default())
        .unwrap()
        .is_empty());
    drop(selected);

    // 按 ID 选择
    let by_id = Team::bootstrap(
        &db,
        TeamConfig {
            workspace_selector: Some(second.id.to_string()),
            ..cfg.clone()
        },
    )
    .unwrap();
    assert_eq!(by_id.workspace().id, second.id);
    drop(by_id);

    // 不存在的工作区给出错误
    let err = match Team::bootstrap(
        &db,
        TeamConfig {
            workspace_selector: Some("nope".into()),
            ..cfg
        },
    ) {
        Ok(_) => panic!("不存在的工作区应当报错"),
        Err(e) => e,
    };
    assert!(err.to_string().contains("工作区"), "{err}");
}
