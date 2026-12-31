//! 文档讨论：根帖、回复、解决/重新打开，以及 @ 提及收件箱通知。

use crate::{ServiceError, ServiceResult, Team};
use teamai_core::collab::{InboxItem, InboxKind};
use teamai_core::doc::{
    DocComment, MAX_DOC_COMMENT_CHARS, MAX_DOC_QUOTE_CHARS,
};
use teamai_core::ids::{DocCommentId, DocId, ProjectId};
use teamai_core::project::ProjectDoc;
use teamai_core::time::now_ms;

impl Team {
    pub fn doc_comments(
        &self,
        project_id: ProjectId,
        doc_id: DocId,
    ) -> ServiceResult<Vec<DocComment>> {
        let doc = self.project_doc(project_id, doc_id)?;
        Ok(self.store().list_doc_comments(doc.id)?)
    }

    pub fn doc_comment(
        &self,
        project_id: ProjectId,
        doc_id: DocId,
        id: DocCommentId,
    ) -> ServiceResult<DocComment> {
        let doc = self.project_doc(project_id, doc_id)?;
        self.find_doc_comment(doc.id, id)
    }

    /// 在文档上发起讨论或回复某个讨论；回复根帖下面，引用只保留在根帖上。
    pub fn add_doc_comment(
        &self,
        project_id: ProjectId,
        doc_id: DocId,
        body: impl Into<String>,
        quote: Option<&str>,
        parent_id: Option<DocCommentId>,
    ) -> ServiceResult<DocComment> {
        let doc = self.project_doc(project_id, doc_id)?;
        let body = body.into().trim().to_string();
        if body.is_empty() {
            return Err(ServiceError::invalid("文档评论不能为空"));
        }
        if body.chars().count() > MAX_DOC_COMMENT_CHARS {
            return Err(ServiceError::invalid(format!(
                "文档评论最多 {MAX_DOC_COMMENT_CHARS} 字"
            )));
        }
        let quote = quote
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_string);
        if let Some(text) = &quote
            && text.chars().count() > MAX_DOC_QUOTE_CHARS
        {
            return Err(ServiceError::invalid(format!(
                "引用片段最多 {MAX_DOC_QUOTE_CHARS} 字"
            )));
        }
        let root = match parent_id {
            Some(id) => {
                let parent = self.find_doc_comment(doc.id, id)?;
                let root = if parent.parent_id.is_some() {
                    let root_id = parent.parent_id.expect("回复必挂在根帖下");
                    self.find_doc_comment(doc.id, root_id)?
                } else {
                    parent
                };
                if root.resolved {
                    return Err(ServiceError::invalid("讨论已解决，请重新打开后再回复"));
                }
                Some(root.id)
            }
            None => None,
        };
        let is_reply = root.is_some();
        let comment = DocComment::new(
            doc.id,
            root,
            Some(self.me().id),
            body,
            if is_reply { None } else { quote },
        );
        self.store().insert_doc_comment(&comment)?;
        self.notify_doc_mentions(&doc, &comment)?;
        Ok(comment)
    }

    pub fn update_doc_comment(
        &self,
        project_id: ProjectId,
        doc_id: DocId,
        id: DocCommentId,
        body: impl Into<String>,
    ) -> ServiceResult<DocComment> {
        let doc = self.project_doc(project_id, doc_id)?;
        let mut comment = self.find_doc_comment(doc.id, id)?;
        self.ensure_doc_comment_author(&comment, "只能修改自己的文档评论")?;
        let body = body.into().trim().to_string();
        if body.is_empty() {
            return Err(ServiceError::invalid("文档评论不能为空"));
        }
        if body.chars().count() > MAX_DOC_COMMENT_CHARS {
            return Err(ServiceError::invalid(format!(
                "文档评论最多 {MAX_DOC_COMMENT_CHARS} 字"
            )));
        }
        comment.body = body;
        comment.updated_at = now_ms();
        self.store().update_doc_comment(&comment)?;
        Ok(comment)
    }

    pub fn delete_doc_comment(
        &self,
        project_id: ProjectId,
        doc_id: DocId,
        id: DocCommentId,
    ) -> ServiceResult<()> {
        let doc = self.project_doc(project_id, doc_id)?;
        let comment = self.find_doc_comment(doc.id, id)?;
        self.ensure_doc_comment_author(&comment, "只能删除自己的文档评论")?;
        if !self.store().delete_doc_comment(comment.id)? {
            return Err(ServiceError::not_found("文档评论", id));
        }
        Ok(())
    }

    /// 解决或重新打开一个文档讨论；回复不能单独解决，需操作根帖。
    pub fn set_doc_comment_resolved(
        &self,
        project_id: ProjectId,
        doc_id: DocId,
        id: DocCommentId,
        resolved: bool,
    ) -> ServiceResult<DocComment> {
        let doc = self.project_doc(project_id, doc_id)?;
        let mut comment = self.find_doc_comment(doc.id, id)?;
        if !comment.is_root() {
            return Err(ServiceError::invalid("只能解决或重新打开讨论根帖"));
        }
        if comment.resolved != resolved {
            comment.resolved = resolved;
            comment.updated_at = now_ms();
            self.store().update_doc_comment(&comment)?;
        }
        Ok(comment)
    }

    fn find_doc_comment(
        &self,
        doc_id: DocId,
        id: DocCommentId,
    ) -> ServiceResult<DocComment> {
        self.store()
            .get_doc_comment(id)?
            .filter(|comment| comment.doc_id == doc_id)
            .ok_or_else(|| ServiceError::not_found("文档评论", id))
    }

    fn ensure_doc_comment_author(
        &self,
        comment: &DocComment,
        message: &str,
    ) -> ServiceResult<()> {
        let allowed = comment.author == Some(self.me().id)
            || self.me().role.can_manage_workspace();
        if !allowed {
            return Err(ServiceError::Forbidden(message.into()));
        }
        Ok(())
    }

    fn notify_doc_mentions(&self, doc: &ProjectDoc, comment: &DocComment) -> ServiceResult<()> {
        let members = self.members()?;
        let mentioned = comment.mentions(&members);
        let preview: String = comment
            .body
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(40)
            .collect();
        for member_id in mentioned {
            if member_id == self.me().id {
                continue;
            }
            let Some(member) = members.iter().find(|member| member.id == member_id) else {
                continue;
            };
            if !self
                .member_can_access_project(member, doc.project_id, false)
                .unwrap_or(false)
            {
                continue;
            }
            self.deliver_inbox(
                InboxItem::new(
                    self.workspace().id,
                    member_id,
                    InboxKind::Mentioned,
                    format!(
                        "{} 在文档「{}」里提到了你：{preview}",
                        self.me().name,
                        doc.title
                    ),
                ),
            )?;
        }
        Ok(())
    }
}
