//! 附件上传、下载与交付物（评论附件的版本归并）。

use crate::{ServiceError, ServiceResult, Team};
use std::path::Path;
use teamai_core::attachment::{
    Attachment, Deliverable, MAX_ATTACHMENT_BYTES, MAX_ATTACHMENTS_PER_ISSUE,
    collect_deliverables, guess_content_type, normalize_content_type, validate_filename,
};
use teamai_core::event::{DomainEvent, EventKind};
use teamai_core::ids::{AttachmentId, CommentId, IssueId};

/// 一份待上传的附件：文件名、内容类型与字节。
#[derive(Debug, Clone)]
pub struct NewAttachment {
    pub filename: String,
    pub content_type: String,
    pub data: Vec<u8>,
}

impl NewAttachment {
    pub fn new(
        filename: impl Into<String>,
        content_type: impl Into<String>,
        data: Vec<u8>,
    ) -> Self {
        Self {
            filename: filename.into(),
            content_type: content_type.into(),
            data,
        }
    }

    /// 从本地文件读取；文件名取 basename，内容类型按扩展名推断。
    pub fn from_path(path: impl AsRef<Path>) -> ServiceResult<Self> {
        let path = path.as_ref();
        let filename = path
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| !name.trim().is_empty())
            .ok_or_else(|| ServiceError::invalid(format!("无法从路径得到文件名：{}", path.display())))?
            .to_string();
        let metadata = std::fs::metadata(path)
            .map_err(|e| ServiceError::invalid(format!("读取附件失败：{}：{e}", path.display())))?;
        if metadata.len() > MAX_ATTACHMENT_BYTES as u64 {
            return Err(ServiceError::invalid(format!(
                "单个附件不能超过 20MB：{}",
                path.display()
            )));
        }
        let data = std::fs::read(path)
            .map_err(|e| ServiceError::invalid(format!("读取附件失败：{}：{e}", path.display())))?;
        Ok(Self {
            filename: filename.clone(),
            content_type: guess_content_type(&filename).to_string(),
            data,
        })
    }
}

fn normalize_new(file: NewAttachment) -> ServiceResult<(String, String, Vec<u8>)> {
    let filename = file.filename.trim().to_string();
    validate_filename(&filename)?;
    let content_type = if file.content_type.trim().is_empty() {
        guess_content_type(&filename).to_string()
    } else {
        normalize_content_type(&file.content_type)
    };
    if file.data.len() > MAX_ATTACHMENT_BYTES {
        return Err(ServiceError::invalid(format!(
            "单个附件不能超过 {}",
            teamai_core::attachment::format_size(MAX_ATTACHMENT_BYTES as i64)
        )));
    }
    Ok((filename, content_type, file.data))
}

impl Team {
    /// 上传附件。`comment_id` 为空表示挂在任务描述上（输入文件）；
    /// 传评论编号表示该评论的交付物文件。
    pub fn upload_attachment(
        &self,
        issue_id: IssueId,
        comment_id: Option<CommentId>,
        file: NewAttachment,
    ) -> ServiceResult<Attachment> {
        let issue = self.issue(issue_id)?;
        if let Some(comment_id) = comment_id {
            let exists = self
                .store()
                .list_comments(issue.id, 100_000)?
                .iter()
                .any(|comment| comment.id == comment_id);
            if !exists {
                return Err(ServiceError::not_found("评论", comment_id));
            }
        }
        let (filename, content_type, data) = normalize_new(file)?;
        let count = self.store().count_issue_attachments(issue.id)?;
        if count >= MAX_ATTACHMENTS_PER_ISSUE {
            return Err(ServiceError::invalid(format!(
                "一个任务最多保留 {MAX_ATTACHMENTS_PER_ISSUE} 个附件"
            )));
        }
        let attachment = Attachment::new(
            self.workspace().id,
            issue.id,
            comment_id,
            Some(self.me().id),
            filename,
            content_type,
            data.len() as i64,
        );
        attachment.validate()?;
        self.store().insert_attachment(&attachment, &data)?;
        self.publish_issue_updated(issue.id)?;
        Ok(attachment)
    }

