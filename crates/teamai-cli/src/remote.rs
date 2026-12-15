//! 远程后端：把 `teamai --server <URL>` 的读写都走 HTTP。
//!
//! 只做一件事——把 `Team` 的调用换成对应的接口请求。
//! 返回值仍是同一个 `teamai-core` 结构体，所以渲染、查找、提示信息全都复用，
//! 不会出现「本机一个说法、远程另一个说法」。
//!
//! `reqwest::Client` 必须关掉代理继承：本机 Clash 之类的全局代理会把
//! `127.0.0.1:8787` 也绕进去，报 `Connection refused`。

use std::time::Duration;

use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use teamai_core::agent::Agent;
use teamai_core::automation::{ChatMessage, ChatThread};
use teamai_core::collab::InboxItem;
use teamai_core::exec::{ReviewVerdict, Run, RunLogEntry};
use teamai_core::ids::{AgentId, ChatThreadId, IssueId, MemberId, RunId, SquadId};
use teamai_core::issue::{Activity, Comment, Issue};
use teamai_core::org::{Member, Squad};
use teamai_core::project::Project;
use teamai_core::usage::Usage;
use teamai_core::workflow::{StateCategory, WorkflowState};
use teamai_service::NewIssue;
use teamai_store::IssueFilter;

use crate::CliResult;

pub struct Remote {
    base: String,
    token: String,
    client: reqwest::Client,
    rt: tokio::runtime::Runtime,
}

impl Remote {
    pub fn new(server: &str, token: &str) -> CliResult<Self> {
        let base = server.trim().trim_end_matches('/').to_string();
        if base.is_empty() {
            return Err("--server 需要一个地址，例如 http://127.0.0.1:8787".into());
        }
        let token = token.trim().to_string();
        if token.is_empty() {
            return Err("--server 模式需要令牌：加 --token，或设环境变量 TEAMAI_TOKEN".into());
        }
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(30))
            .build()?;
        let rt = tokio::runtime::Runtime::new()?;
        Ok(Self {
            base,
            token,
            client,
            rt,
        })
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    fn auth(&self, rb: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        rb.bearer_auth(&self.token)
    }

    fn block<T>(&self, fut: impl std::future::Future<Output = CliResult<T>>) -> CliResult<T> {
        self.rt.block_on(fut)
    }

