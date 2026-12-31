//! 任务附件与交付物。
//!
//! 附件是上传到任务描述或某条评论上的文件；评论里的附件构成交付物：
//! 同名、同内容类型的再次上传是同一个交付物的新版本，而不是新条目。

use crate::error::{CoreError, CoreResult};
use crate::ids::{AttachmentId, CommentId, IssueId, MemberId, WorkspaceId};
use crate::time::now_ms;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// 单个附件大小上限（20MB）。
pub const MAX_ATTACHMENT_BYTES: usize = 20 * 1024 * 1024;
/// 单个任务下最多保留的附件数量。
pub const MAX_ATTACHMENTS_PER_ISSUE: i64 = 100;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Attachment {
    pub id: AttachmentId,
    pub workspace_id: WorkspaceId,
    pub issue_id: IssueId,
    /// 为空的附件挂在任务描述上是「输入」；挂在评论下才是交付物。
    pub comment_id: Option<CommentId>,
    pub uploader: Option<MemberId>,
    pub filename: String,
    pub content_type: String,
    pub size_bytes: i64,
    /// 稳定的下载路径（HTTP 服务上可直接 GET）。
    pub url: String,
    pub created_at: i64,
}

impl Attachment {
    pub fn new(
        workspace_id: WorkspaceId,
        issue_id: IssueId,
        comment_id: Option<CommentId>,
        uploader: Option<MemberId>,
        filename: impl Into<String>,
        content_type: impl Into<String>,
        size_bytes: i64,
    ) -> Self {
        let id = AttachmentId::new();
        Self {
            id,
            workspace_id,
            issue_id,
            comment_id,
            uploader,
            filename: filename.into(),
            content_type: content_type.into(),
            size_bytes,
            url: attachment_url(id),
            created_at: now_ms(),
        }
    }

    pub fn validate(&self) -> CoreResult<()> {
        validate_filename(&self.filename)?;
        if normalize_content_type(&self.content_type).is_empty() {
            return Err(CoreError::invalid("附件内容类型不能为空"));
        }
        if self.size_bytes < 0 || self.size_bytes as usize > MAX_ATTACHMENT_BYTES {
            return Err(CoreError::invalid(format!(
                "单个附件不能超过 {}",
                format_size(MAX_ATTACHMENT_BYTES as i64)
            )));
        }
        Ok(())
    }

    pub fn is_deliverable_source(&self) -> bool {
        self.comment_id.is_some()
    }

    pub fn size_label(&self) -> String {
        format_size(self.size_bytes)
    }
}

pub fn attachment_url(id: AttachmentId) -> String {
    format!("/api/attachments/{id}/download")
}

pub fn validate_filename(filename: &str) -> CoreResult<()> {
    let name = filename.trim();
    if name.is_empty() {
        return Err(CoreError::invalid("附件文件名不能为空"));
    }
    if name.chars().count() > 200 {
        return Err(CoreError::invalid("附件文件名最多 200 字"));
    }
    if name.chars().any(|c| c.is_control()) {
        return Err(CoreError::invalid("附件文件名不能包含控制字符"));
    }
    if name.contains('/') || name.contains('\\') {
        return Err(CoreError::invalid("附件文件名只能写文件名，不能带路径"));
    }
    Ok(())
}

/// 归一化内容类型：去参数、转小写；未知类型落到二进制流。
pub fn normalize_content_type(raw: &str) -> String {
    let base = raw
        .trim()
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    if base.is_empty() {
        "application/octet-stream".into()
    } else {
        base
    }
}

pub fn guess_content_type(filename: &str) -> &'static str {
    let ext = filename
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "bmp" => "image/bmp",
        "mp4" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "pdf" => "application/pdf",
        "md" | "markdown" => "text/markdown",
        "txt" | "log" => "text/plain",
        "csv" => "text/csv",
        "json" => "application/json",
        "html" | "htm" => "text/html",
        "xml" => "application/xml",
        "zip" => "application/zip",
        "tar" => "application/x-tar",
        "gz" => "application/gzip",
        "doc" => "application/msword",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xls" => "application/vnd.ms-excel",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "ppt" => "application/vnd.ms-powerpoint",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "rs" => "text/x-rust",
        "py" => "text/x-python",
        "js" => "text/javascript",
        "ts" => "text/typescript",
        "go" => "text/x-go",
        _ => "application/octet-stream",
    }
}

pub fn format_size(bytes: i64) -> String {
    let bytes = bytes.max(0);
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let kb = bytes as f64 / 1024.0;
    if kb < 1024.0 {
        return format!("{kb:.1} KB");
    }
    let mb = kb / 1024.0;
    if mb < 1024.0 {
        return format!("{mb:.1} MB");
    }
    format!("{:.1} GB", mb / 1024.0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliverableCategory {
    Image,
    Document,
    Video,
    Other,
}

impl DeliverableCategory {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Image => "图片",
            Self::Document => "文档",
            Self::Video => "视频",
            Self::Other => "其他",
        }
    }
}

/// 一个交付物：同一文件名 + 内容类型的所有上传版本（旧 → 新）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Deliverable {
    pub key: String,
    pub filename: String,
    pub content_type: String,
    pub category: DeliverableCategory,
    pub versions: Vec<Attachment>,
    pub latest: Attachment,
    /// `latest` 在 `versions` 中是第几个版本（1 起）。
    pub latest_version: usize,
}