    /// 上传前先把所有文件校验完，再创建评论并逐个落附件。
    ///
    /// 这样文件不存在、文件名非法或超限时不会留下一条空评论。
    pub fn comment_with_attachments(
        &self,
        issue_id: IssueId,
        body: impl Into<String>,
        files: Vec<NewAttachment>,
    ) -> ServiceResult<teamai_core::issue::Comment> {
        let issue = self.issue(issue_id)?;
        let body = body.into();
        if body.trim().is_empty() {
            return Err(ServiceError::invalid("评论不能为空"));
        }
        let mut prepared = Vec::with_capacity(files.len());
        for file in files {
            prepared.push(normalize_new(file)?);
        }
        let count = self.store().count_issue_attachments(issue.id)?;
        if count + prepared.len() as i64 > MAX_ATTACHMENTS_PER_ISSUE {
            return Err(ServiceError::invalid(format!(
                "一个任务最多保留 {MAX_ATTACHMENTS_PER_ISSUE} 个附件"
            )));
        }
        let comment = self.comment(issue_id, body)?;
        for (filename, content_type, data) in prepared {
            let attachment = Attachment::new(
                self.workspace().id,
                issue.id,
                Some(comment.id),
                Some(self.me().id),
                filename,
                content_type,
                data.len() as i64,
            );
            attachment.validate()?;
            self.store().insert_attachment(&attachment, &data)?;
        }
        self.publish_issue_updated(issue.id)?;
        Ok(comment)
    }

    /// 某任务上的全部附件（含描述附件与评论附件），按上传顺序。
    pub fn attachments(&self, issue_id: IssueId) -> ServiceResult<Vec<Attachment>> {
        let issue = self.issue(issue_id)?;
        Ok(self.store().list_issue_attachments(issue.id)?)
    }

    /// 交付物：只统计评论附件，同名同内容类型归并为版本。
    pub fn deliverables(&self, issue_id: IssueId) -> ServiceResult<Vec<Deliverable>> {
        let issue = self.issue(issue_id)?;
        let attachments = self.store().list_issue_attachments(issue.id)?;
        Ok(collect_deliverables(&attachments))
    }

    pub fn attachment(&self, id: AttachmentId) -> ServiceResult<Attachment> {
        let attachment = self
            .store()
            .get_attachment(id)?
            .ok_or_else(|| ServiceError::not_found("附件", id))?;
        if attachment.workspace_id != self.workspace().id {
            return Err(ServiceError::not_found("附件", id));
        }
        Ok(attachment)
    }

    pub fn attachment_data(&self, id: AttachmentId) -> ServiceResult<Vec<u8>> {
        let attachment = self.attachment(id)?;
        self.store()
            .attachment_data(attachment.id)?
            .ok_or_else(|| ServiceError::not_found("附件内容", id))
    }

    pub fn delete_attachment(&self, id: AttachmentId) -> ServiceResult<Attachment> {
        let attachment = self.attachment(id)?;
        let allowed = attachment.uploader == Some(self.me().id)
            || self.me().role.can_manage_workspace();
        if !allowed {
            return Err(ServiceError::Forbidden("只能删除自己上传的附件".into()));
        }
        if !self.store().delete_attachment(attachment.id)? {
            return Err(ServiceError::not_found("附件", id));
        }
        self.publish_issue_updated(attachment.issue_id)?;
        Ok(attachment)
    }

    fn publish_issue_updated(&self, issue_id: IssueId) -> ServiceResult<()> {
        self.store().publish(
            DomainEvent::new(
                self.workspace().id,
                EventKind::IssueUpdated { issue: issue_id },
            )
            .with_issue(issue_id),
        )?;
        Ok(())
    }
}
