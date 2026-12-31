//! 自定义属性定义、任务值与筛选/排序的端到端验证。

use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use teamai_core::property::{
    IssueProperty, PropertyConfig, PropertyOption, PropertyType, format_actor_ref,
};
use teamai_service::{NewIssue, Team, TeamConfig};
use teamai_store::IssueFilter;

fn fixture(name: &str) -> Arc<Team> {
    let dir = std::env::temp_dir().join(format!(
        "teamai-properties-{name}-{}-{}",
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
            retry_base_backoff: Duration::from_secs(60),
            ..Default::default()
        },
    )
    .unwrap()
}

fn select_property(team: &Team, name: &str, options: &[&str]) -> IssueProperty {
    let mut prop = IssueProperty::new(team.workspace().id, name, PropertyType::Select);
    prop.config = PropertyConfig {
        options: options
            .iter()
            .map(|name| PropertyOption {
                id: String::new(),
                name: (*name).into(),
                color: "#6b7280".into(),
            })
            .collect(),
    };
    team.create_property(prop).unwrap()
}

fn number_property(team: &Team, name: &str) -> IssueProperty {
    team.create_property(IssueProperty::new(
        team.workspace().id,
        name,
        PropertyType::Number,
    ))
    .unwrap()
}

#[test]
fn 属性目录校验上限与选项使用保护() {
    let team = fixture("catalog");
    let severity = select_property(&team, "Severity", &["Critical", "Major"]);
    assert_eq!(severity.config.options.len(), 2);
    assert_eq!(severity.config.options[0].name, "Critical");
    assert!(severity.config.options[0].id.starts_with("opt_"));

    let dup = IssueProperty::new(team.workspace().id, "severity", PropertyType::Text);
    assert!(team.create_property(dup).is_err());
    let reserved = IssueProperty::new(team.workspace().id, "Due Date", PropertyType::Text);
    assert!(team.create_property(reserved).is_err());

    let issue = team.create_issue(NewIssue::new("任务")).unwrap();
    let updated = team
        .set_issue_property(issue.id, severity.id, json!("Critical"))
        .unwrap();
    assert_eq!(
        updated.properties.get(&severity.id),
        Some(&json!(severity.config.options[0].id))
    );

    let mut edit = severity.clone();
    edit.config.options.remove(0);
    let err = team.update_property(edit).unwrap_err().to_string();
    assert!(err.contains("仍被任务使用"), "{err}");

    let mut edit = severity.clone();
    edit.name = "Priority Level".into();
    edit.config.options.push(PropertyOption {
        id: String::new(),
        name: "Minor".into(),
        color: "#3b82f6".into(),
    });
    let after = team.update_property(edit).unwrap();
    assert_eq!(after.name, "Priority Level");
    assert_eq!(after.config.options.len(), 3);
    assert_eq!(after.config.options[0].id, severity.config.options[0].id);
    assert_eq!(after.config.options[0].name, "Critical");

    let archived = team.set_property_archived(severity.id, true).unwrap();
    assert!(archived.archived);
    assert!(archived.archived_at.is_some());
    let err = team
        .set_issue_property(issue.id, severity.id, json!("Major"))
        .unwrap_err()
        .to_string();
    assert!(err.contains("已归档"), "{err}");
    assert!(!team.properties(false).unwrap().iter().any(|p| p.id == severity.id));
    assert!(team.properties(true).unwrap().iter().any(|p| p.id == severity.id));
    team.clear_issue_property(issue.id, severity.id).unwrap();
}

#[test]
fn 超过二十个启用属性会被拒绝() {
    let team = fixture("cap");
    for index in 0..20 {
        team.create_property(IssueProperty::new(
            team.workspace().id,
            format!("P{index}"),
            PropertyType::Text,
        ))
        .unwrap();
    }
    let err = team
        .create_property(IssueProperty::new(
            team.workspace().id,
            "P20",
            PropertyType::Text,
        ))
        .unwrap_err()
        .to_string();
    assert!(err.contains("最多只能有 20"), "{err}");
}