/// 同名同内容类型的附件归为一组版本，按最新上传倒序返回。
///
/// 传入列表的顺序会被当作上传顺序（存储层按 `created_at, rowid` 返回）；
/// 任务描述上的附件是输入，不参与交付物。
pub fn collect_deliverables(attachments: &[Attachment]) -> Vec<Deliverable> {
    let mut grouped: BTreeMap<String, (Vec<Attachment>, usize)> = BTreeMap::new();
    for (index, attachment) in attachments.iter().enumerate() {
        if !attachment.is_deliverable_source() {
            continue;
        }
        let key = deliverable_key(attachment);
        let entry = grouped
            .entry(key)
            .or_insert_with(|| (Vec::new(), index));
        entry.0.push(attachment.clone());
        entry.1 = index;
    }
    let mut ordered: Vec<(usize, Deliverable)> = grouped
        .into_iter()
        .map(|(key, (versions, last_index))| {
            let latest = versions.last().cloned().expect("版本列表非空");
            let latest_version = versions.len();
            let category = deliverable_category(&latest.content_type, &latest.filename);
            (
                last_index,
                Deliverable {
                    key,
                    filename: latest.filename.clone(),
                    content_type: latest.content_type.clone(),
                    category,
                    versions,
                    latest,
                    latest_version,
                },
            )
        })
        .collect();
    ordered.sort_by(|a, b| b.0.cmp(&a.0));
    ordered.into_iter().map(|(_, file)| file).collect()
}

pub fn deliverable_key(attachment: &Attachment) -> String {
    format!(
        "{}\u{0}{}",
        normalize_content_type(&attachment.content_type),
        attachment.filename.trim()
    )
}

pub fn deliverable_category(content_type: &str, filename: &str) -> DeliverableCategory {
    let content_type = normalize_content_type(content_type);
    if content_type.starts_with("image/") {
        return DeliverableCategory::Image;
    }
    if content_type.starts_with("video/") {
        return DeliverableCategory::Video;
    }
    if is_document_file(&content_type, filename) {
        DeliverableCategory::Document
    } else {
        DeliverableCategory::Other
    }
}

fn is_document_file(content_type: &str, filename: &str) -> bool {
    if matches!(
        content_type,
        "application/pdf"
            | "text/plain"
            | "text/markdown"
            | "application/rtf"
            | "application/msword"
            | "application/vnd.ms-excel"
            | "application/vnd.ms-powerpoint"
    ) || content_type.contains("wordprocessingml")
        || content_type.contains("spreadsheetml")
        || content_type.contains("presentationml")
    {
        return true;
    }
    let ext = filename
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .unwrap_or_default();
    matches!(
        ext.as_str(),
        "pdf" | "txt" | "md" | "markdown" | "rtf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attachment(index: usize, name: &str, content_type: &str) -> Attachment {
        let mut a = Attachment::new(
            WorkspaceId::new(),
            IssueId::new(),
            Some(CommentId::new()),
            None,
            name,
            content_type,
            index as i64,
        );
        a.created_at = index as i64;
        a
    }

    #[test]
    fn 同名同类型归为版本并按最新排序() {
        let mut description = attachment(0, "report.md", "text/markdown");
        description.comment_id = None;
        let list = vec![
            description,
            attachment(1, "report.md", "text/markdown; charset=utf-8"),
            attachment(2, "diagram.png", "image/png"),
            attachment(3, "report.md", "text/plain"),
            attachment(4, "report.md", "text/markdown"),
        ];
        let files = collect_deliverables(&list);
        assert_eq!(files.len(), 3, "描述附件不计入，类型不同的 report 分成两份");
        let report = files
            .iter()
            .find(|file| file.filename == "report.md" && file.category == DeliverableCategory::Document)
            .unwrap();
        assert_eq!(report.versions.len(), 2);
        assert_eq!(report.latest_version, 2);
        assert_eq!(report.latest.created_at, 4);
        assert_eq!(report.category, DeliverableCategory::Document);
        assert_eq!(files[0].filename, "report.md", "最新上传的交付物排在前面");
        assert_eq!(files[0].latest.created_at, 4);
        assert_eq!(files[1].latest.created_at, 3, "第二新的是不同类型的 report");
        assert_eq!(files[2].filename, "diagram.png");
        assert_eq!(files[2].category, DeliverableCategory::Image);
    }

    #[test]
    fn 文件名校验内容类型与大小显示() {
        assert!(validate_filename("").is_err());
        assert!(validate_filename("a/b.txt").is_err());
        assert!(validate_filename("bad\nname").is_err());
        assert!(validate_filename("报告 2026.pdf").is_ok());
        assert_eq!(normalize_content_type("TEXT/Markdown; charset=UTF-8"), "text/markdown");
        assert_eq!(guess_content_type("图表.PNG"), "image/png");
        assert_eq!(guess_content_type("run.sh"), "application/octet-stream");
        assert_eq!(format_size(18), "18 B");
        assert_eq!(format_size(2048), "2.0 KB");
        assert_eq!(format_size(3 * 1024 * 1024), "3.0 MB");
    }
}
