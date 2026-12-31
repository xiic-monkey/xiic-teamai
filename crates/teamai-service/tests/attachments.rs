//! 任务附件与评论交付物（版本归并、下载、删除与校验）。

use std::sync::Arc;
use std::time::Duration;
use teamai_core::attachment::{
    DeliverableCategory, MAX_ATTACHMENTS_PER_ISSUE, MAX_ATTACHMENT_BYTES,
};
use teamai_service::{NewAttachment, NewIssue, ServiceError, Team, TeamConfig};

fn fixture(name: &str) -> Arc<Team> {
    let dir = std::env::temp_dir().join(format!(
        "teamai-attachments-{name}-{}-{}",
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
fn 附件上传下载删除且评论附件形成交付物版本() {
    let team = fixture("deliverables");
    let issue = team.create_issue(NewIssue::new("带附件的任务")).unwrap();

    let manual = team
        .upload_attachment(
            issue.id,
            None,
            NewAttachment::new("说明.txt", "text/plain", "任务说明".as_bytes().to_vec()),
        )
        .unwrap();
    assert!(manual.comment_id.is_none());
    assert!(manual.url.contains(&manual.id.to_string()));
    assert_eq!(manual.size_bytes, "任务说明".len() as i64);
    assert_eq!(
        team.attachment_data(manual.id).unwrap(),
        "任务说明".as_bytes()
    );
    assert_eq!(team.attachments(issue.id).unwrap().len(), 1);
    assert!(
        team.deliverables(issue.id).unwrap().is_empty(),
        "描述附件是输入，不进入交付物"
    );

    let first = team.comment(issue.id, "第一版报告").unwrap();
    let v1 = team
        .upload_attachment(
            issue.id,
            Some(first.id),
            NewAttachment::new(
                "report.md",
                "text/markdown; charset=utf-8",
                b"# v1".to_vec(),
            ),
        )
        .unwrap();
    let second = team.comment(issue.id, "第二版报告").unwrap();
    let v2 = team
        .upload_attachment(
            issue.id,
            Some(second.id),
            NewAttachment::new("report.md", "TEXT/MARKDOWN", b"# v2".to_vec()),
        )
        .unwrap();
    let image = team
        .upload_attachment(
            issue.id,
            Some(second.id),
            NewAttachment::new("chart.png", "image/png", vec![1, 2, 3]),
        )
        .unwrap();

    let files = team.deliverables(issue.id).unwrap();
    assert_eq!(files.len(), 2);
    assert_eq!(files[0].filename, "chart.png");
    assert_eq!(files[0].category, DeliverableCategory::Image);
    let report = files
        .iter()
        .find(|file| file.filename == "report.md")
        .expect("应有 report.md 交付物");
    assert_eq!(report.category, DeliverableCategory::Document);
    assert_eq!(report.versions.len(), 2);
    assert_eq!(report.latest_version, 2);
    assert_eq!(report.latest.id, v2.id);
    assert_eq!(report.versions[0].id, v1.id);
    assert_eq!(report.versions[0].content_type, "text/markdown");
    assert_eq!(report.versions[1].content_type, "text/markdown");
    assert_eq!(report.latest.size_bytes, 4);

    // 同名但不同类型是另一份交付物。
    let plain = team
        .upload_attachment(
            issue.id,
            Some(second.id),
            NewAttachment::new("report.md", "text/plain", b"plain".to_vec()),
        )
        .unwrap();
    let files = team.deliverables(issue.id).unwrap();
    assert_eq!(files.len(), 3);
    assert!(files.iter().any(|file| file.latest.id == plain.id));

    // 删除评论会级联删掉它名下的附件与版本。
    team.delete_comment(issue.id, first.id).unwrap();
    assert!(team.attachments(issue.id).unwrap().iter().all(|a| a.id != v1.id));
    let report = team
        .deliverables(issue.id)
        .unwrap()
        .into_iter()
        .find(|file| file.filename == "report.md" && file.latest.id == v2.id)
        .expect("仍需保留第二版");
    assert_eq!(report.versions.len(), 1);
    assert_eq!(report.latest_version, 1);
    assert!(report.versions.iter().all(|version| version.id != v1.id));

    let removed = team.delete_attachment(image.id).unwrap();
    assert_eq!(removed.id, image.id);
    assert!(matches!(
        team.attachment_data(image.id),
        Err(ServiceError::NotFound { .. })
    ));

    team.delete_issue(issue.id).unwrap();
    assert_eq!(
        team.store().count_issue_attachments(issue.id).unwrap(),
        0,
        "删除任务应级联清掉附件"
    );
}

#[test]
fn 附件校验与评论附件原子性() {
    let team = fixture("validation");
    let issue = team.create_issue(NewIssue::new("校验附件")).unwrap();
    let other = team.create_issue(NewIssue::new("另一个任务")).unwrap();

    for bad in ["", "a/b.txt", "a\\b.txt", "bad\nname"] {
        let err = team
            .upload_attachment(
                issue.id,
                None,
                NewAttachment::new(bad, "text/plain", b"x".to_vec()),
            )
            .unwrap_err();
        assert!(matches!(err, ServiceError::Invalid(_) | ServiceError::Core(_)), "{bad}: {err}");
    }

    // 空内容类型按文件名推断。
    let guessed = team
        .upload_attachment(
            issue.id,
            None,
            NewAttachment::new("photo.png", "", vec![1]),
        )
        .unwrap();
    assert_eq!(guessed.content_type, "image/png");

    // 超限文件在落库前就被拒绝。
    let err = team
        .upload_attachment(
            issue.id,
            None,
            NewAttachment::new("big.bin", "application/octet-stream", vec![0; MAX_ATTACHMENT_BYTES + 1]),
        )
        .unwrap_err();
    assert!(matches!(err, ServiceError::Invalid(_)));

    // 评论附件先校验全部文件，失败时不留下空评论。
    let before = team.comments(issue.id, 100).unwrap().len();
    let err = team
        .comment_with_attachments(
            issue.id,
            "不该出现的评论",
            vec![
                NewAttachment::new("ok.txt", "text/plain", b"ok".to_vec()),
                NewAttachment::new("../bad.txt", "text/plain", b"bad".to_vec()),
            ],
        )
        .unwrap_err();
    assert!(matches!(
        err,
        ServiceError::Invalid(_) | ServiceError::Core(_)
    ));
    assert_eq!(team.comments(issue.id, 100).unwrap().len(), before);

    let comment = team
        .comment_with_attachments(
            issue.id,
            "带两个附件",
            vec![
                NewAttachment::new("one.txt", "text/plain", b"one".to_vec()),
                NewAttachment::new("two.txt", "text/plain", b"two".to_vec()),
            ],
        )
        .unwrap();
    assert_eq!(team.store().list_comment_attachments(comment.id).unwrap().len(), 2);
    assert_eq!(team.attachments(issue.id).unwrap().len(), 3);

    // 附件必须挂在同一条任务的评论下。
    let other_comment = team.comment(other.id, "另一个任务的评论").unwrap();
    let err = team
        .upload_attachment(
            issue.id,
            Some(other_comment.id),
            NewAttachment::new("wrong.txt", "text/plain", b"x".to_vec()),
        )
        .unwrap_err();
    assert!(matches!(err, ServiceError::NotFound { .. }));

    // 单任务附件数量上限。
    let mut last = None;
    for index in team.store().count_issue_attachments(issue.id).unwrap()..MAX_ATTACHMENTS_PER_ISSUE {
        last = Some(
            team.upload_attachment(
                issue.id,
                None,
                NewAttachment::new(format!("f{index}.txt"), "text/plain", vec![index as u8]),
            )
            .unwrap(),
        );
    }
    assert!(last.is_some());
    let err = team
        .upload_attachment(
            issue.id,
            None,
            NewAttachment::new("overflow.txt", "text/plain", b"x".to_vec()),
        )
        .unwrap_err();
    assert!(matches!(err, ServiceError::Invalid(_)));
}