    async fn text_of(res: reqwest::Response) -> CliResult<String> {
        let status = res.status();
        let text = res.text().await?;
        if !status.is_success() {
            let message = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|v| v["error"].as_str().map(str::to_string))
                .unwrap_or(text);
            return Err(format!("服务端 {}：{message}", status.as_u16()).into());
        }
        Ok(text)
    }

    async fn decode<T: DeserializeOwned>(res: reqwest::Response) -> CliResult<T> {
        let text = Self::text_of(res).await?;
        Ok(serde_json::from_str(&text)?)
    }

    async fn get<T: DeserializeOwned>(&self, path: &str) -> CliResult<T> {
        let res = self.auth(self.client.get(self.url(path))).send().await?;
        Self::decode(res).await
    }

    async fn post<T: DeserializeOwned>(&self, path: &str, body: Value) -> CliResult<T> {
        let res = self
            .auth(self.client.post(self.url(path)))
            .json(&body)
            .send()
            .await?;
        Self::decode(res).await
    }

    async fn patch<T: DeserializeOwned>(&self, path: &str, body: Value) -> CliResult<T> {
        let res = self
            .auth(self.client.patch(self.url(path)))
            .json(&body)
            .send()
            .await?;
        Self::decode(res).await
    }

    async fn delete<T: DeserializeOwned>(&self, path: &str) -> CliResult<T> {
        let res = self.auth(self.client.delete(self.url(path))).send().await?;
        Self::decode(res).await
    }

    // ------------------------------------------------------------ 元数据

    pub fn states(&self) -> CliResult<Vec<WorkflowState>> {
        self.block(self.get("/api/states"))
    }

    pub fn members(&self) -> CliResult<Vec<Member>> {
        self.block(self.get("/api/members"))
    }

    pub fn projects(&self) -> CliResult<Vec<Project>> {
        self.block(self.get("/api/projects"))
    }

    pub fn agents(&self) -> CliResult<Vec<Agent>> {
        self.block(self.get("/api/agents"))
    }

    pub fn labels(&self) -> CliResult<Vec<teamai_core::issue::Label>> {
        self.block(self.get("/api/labels"))
    }

    pub fn skills(&self) -> CliResult<Vec<teamai_core::org::Skill>> {
        self.block(self.get("/api/skills"))
    }

    pub fn squads(&self) -> CliResult<Vec<Squad>> {
        self.block(self.get("/api/squads"))
    }

    // ------------------------------------------------------------ 管理对象

    pub fn create_agent(
        &self,
        name: &str,
        provider: &str,
        model: Option<String>,
        system_prompt: Option<String>,
        max_concurrency: Option<u32>,
    ) -> CliResult<Agent> {
        let body = json!({
            "name": name,
            "provider": provider,
            "model": model,
            "system_prompt": system_prompt.unwrap_or_default(),
            "max_concurrency": max_concurrency,
        });
        self.block(self.post("/api/agents", body))
    }

    pub fn delete_agent(&self, id: AgentId) -> CliResult<()> {
        let fut = async {
            let res = self
                .auth(self.client.delete(self.url(&format!("/api/agents/{id}"))))
                .send()
                .await?;
            let _ = Self::text_of(res).await?;
            Ok(())
        };
        self.block(fut)
    }

    pub fn create_project(
        &self,
        name: &str,
        key: &str,
        repo_url: Option<String>,
    ) -> CliResult<Project> {
        let body = json!({
            "name": name,
            "key": key,
            "repo_url": repo_url,
        });
        self.block(self.post("/api/projects", body))
    }

    pub fn create_label(&self, name: &str, color: &str) -> CliResult<teamai_core::issue::Label> {
        let body = json!({ "name": name, "color": color });
        self.block(self.post("/api/labels", body))
    }

    pub fn delete_label(&self, id: teamai_core::ids::LabelId) -> CliResult<()> {
        let fut = async {
            let res = self
                .auth(self.client.delete(self.url(&format!("/api/labels/{id}"))))
                .send()
                .await?;
            let _ = Self::text_of(res).await?;
            Ok(())
        };
        self.block(fut)
    }

    pub fn create_skill(
        &self,
        name: &str,
        body: &str,
    ) -> CliResult<teamai_core::org::Skill> {
        let payload = json!({ "name": name, "body": body });
        self.block(self.post("/api/skills", payload))
    }

    pub fn autopilots(&self) -> CliResult<Vec<teamai_core::automation::Autopilot>> {
        self.block(self.get("/api/autopilots"))
    }

    pub fn create_autopilot(
        &self,
        name: &str,
        prompt: &str,
        cron_expr: Option<String>,
        project_id: Option<teamai_core::ids::ProjectId>,
        agent_id: Option<AgentId>,
        squad_id: Option<SquadId>,
    ) -> CliResult<teamai_core::automation::Autopilot> {
        let body = json!({
            "name": name,
            "prompt": prompt,
            "trigger": if cron_expr.is_some() { "cron" } else { "manual" },
            "cron_expr": cron_expr,
            "project_id": project_id.map(|p| p.to_string()),
            "agent_id": agent_id.map(|a| a.to_string()),
            "squad_id": squad_id.map(|s| s.to_string()),
        });
        self.block(self.post("/api/autopilots", body))
    }

    pub fn fire_autopilot(&self, id: teamai_core::ids::AutopilotId) -> CliResult<Option<IssueId>> {
        let fut = async {
            let payload: Value = self
                .post(&format!("/api/autopilots/{id}/fire"), json!({}))
                .await?;
            Ok(payload
                .get("issue_id")
                .and_then(|v| v.as_str())
                .and_then(|s| s.parse::<IssueId>().ok()))
        };
        self.block(fut)
    }

    pub fn create_squad(
        &self,
        name: &str,
        description: &str,
        leader_id: Option<MemberId>,
    ) -> CliResult<Squad> {
        let body = json!({
            "name": name,
            "description": description,
            "leader_id": leader_id.map(|m| m.to_string()),
        });
        self.block(self.post("/api/squads", body))
    }

    pub fn update_squad(&self, squad: &Squad) -> CliResult<Squad> {
        let body = json!({
            "name": squad.name,
            "description": squad.description,
            "leader_id": squad.leader_id.map(|m| m.to_string()),
        });
        self.block(self.patch(&format!("/api/squads/{}", squad.id), body))
    }

    pub fn delete_squad(&self, id: SquadId) -> CliResult<()> {
        let fut = async {
            let res = self
                .auth(self.client.delete(self.url(&format!("/api/squads/{id}"))))
                .send()
                .await?;
            let _ = Self::text_of(res).await?;
            Ok(())
        };
        self.block(fut)
    }

    pub fn squad_members(&self, id: SquadId) -> CliResult<Vec<MemberId>> {
        self.block(self.get(&format!("/api/squads/{id}/members")))
    }

    pub fn squads_of_member(&self, id: MemberId) -> CliResult<Vec<SquadId>> {
        self.block(self.get(&format!("/api/members/{id}/squads")))
    }

    pub fn add_squad_member(&self, id: SquadId, member: MemberId) -> CliResult<()> {
        let fut = async {
            let _: Value = self
                .post(
                    &format!("/api/squads/{id}/members"),
                    json!({ "member_id": member.to_string() }),
                )
                .await?;
            Ok(())
        };
        self.block(fut)
    }

    pub fn remove_squad_member(&self, id: SquadId, member: MemberId) -> CliResult<()> {
        let fut = async {
            let _: Value = self
                .delete(&format!("/api/squads/{id}/members/{member}"))
                .await?;
            Ok(())
        };
        self.block(fut)
    }

    // ------------------------------------------------------------ 任务

    pub fn issues(&self, filter: &IssueFilter) -> CliResult<Vec<Issue>> {
        let mut pairs: Vec<(String, String)> = Vec::new();
        if filter.open_only {
            pairs.push(("open_only".into(), "1".into()));
        }
        if let Some(s) = &filter.search {
            pairs.push(("search".into(), s.clone()));
        }
        if let Some(p) = filter.project_id {
            pairs.push(("project".into(), p.to_string()));
        }
        if !filter.state_ids.is_empty() {
            let ids: Vec<String> = filter.state_ids.iter().map(ToString::to_string).collect();
            pairs.push(("state".into(), ids.join(",")));
        }
        if let Some(a) = filter.assignee {
            pairs.push(("assignee".into(), a.to_string()));
        }
        if let Some(s) = filter.squad_id {
            pairs.push(("squad".into(), s.to_string()));
        }
        if let Some(l) = filter.limit {
            pairs.push(("limit".into(), l.to_string()));
        }
        let fut = async {
            let res = self
                .auth(self.client.get(self.url("/api/issues")).query(&pairs))
                .send()
                .await?;
            Self::decode(res).await
        };
        self.block(fut)
    }

    pub fn issue(&self, id: IssueId) -> CliResult<Issue> {
        self.block(self.get(&format!("/api/issues/{id}")))
    }

    pub fn issue_by_key(&self, key: &str) -> CliResult<Option<Issue>> {
        self.block(self.get(&format!("/api/issues/by-key/{key}")))
    }

    pub fn create_issue(&self, new: &NewIssue) -> CliResult<Issue> {
        let body = json!({
            "title": new.title,
            "body": new.body,
            "project_id": new.project_id.map(|p| p.to_string()),
            "state_id": new.state_id.map(|s| s.to_string()),
            "priority": new.priority,
            "assignee": new.assignee.map(|m| m.to_string()),
            "parent": new.parent.map(|i| i.to_string()),
            "squad_id": new.squad_id.map(|s| s.to_string()),
            "labels": new.labels.iter().map(ToString::to_string).collect::<Vec<_>>(),
            "due_at": new.due_at,
            "estimate": new.estimate,
        });
        self.block(self.post("/api/issues", body))
    }

    pub fn move_issue_to(&self, id: IssueId, category: StateCategory) -> CliResult<Issue> {
        self.block(self.post(&format!("/api/issues/{id}/move"), json!({ "category": category })))
    }

    pub fn assign(&self, id: IssueId, assignee: Option<MemberId>) -> CliResult<()> {
        let body = json!({ "assignee": assignee.map(|m| m.to_string()) });
        let fut = async {
            let _: Value = self.patch(&format!("/api/issues/{id}"), body).await?;
            Ok(())
        };
        self.block(fut)
    }

    pub fn assign_squad(&self, id: IssueId, squad: Option<SquadId>) -> CliResult<Issue> {
        let body = json!({ "squad_id": squad.map(|s| s.to_string()) });
        self.block(self.patch(&format!("/api/issues/{id}"), body))
    }

    pub fn comment(&self, id: IssueId, body: &str) -> CliResult<(Comment, Vec<String>)> {
        let fut = async {
            let res = self
                .auth(self.client.post(self.url(&format!("/api/issues/{id}/comments"))))
                .json(&json!({ "body": body }))
                .send()
                .await?;
            let payload: Value = Self::decode(res).await?;
            let comment: Comment = serde_json::from_value(payload["comment"].clone())?;
            let relayed: Vec<String> = serde_json::from_value(
                payload
                    .get("relayed_to")
                    .cloned()
                    .unwrap_or_else(|| json!([])),
            )?;
            Ok((comment, relayed))
        };
        self.block(fut)
    }

    pub fn comments(&self, id: IssueId, limit: usize) -> CliResult<Vec<Comment>> {
        self.block(self.get(&format!("/api/issues/{id}/comments?limit={limit}")))
    }

    pub fn submit_review(&self, id: IssueId, verdict: ReviewVerdict, body: &str) -> CliResult<()> {
        let fut = async {
            let res = self
                .auth(self.client.post(self.url(&format!("/api/issues/{id}/reviews"))))
                .json(&json!({ "verdict": verdict, "body": body }))
                .send()
                .await?;
            let _: Value = Self::decode(res).await?;
            Ok(())
        };
        self.block(fut)
    }

    pub fn runs(&self, id: IssueId, limit: usize) -> CliResult<Vec<Run>> {
        self.block(self.get(&format!("/api/issues/{id}/runs?limit={limit}")))
    }

    pub fn run_logs(&self, run: RunId, after_seq: i64, limit: usize) -> CliResult<Vec<RunLogEntry>> {
        self.block(self.get(&format!(
            "/api/runs/{run}/logs?after_seq={after_seq}&limit={limit}"
        )))
    }

    pub fn active_runs(&self) -> CliResult<Vec<Run>> {
        self.block(self.get("/api/runs/active"))
    }

    pub fn usage(&self) -> CliResult<Usage> {
        self.block(self.get("/api/usage"))
    }

    pub fn activities(&self, id: IssueId, limit: usize) -> CliResult<Vec<Activity>> {
        self.block(self.get(&format!("/api/issues/{id}/activities?limit={limit}")))
    }

    pub fn dispatch(&self, id: IssueId, agent: AgentId) -> CliResult<RunId> {
        let fut = async {
            let payload: Value = self
                .post(
                    &format!("/api/issues/{id}/dispatch"),
                    json!({ "agent_id": agent.to_string() }),
                )
                .await?;
            Ok(serde_json::from_value(payload["run_id"].clone())?)
        };
        self.block(fut)
    }

    pub fn cancel_run(&self, run: RunId) -> CliResult<bool> {
        let fut = async {
            let payload: Value = self
                .post(&format!("/api/runs/{run}/cancel"), json!({}))
                .await?;
            Ok(payload["cancelled"].as_bool().unwrap_or(false))
        };
        self.block(fut)
    }

    // ------------------------------------------------------------ 收件箱

    pub fn inbox(&self, unread_only: bool, limit: usize) -> CliResult<Vec<InboxItem>> {
        let path = if unread_only {
            format!("/api/inbox?unread_only=1&limit={limit}")
        } else {
            format!("/api/inbox?limit={limit}")
        };
        self.block(self.get(&path))
    }

    pub fn mark_all_inbox_read(&self) -> CliResult<usize> {
        let fut = async {
            let payload: Value = self.post("/api/inbox/read_all", json!({})).await?;
            Ok(payload["marked"].as_u64().unwrap_or(0) as usize)
        };
        self.block(fut)
    }

    // ------------------------------------------------------------ 聊天

    pub fn threads(&self) -> CliResult<Vec<ChatThread>> {
        self.block(self.get("/api/chat/threads"))
    }

    pub fn messages(&self, thread: ChatThreadId, limit: usize) -> CliResult<Vec<ChatMessage>> {
        self.block(self.get(&format!(
            "/api/chat/threads/{thread}/messages?limit={limit}"
        )))
    }

    pub fn create_thread(&self, title: &str) -> CliResult<ChatThread> {
        self.block(self.post("/api/chat/threads", json!({ "title": title })))
    }

    pub fn send_message(&self, thread: ChatThreadId, body: &str) -> CliResult<ChatMessage> {
        self.block(self.post(
            &format!("/api/chat/threads/{thread}/messages"),
            json!({ "body": body }),
        ))
    }

    pub fn dispatch_from_chat(
        &self,
        thread: ChatThreadId,
        message: ChatMessage,
        agent: AgentId,
    ) -> CliResult<(Issue, RunId)> {
        let fut = async {
            let payload: Value = self
                .post(
                    &format!("/api/chat/threads/{thread}/dispatch"),
                    json!({
                        "message_id": message.id.to_string(),
                        "agent_id": agent.to_string(),
                    }),
                )
                .await?;
            let issue_id: IssueId = serde_json::from_value(payload["issue_id"].clone())?;
            let run_id: RunId = serde_json::from_value(payload["run_id"].clone())?;
            let issue: Issue = self.get(&format!("/api/issues/{issue_id}")).await?;
            Ok((issue, run_id))
        };
        self.block(fut)
    }
}
