//! 文档协同：版本历史、回滚、乐观锁与文档讨论。

use std::sync::Arc;
use std::time::Duration;
use teamai_core::collab::InboxKind;
use teamai_core::org::Role;
use teamai_core::project::{Project, ProjectDoc};
use teamai_service::{ServiceError, Team, TeamConfig};

fn fixture(name: &str) -> Arc<Team> {
    let dir = std::env::temp_dir().join(format!(
        "teamai-doc-collab-{name}-{}-{}",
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

#[test]
fn 文档版本历史支持回滚与乐观锁冲突() {
    let team = fixture("history");
    let project = team
        .create_project(Project::new(team.workspace().id, "文档项目", "DOC"))
        .unwrap();
    let doc = team
        .create_project_doc(ProjectDoc::new(project.id, "接口约定", "v1 正文"))
        .unwrap();
    assert_eq!(doc.revision, 1);

    let history = team.doc_revisions(project.id, doc.id).unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].revision, 1);
    assert_eq!(history[0].note, "创建");
    assert_eq!(history[0].author, Some(team.me().id));
    assert_eq!(history[0].body, "v1 正文");

    let mut edited = doc.clone();
    edited.body = "v2 正文".into();
    let v2 = team
        .update_project_doc_checked(edited, Some(1), Some("补充验收标准"))
        .unwrap();
    assert_eq!(v2.revision, 2);
    let history = team.doc_revisions(project.id, v2.id).unwrap();
    assert_eq!(history.len(), 2);
    assert_eq!(history[0].revision, 2);
    assert_eq!(history[0].note, "补充验收标准");
    assert_eq!(history[0].body, "v2 正文");

    // 拿着旧版本保存必须冲突，且不能改写当前正文或历史。
    let mut stale = v2.clone();
    stale.body = "过期草稿".into();
    let err = team
        .update_project_doc_checked(stale, Some(1), Some("过期"))
        .unwrap_err();
    assert!(matches!(err, ServiceError::Conflict(_)), "实际错误：{err}");
    assert_eq!(team.project_doc(project.id, doc.id).unwrap().body, "v2 正文");
    assert_eq!(team.doc_revisions(project.id, doc.id).unwrap().len(), 2);

    // 回滚到 v1 会生成 v3，而不是删除 v2 历史。
    let restored = team.restore_project_doc_revision(project.id, doc.id, 1).unwrap();
    assert_eq!(restored.revision, 3);
    assert_eq!(restored.title, "接口约定");
    assert_eq!(restored.body, "v1 正文");
    let history = team.doc_revisions(project.id, doc.id).unwrap();
    assert_eq!(history.len(), 3);
    assert_eq!(history[0].note, "回滚到 v1");
    assert_eq!(history[1].body, "v2 正文");

    // 恢复当前版本是幂等的，不凭空增加版本。
    let same = team
        .restore_project_doc_revision(project.id, doc.id, 3)
        .unwrap();
    assert_eq!(same.revision, 3);
    assert_eq!(team.doc_revisions(project.id, doc.id).unwrap().len(), 3);

    team.delete_project_doc(project.id, doc.id).unwrap();
    assert!(team.store().list_doc_revisions(doc.id).unwrap().is_empty());
}

#[test]
fn 文档讨论支持引用回复解决与提及通知() {
    let team = fixture("comments");
    let project = team
        .create_project(Project::new(team.workspace().id, "讨论项目", "DISC"))
        .unwrap();
    let doc = team
        .create_project_doc(ProjectDoc::new(
            project.id,
            "发布流程",
            "先跑测试，再发布。",
        ))
        .unwrap();
    let wang = team
        .create_member("小王", Some("wang@example.com".into()), Role::Member)
        .unwrap();

    let root = team
        .add_doc_comment(
            project.id,
            doc.id,
            "@小王 请确认发布前是否要跑全量测试",
            Some("先跑测试"),
            None,
        )
        .unwrap();
    assert!(root.parent_id.is_none());
    assert_eq!(root.quote.as_deref(), Some("先跑测试"));
    assert!(!root.resolved);
    let inbox = team.inbox_for(&wang, true, 20).unwrap();
    assert!(
        inbox
            .iter()
            .any(|item| item.kind == InboxKind::Mentioned
                && item.title.contains("发布流程")),
        "被提及成员应收到收件箱通知，实际：{inbox:?}"
    );

    let reply = team
        .add_doc_comment(
            project.id,
            doc.id,
            "需要，含集成测试",
            Some("忽略我"),
            Some(root.id),
        )
        .unwrap();
    assert_eq!(reply.parent_id, Some(root.id));
    assert!(reply.quote.is_none(), "回复不应带引用片段");

    // 回复的回复仍归到同一个根帖。
    let reply2 = team
        .add_doc_comment(
            project.id,
            doc.id,
            "已记下",
            None,
            Some(reply.id),
        )
        .unwrap();
    assert_eq!(reply2.parent_id, Some(root.id));

    let resolved = team
        .set_doc_comment_resolved(project.id, doc.id, root.id, true)
        .unwrap();
    assert!(resolved.resolved);
    let err = team
        .add_doc_comment(project.id, doc.id, "已解决后还能回复吗", None, Some(root.id))
        .unwrap_err();
    assert!(matches!(err, ServiceError::Invalid(_)), "实际错误：{err}");

    let reopened = team
        .set_doc_comment_resolved(project.id, doc.id, root.id, false)
        .unwrap();
    assert!(!reopened.resolved);
    let updated = team
        .update_doc_comment(project.id, doc.id, reply.id, "需要，含集成测试与回归")
        .unwrap();
    assert_eq!(updated.body, "需要，含集成测试与回归");

    assert_eq!(team.doc_comments(project.id, doc.id).unwrap().len(), 3);
    team.delete_doc_comment(project.id, doc.id, root.id).unwrap();
    assert!(
        team.doc_comments(project.id, doc.id).unwrap().is_empty(),
        "删除根帖应级联删除回复"
    );

    team.delete_project_doc(project.id, doc.id).unwrap();
    assert!(team.store().list_doc_comments(doc.id).unwrap().is_empty());
}
