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

    // 修改当前工作区：缓存立即生效
    let renamed = team
        .update_workspace(&first_id.to_string(), Some("一队改"), Some("team-a"))
        .unwrap();
    assert_eq!(renamed.name, "一队改");
    assert_eq!(renamed.slug, "team-a");
    assert_eq!(team.workspace().name, "一队改");
    assert_eq!(team.workspace().slug, "team-a");
    // 修改非当前工作区
    let renamed2 = team
        .update_workspace("team-b", Some("二队改"), None)
        .unwrap();
    assert_eq!(renamed2.name, "二队改");
    assert_eq!(renamed2.slug, "team-b");
    assert!(team.workspace().slug != "team-b", "当前工作区缓存不应被别的更新污染");
    // 冲突、空值与缺参数
    assert!(
        team.update_workspace(&first_id.to_string(), None, Some("team-b"))
            .is_err()
    );
    assert!(team.update_workspace(&first_id.to_string(), Some(" "), None).is_err());
    assert!(team.update_workspace(&first_id.to_string(), None, None).is_err());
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
    assert_eq!(selected.workspace().name, "二队改");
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

#[test]
fn 默认工作区保持最早创建不被新建或改名抢占() {
    let cfg = config("default-first");
    let db = cfg.repo.join("t.db");
    let team = Team::bootstrap(&db, cfg.clone()).unwrap();
    let first = team.workspace().id;
    let second = team.create_workspace("二队", Some("team-b")).unwrap();
    team.update_workspace("team-b", Some("二队改"), Some("team-b2"))
        .unwrap();
    drop(team);

    let reopened = Team::bootstrap(&db, cfg).unwrap();
    assert_eq!(
        reopened.workspace().id,
        first,
        "不传 --workspace 时默认应是最早的工作区"
    );
    assert_eq!(reopened.workspaces().unwrap().len(), 2);

    let selected = Team::bootstrap(
        &db,
        TeamConfig {
            workspace_selector: Some("team-b2".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(selected.workspace().id, second.id);
}

#[test]
fn 进程内切换工作区同步缓存与当前成员() {
    let cfg = config("switch");
    let db = cfg.repo.join("t.db");
    let team = Team::bootstrap(&db, cfg).unwrap();
    let first = team.workspace();
    let first_me = team.me();
    let second = team.create_workspace("二队", Some("team-b")).unwrap();

    let switched = team.switch_workspace("team-b").unwrap();
    assert_eq!(switched.id, second.id);
    assert_eq!(team.workspace().id, second.id);
    assert_eq!(team.workspace().slug, "team-b");
    assert_eq!(team.me().workspace_id, second.id);
    assert_ne!(team.me().id, first_me.id);
    assert_eq!(team.states().unwrap().len(), 6);
    assert!(team.issues(&teamai_store::IssueFilter::default()).unwrap().is_empty());

    // 错误选择器不应改变当前工作区
    assert!(team.switch_workspace("nope").is_err());
    assert_eq!(team.workspace().id, second.id);

    // 按 ID 切回
    team.switch_workspace(&first.id.to_string()).unwrap();
    assert_eq!(team.workspace().id, first.id);
    assert_eq!(team.me().id, first_me.id);
}
