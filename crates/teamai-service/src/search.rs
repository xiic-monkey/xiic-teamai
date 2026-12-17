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
        self.search_filtered(query, limit, None)
    }

    /// 全局搜索，可按结果类型过滤（issues/docs/chat/comments/projects/agents/skills，逗号分隔）。
    pub fn search_filtered(
        &self,
        query: &str,
        limit: usize,
        kind: Option<&str>,
    ) -> ServiceResult<SearchResults> {
        let query = query.trim();
        if query.is_empty() {
            return Err(ServiceError::invalid("搜索关键词不能为空"));
        }
        let limit = limit.clamp(1, 100);
        let mut want = [true; 7];
        if let Some(raw) = kind.map(str::trim).filter(|s| !s.is_empty()) {
            if raw != "*" && !raw.eq_ignore_ascii_case("all") {
                want = [false; 7];
                for part in raw.split(',') {
                    let index = match part.trim().to_ascii_lowercase().as_str() {
                        "issues" | "issue" | "tasks" | "task" => 0,
                        "docs" | "doc" | "project_docs" => 1,
                        "chat" | "chat_messages" | "messages" => 2,
                        "comments" | "comment" => 3,
                        "projects" | "project" => 4,
                        "agents" | "agent" => 5,
                        "skills" | "skill" => 6,
                        other => {
                            return Err(ServiceError::invalid(format!(
                                "未知搜索类型：{other}（支持 issues/docs/chat/comments/projects/agents/skills）"
                            )));
                        }
                    };
                    want[index] = true;
                }
            }
        }
        let needle = query.to_lowercase();
        let hit = |text: &str| text.to_lowercase().contains(&needle);
        let projects = self.projects()?;
        let labels = self.labels()?;
        let members = self.members()?;
        let squads = self.squads()?;

        let mut issues = Vec::new();
        let mut comments = Vec::new();
        for issue in self.issues(&teamai_store::IssueFilter::default())? {
            let key = projects
                .iter()
                .find(|p| Some(p.id) == issue.project_id)
                .map(|p| p.issue_key(issue.number))
                .unwrap_or_else(|| format!("#{}", issue.number));
            let key_hit = hit(&key) || hit(&format!("#{}", issue.number));
            let project_hit = issue
                .project_id
                .and_then(|pid| projects.iter().find(|p| p.id == pid))
                .is_some_and(|p| hit(&p.name));
            let label_hit = issue.labels.iter().any(|id| {
                labels
                    .iter()
                    .find(|l| l.id == *id)
                    .is_some_and(|l| hit(&l.name))
            });
            let assignee_hit = issue
                .assignee
                .and_then(|id| members.iter().find(|m| m.id == id))
                .is_some_and(|m| hit(&m.name));
            let squad_hit = issue
                .squad_id
                .and_then(|id| squads.iter().find(|s| s.id == id))
                .is_some_and(|s| hit(&s.name));
            if issues.len() < limit
                && (hit(&issue.title)
                    || hit(&issue.body)
                    || key_hit
                    || project_hit
                    || label_hit
                    || assignee_hit
                    || squad_hit)
            {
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

        let mut projects: Vec<Project> = projects
            .iter()
            .filter(|p| hit(&p.name) || hit(&p.key) || hit(&p.description))
            .take(limit)
            .cloned()
            .collect();
        let mut agents: Vec<Agent> = self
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
        let mut skills: Vec<Skill> = self
            .skills()?
            .into_iter()
            .filter(|s| hit(&s.name) || hit(&s.description) || hit(&s.body))
            .take(limit)
            .collect();

        if !want[0] {
            issues.clear();
        }
        if !want[1] {
            docs.clear();
        }
        if !want[2] {
            chat_messages.clear();
        }
        if !want[3] {
            comments.clear();
        }
        if !want[4] {
            projects.clear();
        }
        if !want[5] {
            agents.clear();
        }
        if !want[6] {
            skills.clear();
        }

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
