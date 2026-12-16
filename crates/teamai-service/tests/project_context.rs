//! 项目仓库字段归一化、VCS 推断与更新清空。

use std::sync::Arc;
use teamai_core::project::{Project, VcsProvider};
use teamai_service::{Team, TeamConfig};

fn fixture(name: &str) -> Arc<Team> {
    let dir = std::env::temp_dir().join(format!(
        "teamai-project-{name}-{}-{}",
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
fn 项目仓库字段归一化并按地址推断vcs() {
    let team = fixture("normalize");
    let mut project = Project::new(team.workspace().id, " 后端 ", " api ");
    project.description = "  服务端仓库  ".into();
    project.repo_url = Some("  https://github.com/acme/backend  ".into());
    project.default_branch = "   ".into();
    let p = team.create_project(project).unwrap();
    assert_eq!(p.name, "后端");
    assert_eq!(p.key, "API");
    assert_eq!(p.description, "服务端仓库");
    assert_eq!(p.repo_url.as_deref(), Some("https://github.com/acme/backend"));
    assert_eq!(p.default_branch, "main");
    assert_eq!(p.vcs, VcsProvider::GitHub);

    let mut edited = p.clone();
    edited.repo_url = Some("https://gitlab.com/team/app".into());
    edited.default_branch = " develop ".into();
    edited.description = " 新说明 ".into();
    let edited = team.update_project(edited).unwrap();
    assert_eq!(edited.vcs, VcsProvider::GitLab);
    assert_eq!(edited.default_branch, "develop");
    assert_eq!(edited.description, "新说明");

    let mut cleared = edited.clone();
    cleared.repo_url = Some("   ".into());
    let cleared = team.update_project(cleared).unwrap();
    assert_eq!(cleared.repo_url, None);
    assert_eq!(cleared.vcs, VcsProvider::None);
}
