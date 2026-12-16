//! 全局搜索：任务标题/正文、项目文档、聊天消息。

use serde::{Deserialize, Serialize};
use teamai_core::automation::ChatMessage;
use teamai_core::ids::ChatThreadId;
use teamai_core::issue::Issue;
use teamai_core::project::ProjectDoc;

use crate::{ServiceError, ServiceResult, Team};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchResults {
    pub query: String,
    pub total: usize,
    pub issues: Vec<SearchIssueHit>,
    pub docs: Vec<SearchDocHit>,
    pub chat_messages: Vec<SearchChatHit>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchIssueHit {
    pub key: String,
    pub issue: Issue,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchDocHit {
    pub project_key: String,
    pub project_name: String,
    pub doc: ProjectDoc,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchChatHit {
    pub thread_id: ChatThreadId,
    pub thread_title: String,
    pub message: ChatMessage,
}

impl Team {
    pub fn search(&self, query: &str, limit: usize) -> ServiceResult<SearchResults> {
        let query = query.trim();
        if query.is_empty() {
            return Err(ServiceError::invalid("搜索关键词不能为空"));
        }
        let limit = limit.clamp(1, 100);
        let needle = query.to_lowercase();
        let hit = |text: &str| text.to_lowercase().contains(&needle);
        let projects = self.projects()?;

        let mut issues = Vec::new();
        for issue in self.issues(&teamai_store::IssueFilter::default())? {
            if issues.len() >= limit {
                break;
            }
            if hit(&issue.title) || hit(&issue.body) {
                let key = projects
                    .iter()
                    .find(|p| Some(p.id) == issue.project_id)
                    .map(|p| p.issue_key(issue.number))
                    .unwrap_or_else(|| format!("#{}", issue.number));
                issues.push(SearchIssueHit { key, issue });
            }
        }

        let mut docs = Vec::new();
        'docs: for project in &projects {
            for doc in self.project_docs(project.id)? {
                if docs.len() >= limit {
                    break 'docs;
                }
                if hit(&doc.title) || hit(&doc.body) {
                    docs.push(SearchDocHit {
                        project_key: project.key.clone(),
                        project_name: project.name.clone(),
                        doc,
                    });
                }
            }
        }

        let mut chat_messages = Vec::new();
        'chats: for thread in self.threads()? {
            for message in self.messages(thread.id, 500)? {
                if chat_messages.len() >= limit {
                    break 'chats;
                }
                if hit(&message.body) {
                    chat_messages.push(SearchChatHit {
                        thread_id: thread.id,
                        thread_title: thread.title.clone(),
                        message,
                    });
                }
            }
        }

        let total = issues.len() + docs.len() + chat_messages.len();
        Ok(SearchResults {
            query: query.to_string(),
            total,
            issues,
            docs,
            chat_messages,
        })
    }
}
