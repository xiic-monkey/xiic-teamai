//! 全局搜索：任务标题/正文、项目文档、聊天消息。

use serde::{Deserialize, Serialize};
use teamai_core::agent::Agent;
use teamai_core::automation::ChatMessage;
use teamai_core::ids::{ChatThreadId, IssueId};
use teamai_core::issue::{Comment, Issue};
use teamai_core::org::Skill;
use teamai_core::project::Project;
use teamai_core::project::ProjectDoc;

use crate::{ServiceError, ServiceResult, Team};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchResults {
    pub query: String,
    pub total: usize,
    pub issues: Vec<SearchIssueHit>,
    pub docs: Vec<SearchDocHit>,
    pub chat_messages: Vec<SearchChatHit>,
    pub comments: Vec<SearchCommentHit>,
    pub projects: Vec<Project>,
    pub agents: Vec<Agent>,
    pub skills: Vec<Skill>,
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchCommentHit {
    pub issue_id: IssueId,
    pub issue_key: String,
    pub issue_title: String,
    pub comment: Comment,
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
        let mut comments = Vec::new();
        for issue in self.issues(&teamai_store::IssueFilter::default())? {
            let key = projects
                .iter()
                .find(|p| Some(p.id) == issue.project_id)
                .map(|p| p.issue_key(issue.number))
                .unwrap_or_else(|| format!("#{}", issue.number));
            if issues.len() < limit && (hit(&issue.title) || hit(&issue.body)) {
                issues.push(SearchIssueHit {
                    key: key.clone(),
                    issue: issue.clone(),
                });
            }
            if comments.len() < limit {
                for comment in self.comments(issue.id, 200)? {
                    if comments.len() >= limit {
                        break;
                    }
                    if hit(&comment.body) {
                        comments.push(SearchCommentHit {
                            issue_id: issue.id,
                            issue_key: key.clone(),
                            issue_title: issue.title.clone(),
                            comment,
                        });
                    }
                }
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

        let projects: Vec<Project> = projects
            .iter()
            .filter(|p| hit(&p.name) || hit(&p.key) || hit(&p.description))
            .take(limit)
            .cloned()
            .collect();
        let agents: Vec<Agent> = self
            .agents()?
            .into_iter()
            .filter(|a| {
                hit(&a.name)
                    || hit(&a.provider)
                    || hit(&a.system_prompt)
                    || a.model.as_deref().is_some_and(hit)
            })
            .take(limit)
            .collect();
        let skills: Vec<Skill> = self
            .skills()?
            .into_iter()
            .filter(|s| hit(&s.name) || hit(&s.description) || hit(&s.body))
            .take(limit)
            .collect();

        let total = issues.len()
            + docs.len()
            + chat_messages.len()
            + comments.len()
            + projects.len()
            + agents.len()
            + skills.len();
        Ok(SearchResults {
            query: query.to_string(),
            total,
            issues,
            docs,
            chat_messages,
            comments,
            projects,
            agents,
            skills,
        })
    }
}
