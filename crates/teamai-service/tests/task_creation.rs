//! 任务创建体验：自动标题与创建时写入自定义属性。

use serde_json::json;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;
use teamai_core::property::{
    IssueProperty, PropertyConfig, PropertyOption, PropertyType, format_actor_ref,
};
use teamai_service::{NewIssue, ServiceError, Team, TeamConfig};
use teamai_store::IssueFilter;

fn fixture(name: &str) -> Arc<Team> {
    let dir = std::env::temp_dir().join(format!(
        "teamai-task-creation-{name}-{}-{}",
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

#[test]
fn 空标题时从描述自动生成() {
    let team = fixture("auto-title");

    let short = team
        .create_issue(NewIssue::new("").body("修复崩溃"))
        .unwrap();
    assert_eq!(short.title, "修复崩溃");
    assert_eq!(short.body, "", "单行短文本直接提升为标题，不再重复留在正文");

    let explicit = team
        .create_issue(NewIssue::new("明确标题").body("正文保留"))
        .unwrap();
    assert_eq!(explicit.title, "明确标题");
    assert_eq!(explicit.body, "正文保留");

    let markdown = "## 重构工作流\n\n第一段说明\n- 清单";
    let from_markdown = team.create_issue(NewIssue::new("").body(markdown)).unwrap();
    assert_eq!(from_markdown.title, "重构工作流");
    assert_eq!(from_markdown.body, markdown, "多行描述保留原始正文");

    let numbered = team
        .create_issue(NewIssue::new("").body("1. 先跑测试\n2. 再修问题"))
        .unwrap();
    assert_eq!(numbered.title, "先跑测试");
    assert_eq!(numbered.body, "1. 先跑测试\n2. 再修问题");

    let long_line = "啊".repeat(100);
    let truncated = team
        .create_issue(NewIssue::new("").body(long_line.clone()))
        .unwrap();
    assert_eq!(truncated.title.chars().count(), 80);
    assert!(truncated.title.ends_with('…'), "{}", truncated.title);
    assert_eq!(truncated.body, long_line);

    let empty = team.create_issue(NewIssue::new("")).unwrap_err();
    assert!(matches!(empty, ServiceError::Invalid(_)));
    assert!(empty.to_string().contains("自动生成标题"), "{empty}");
    assert!(
        team.issues(&IssueFilter::default()).unwrap().len() == 5,
        "失败的创建不应落库"
    );
}

#[test]
fn 创建时原子写入并规范化自定义属性() {
    let team = fixture("properties");
    let number = team
        .create_property(IssueProperty::new(
            team.workspace().id,
            "评分",
            PropertyType::Number,
        ))
        .unwrap();
    let severity = select_property(&team, "严重度", &["Critical", "Major"]);
    let owner = team
        .create_property(IssueProperty::new(
            team.workspace().id,
            "跟进人",
            PropertyType::Actor,
        ))
        .unwrap();
    let me = team.members().unwrap().into_iter().find(|m| !m.is_agent()).unwrap();

    let mut new = NewIssue::new("带属性创建");
    new.properties.insert(number.id, json!(5));
    new.properties.insert(severity.id, json!("Critical"));
    new.properties.insert(owner.id, json!(me.id.to_string()));
    let issue = team.create_issue(new).unwrap();
    assert_eq!(issue.properties.get(&number.id), Some(&json!(5)));
    assert_eq!(
        issue.properties.get(&severity.id),
        Some(&json!(severity.config.options[0].id))
    );
    assert_eq!(
        issue.properties.get(&owner.id),
        Some(&json!(format_actor_ref(me.id)))
    );

    // 无效值直接被拒绝，且不会留下半条任务。
    let before = team.issues(&IssueFilter::default()).unwrap().len();
    let mut bad = NewIssue::new("坏属性");
    bad.properties.insert(number.id, json!("不是数字"));
    assert!(team.create_issue(bad).is_err());
    assert_eq!(
        team.issues(&IssueFilter::default()).unwrap().len(),
        before,
        "属性校验失败不应创建任务"
    );

    // 已归档属性不能再接收新值。
    let archived = team
        .create_property(IssueProperty::new(
            team.workspace().id,
            "旧字段",
            PropertyType::Text,
        ))
        .unwrap();
    team.set_property_archived(archived.id, true).unwrap();
    let mut new = NewIssue::new("归档属性");
    new.properties.insert(archived.id, json!("值"));
    let err = team.create_issue(new).unwrap_err();
    assert!(matches!(err, ServiceError::Invalid(_)));
    assert!(err.to_string().contains("已归档"), "{err}");
    assert_eq!(
        team.issues(&IssueFilter::default()).unwrap().len(),
        before
    );
}

#[test]
fn 创建时属性总值超过上限会被拒绝() {
    let team = fixture("bag-limit");
    let mut properties = BTreeMap::new();
    for index in 0..9 {
        let prop = team
            .create_property(IssueProperty::new(
                team.workspace().id,
                format!("长文本{index}"),
                PropertyType::Text,
            ))
            .unwrap();
        properties.insert(prop.id, json!("x".repeat(2000)));
    }
    let mut new = NewIssue::new("属性超限");
    new.properties = properties;
    let err = team.create_issue(new).unwrap_err();
    assert!(matches!(err, ServiceError::Invalid(_)));
    assert!(err.to_string().contains("16KB"), "{err}");
    assert!(team.issues(&IssueFilter::default()).unwrap().is_empty());
}