#[test]
fn 属性值校验成员解析与筛选排序() {
    let team = fixture("values");
    let severity = select_property(&team, "Severity", &["Critical", "Major"]);
    let score = number_property(&team, "Score");
    let owner = team
        .create_property(IssueProperty::new(
            team.workspace().id,
            "Owner",
            PropertyType::Actor,
        ))
        .unwrap();
    let links = team
        .create_property(IssueProperty::new(
            team.workspace().id,
            "Links",
            PropertyType::MultiUrl,
        ))
        .unwrap();
    let check = team
        .create_property(IssueProperty::new(
            team.workspace().id,
            "Ready",
            PropertyType::Checkbox,
        ))
        .unwrap();

    let low = team.create_issue(NewIssue::new("低分")).unwrap();
    let high = team.create_issue(NewIssue::new("高分")).unwrap();
    team.set_issue_property(low.id, severity.id, json!("Critical"))
        .unwrap();
    team.set_issue_property(low.id, score.id, json!(3)).unwrap();
    team.set_issue_property(low.id, owner.id, json!(team.me().name))
        .unwrap();
    team.set_issue_property(high.id, severity.id, json!("Major"))
        .unwrap();
    team.set_issue_property(high.id, score.id, json!(9)).unwrap();
    team.set_issue_property(
        high.id,
        links.id,
        json!(["https://example.com/a", "https://example.com/b"]),
    )
    .unwrap();
    team.set_issue_property(high.id, check.id, json!(true))
        .unwrap();

    let owner_ref = format_actor_ref(team.me().id);
    let issue = team.issue(low.id).unwrap();
    assert_eq!(issue.properties.get(&owner.id), Some(&json!(owner_ref)));
    assert!(team.set_issue_property(low.id, owner.id, json!("不存在")).is_err());
    assert!(team.set_issue_property(low.id, score.id, json!("3")).is_err());
    assert!(team
        .set_issue_property(low.id, links.id, json!(["ftp://x"]))
        .is_err());

    let filters = team
        .property_filters_from_json(&json!({
            "Severity": ["Critical"],
            "Owner": [team.me().name],
        }))
        .unwrap();
    let rows = team
        .issues(&IssueFilter {
            property_filters: filters,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, low.id);

    let filters = team
        .property_filters_from_json(&json!({"Score": [{"op": "gte", "value": "5"}]}))
        .unwrap();
    let rows = team
        .issues(&IssueFilter {
            property_filters: filters,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, high.id);

    let filters = team
        .property_filters_from_json(&json!({"Links": ["https://example.com/b"]}))
        .unwrap();
    assert_eq!(
        team.issues(&IssueFilter {
            property_filters: filters,
            ..Default::default()
        })
        .unwrap()
        .len(),
        1
    );

    let filters = team
        .property_filters_from_json(&json!({"Ready": ["true"]}))
        .unwrap();
    assert_eq!(
        team.issues(&IssueFilter {
            property_filters: filters,
            ..Default::default()
        })
        .unwrap()
        .len(),
        1
    );

    let filters = team
        .property_filters_from_json(&json!({"Owner": ["__none__"]}))
        .unwrap();
    let rows = team
        .issues(&IssueFilter {
            property_filters: filters,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, high.id);

    let sort = team.resolve_issue_sort("property:Score").unwrap();
    let rows = team
        .issues(&IssueFilter {
            sort,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        rows.iter().map(|i| i.id).collect::<Vec<_>>(),
        vec![low.id, high.id]
    );

    let sort = team.resolve_issue_sort("property:Severity").unwrap();
    let rows = team
        .issues(&IssueFilter {
            sort,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(rows[0].id, low.id);

    let err = team.resolve_issue_sort("property:Ready").unwrap_err().to_string();
    assert!(err.contains("不支持排序"), "{err}");
}
