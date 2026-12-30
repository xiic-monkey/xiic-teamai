//! 用量分析：按智能体与按任务聚合。

use crate::{ServiceResult, Team};
use teamai_core::ids::IssueId;
use teamai_core::usage::{AgentUsage, IssueUsage, Usage};

impl Team {
    /// 每个智能体的累计用量，按 token 总量从高到低；没有运行的也列出（用量为 0）。
    pub fn usage_by_agent(&self) -> ServiceResult<Vec<AgentUsage>> {
        let recorded = self.store().agent_usage(self.workspace().id)?;
        let mut out: Vec<AgentUsage> = self
            .agents()?
            .into_iter()
            .map(|agent| {
                let usage = recorded
                    .iter()
                    .find(|(id, _)| *id == agent.id)
                    .map(|(_, u)| *u)
                    .unwrap_or_default();
                AgentUsage {
                    agent_id: agent.id,
                    name: agent.name,
                    usage,
                }
            })
            .collect();
        out.sort_by(|a, b| {
            b.usage
                .total_tokens()
                .cmp(&a.usage.total_tokens())
                .then_with(|| a.name.cmp(&b.name))
        });
        Ok(out)
    }

    /// 有运行记录的任务按 token 总量从高到低，最多返回 `limit` 条。
    pub fn usage_by_issue(&self, limit: usize) -> ServiceResult<Vec<IssueUsage>> {
        let recorded = self.store().issue_usage(self.workspace().id)?;
        let mut out = Vec::new();
        for (issue_id, usage) in recorded {
            if let Some(issue) = self.store().get_issue(issue_id)? {
                // 私聊隐藏任务只计入总用量与智能体用量，不暴露成任务排行。
                if issue.hidden {
                    continue;
                }
                out.push(IssueUsage {
                    issue_id,
                    key: self.branch_key(&issue),
                    title: issue.title,
                    usage,
                });
            }
        }
        out.sort_by(|a, b| {
            b.usage
                .total_tokens()
                .cmp(&a.usage.total_tokens())
                .then_with(|| a.key.cmp(&b.key))
        });
        out.truncate(limit);
        Ok(out)
    }

    pub fn issue_usage(&self, issue_id: IssueId) -> ServiceResult<Usage> {
        let _ = self.issue(issue_id)?;
        Ok(self.store().issue_usage_one(issue_id)?)
    }
}
