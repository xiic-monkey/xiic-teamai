//! 文档协同：版本历史与文档讨论。

use crate::ids::{DocCommentId, DocId, MemberId};
use crate::project::ProjectDoc;
use crate::time::now_ms;
use serde::{Deserialize, Serialize};

/// 单条讨论引用片段的最大长度（字符数）。
pub const MAX_DOC_QUOTE_CHARS: usize = 4_000;
/// 单条文档评论正文的最大长度（字符数）。
pub const MAX_DOC_COMMENT_CHARS: usize = 20_000;
/// 版本说明最大长度（字符数）。
pub const MAX_DOC_REVISION_NOTE_CHARS: usize = 200;

/// 文档某个版本的完整快照。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocRevision {
    pub doc_id: DocId,
    pub revision: i64,
    pub title: String,
    pub body: String,
    pub author: Option<MemberId>,
    /// 版本说明，例如「创建」「回滚到 v2」或仓库同步。
    pub note: String,
    pub created_at: i64,
}

impl DocRevision {
    pub fn new(doc: &ProjectDoc, author: Option<MemberId>, note: impl Into<String>) -> Self {
        Self {
            doc_id: doc.id,
            revision: doc.revision,
            title: doc.title.clone(),
            body: doc.body.clone(),
            author,
            note: note.into(),
            created_at: doc.updated_at,
        }
    }
}

/// 文档上的一条讨论或回复。
///
/// `parent_id` 为空的是讨论根帖；回复挂在根帖下。`quote` 只对根帖有意义，
/// 用来标记评论针对的正文片段。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocComment {
    pub id: DocCommentId,
    pub doc_id: DocId,
    pub parent_id: Option<DocCommentId>,
    pub author: Option<MemberId>,
    pub body: String,
    pub quote: Option<String>,
    /// 仅根帖使用：讨论是否已解决。
    pub resolved: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

impl DocComment {
    pub fn new(
        doc_id: DocId,
        parent_id: Option<DocCommentId>,
        author: Option<MemberId>,
        body: impl Into<String>,
        quote: Option<String>,
    ) -> Self {
        let now = now_ms();
        Self {
            id: DocCommentId::new(),
            doc_id,
            parent_id,
            author,
            body: body.into(),
            quote,
            resolved: false,
            created_at: now,
            updated_at: now,
        }
    }

    pub fn is_root(&self) -> bool {
        self.parent_id.is_none()
    }

    /// 正文里被 `@` 到的成员。
    pub fn mentions(&self, members: &[crate::org::Member]) -> Vec<MemberId> {
        let mut out: Vec<MemberId> = Vec::new();
        for member in members {
            let needle = format!("@{}", member.name);
            if self.body.contains(&needle) && !out.contains(&member.id) {
                out.push(member.id);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::{ProjectId, WorkspaceId};
    use crate::org::{Member, Role};

    #[test]
    fn 文档评论提及按成员名匹配() {
        let ws = WorkspaceId::new();
        let alice = Member::human(ws, "alice", None, Role::Member);
        let bob = Member::human(ws, "bob", None, Role::Member);
        let doc_id = DocId::new();
        let root = DocComment::new(
            doc_id,
            None,
            Some(alice.id),
            "@bob 这段约定需要确认",
            Some("约定".into()),
        );
        assert!(root.is_root());
        assert_eq!(root.mentions(&[alice.clone(), bob.clone()]), vec![bob.id]);
    }

    #[test]
    fn 文档版本快照记录当前版本号与更新时间() {
        let doc = ProjectDoc::new(ProjectId::new(), "约定", "正文");
        let revision = DocRevision::new(&doc, None, "创建");
        assert_eq!(revision.revision, 1);
        assert_eq!(revision.created_at, doc.updated_at);
        assert_eq!(revision.note, "创建");
    }
}
