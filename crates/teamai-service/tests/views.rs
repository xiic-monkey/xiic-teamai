//! 保存视图：私有/共享权限、乐观锁、query 翻译、范围与内置视图。

use std::sync::Arc;

use serde_json::json;
use teamai_core::issue::IssuePriority;
use teamai_core::issue_view::{
    IssueView, IssueViewScopeType, IssueViewScopeVariant, IssueViewVisibility,
};
use teamai_core::org::Role;
use teamai_core::project::Project;
use teamai_core::property::{IssueProperty, PropertyType};
use teamai_service::{NewIssue, ServiceError, Team, TeamConfig, ViewPatch};

fn fixture(name: &str) -> Arc<Team> {
    let dir = std::env::temp_dir().join(format!(
        "teamai-views-{name}-{}-{}",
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
fn 视图权限共享与乐观锁() {
    let team = fixture("permissions");
    let owner = team.me();
    let alice = team
        .create_member(
            "alice",
            Some("alice@example.com".into()),
            Role::Member,
        )
        .unwrap();
    let admin = team
        .create_member(
            "admin",
            Some("admin@example.com".into()),
            Role::Admin,
        )
        .unwrap();
    let viewer = team
        .create_member(
            "viewer",
            Some("viewer@example.com".into()),
            Role::Viewer,
        )
        .unwrap();

    let view = team
        .create_view(
            &owner,
            IssueView::new(
                team.workspace().id,
                owner.id,
                "我的私有",
                IssueViewScopeType::Workspace,
                None,
            ),
        )
        .unwrap();
    assert!(matches!(
        team.view(&alice, view.id),
        Err(ServiceError::NotFound { .. })
    ));

    let shared = team
        .update_view(
            &owner,
            view.id,
            ViewPatch {
                visibility: Some(IssueViewVisibility::Workspace),
                expected_revision: Some(view.revision),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(shared.revision, 2);
    assert!(team.view(&alice, shared.id).is_ok());

    assert!(matches!(
        team.update_view(
            &alice,
            shared.id,
            ViewPatch {
                name: Some("成员不能改共享视图".into()),
                ..Default::default()
            },
        ),
        Err(ServiceError::Forbidden(_))
    ));

    let admin_updated = team
        .update_view(
            &admin,
            shared.id,
            ViewPatch {
                name: Some("管理员改名".into()),
                expected_revision: Some(shared.revision),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(admin_updated.revision, 3);

    assert!(matches!(
        team.update_view(
            &owner,
            shared.id,
            ViewPatch {
                name: Some("旧版本".into()),
                expected_revision: Some(2),
                ..Default::default()
            },
        ),
        Err(ServiceError::Conflict(_))
    ));

    let alice_private = team
        .create_view(
            &alice,
            IssueView::new(
                team.workspace().id,
                alice.id,
                "alice 私有",
                IssueViewScopeType::Workspace,
                None,
            ),
        )
        .unwrap();
    assert!(matches!(
        team.view(&owner, alice_private.id),
        Err(ServiceError::NotFound { .. })
    ));
    assert_eq!(
        team.list_views(&owner, None, None)
            .unwrap()
            .iter()
            .filter(|view| view.id == alice_private.id)
            .count(),
        0
    );

    let viewer_view = team.create_view(
        &viewer,
        IssueView::new(
            team.workspace().id,
            viewer.id,
            "只读不能建",
            IssueViewScopeType::Workspace,
            None,
        ),
    );
    assert!(matches!(viewer_view, Err(ServiceError::Forbidden(_))));
}

#[test]
fn 保存视图翻译筛选范围排序与内置视图() {
    let team = fixture("query");
    let me = team.me();
    let alice = team
        .create_member(
            "alice",
            Some("alice2@example.com".into()),
            Role::Member,
        )
        .unwrap();
    let project = team
        .create_project(Project::new(team.workspace().id, "项目", "PRJ"))
        .unwrap();
    let prop = team
        .create_property(IssueProperty::new(
            team.workspace().id,
            "严重程度",
            PropertyType::Text,
        ))
        .unwrap();

    let mut urgent_new = NewIssue::new("登录紧急");
    urgent_new.priority = IssuePriority::Urgent;
    urgent_new.assignee = Some(me.id);
    urgent_new.project_id = Some(project.id);
    urgent_new.due_at = teamai_core::time::parse_date_ms("2020-01-01");
    let urgent = team.create_issue(urgent_new).unwrap();
    team.set_issue_property(urgent.id, prop.id, json!("高"))
        .unwrap();

    let mut high_new = NewIssue::new("登录高优");
    high_new.priority = IssuePriority::High;
    high_new.assignee = Some(me.id);
    high_new.project_id = Some(project.id);
    let high = team.create_issue(high_new).unwrap();
    team.set_issue_property(high.id, prop.id, json!("中"))
        .unwrap();

    let mut low_new = NewIssue::new("排序低");
    low_new.priority = IssuePriority::Low;
    low_new.assignee = Some(me.id);
    low_new.project_id = Some(project.id);
    let low = team.create_issue(low_new).unwrap();

    let mut other_new = NewIssue::new("登录低优其他");
    other_new.priority = IssuePriority::Low;
    other_new.assignee = Some(alice.id);
    let _other = team.create_issue(other_new).unwrap();

    let mut view = IssueView::new(
        team.workspace().id,
        me.id,
        "高优登录",
        IssueViewScopeType::Workspace,
        None,
    );
    view.query = json!({
        "statusFilters": ["todo"],
        "priorityFilters": ["high", "urgent"],
        "assigneeFilters": ["me"],
        "projectFilters": ["PRJ"],
        "search": "登录",
        "propertyFilters": { "严重程度": ["高"] }
    });
    view.display = json!({"viewMode": "table", "sortBy": "due_date"});
    let view = team.create_view(&me, view).unwrap();
    let (total, issues) = team
        .view_issues(&me, &view.id.to_string(), None, 0)
        .unwrap();
    assert_eq!(total, 1);
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0].id, urgent.id);

    let (total, preview) = team.view_preview(&me, &view.id.to_string(), 1).unwrap();
    assert_eq!(total, 1);
    assert_eq!(preview.len(), 1);

    // 内置视图：我的任务只含指派给当前成员的任务，逾期只含过期未关闭任务。
    let (mine_total, _) = team.view_issues(&me, "my_work", None, 0).unwrap();
    assert_eq!(mine_total, 3);
    let (overdue_total, overdue) = team.view_issues(&me, "overdue", None, 0).unwrap();
    assert_eq!(overdue_total, 1);
    assert_eq!(overdue[0].id, urgent.id);
    let (_, by_name) = team.view_issues(&me, "我的任务", None, 0).unwrap();
    assert_eq!(by_name.len(), 3);

    // 项目范围固定项目，不可被 query 的项目筛选覆盖。
    let mut project_view = IssueView::new(
        team.workspace().id,
        me.id,
        "项目视图",
        IssueViewScopeType::Project,
        Some(project.id),
    );
    project_view.query = json!({"projectFilters": ["none"]});
    let project_view = team.create_view(&me, project_view).unwrap();
    let (project_total, project_issues) = team
        .view_issues(&me, &project_view.id.to_string(), None, 0)
        .unwrap();
    assert_eq!(project_total, 3);
    assert!(project_issues.iter().all(|issue| issue.project_id == Some(project.id)));

    // 排序方向：优先级倒序应为 Low → High → Urgent。
    let mut desc_view = IssueView::new(
        team.workspace().id,
        me.id,
        "优先级倒序",
        IssueViewScopeType::Project,
        Some(project.id),
    );
    desc_view.display = json!({"sortBy": "priority", "sortDirection": "desc"});
    let desc_view = team.create_view(&me, desc_view).unwrap();
    let (_, sorted) = team
        .view_issues(&me, &desc_view.id.to_string(), None, 0)
        .unwrap();
    let ids: Vec<_> = sorted.iter().map(|issue| issue.id).collect();
    assert_eq!(ids, vec![low.id, high.id, urgent.id]);

    // 按名称解析保存视图和内置视图。
    assert_eq!(
        team.resolve_view(&me, "高优登录").unwrap().id(),
        view.id.to_string()
    );
    match team.resolve_view(&me, "我的任务").unwrap() {
        teamai_service::ViewHandle::Builtin(builtin) => assert_eq!(builtin.id, "my_work"),
        other => panic!("应解析为内置视图：{}", other.id()),
    }

    // my 范围必须带 variant；项目范围必须带项目。
    let mut my_view = IssueView::new(
        team.workspace().id,
        me.id,
        "我的范围",
        IssueViewScopeType::My,
        None,
    );
    assert!(team.create_view(&me, my_view.clone()).is_err());
    my_view.scope_variant = Some(IssueViewScopeVariant::Assigned);
    let my_view = team.create_view(&me, my_view).unwrap();
    let (my_total, _) = team
        .view_issues(&me, &my_view.id.to_string(), None, 0)
        .unwrap();
    assert_eq!(my_total, 3);

    let missing_project = IssueView::new(
        team.workspace().id,
        me.id,
        "缺项目",
        IssueViewScopeType::Project,
        None,
    );
    assert!(team.create_view(&me, missing_project).is_err());
}
