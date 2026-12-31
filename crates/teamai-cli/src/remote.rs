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
use teamai_core::attachment::{Attachment, Deliverable};
use teamai_core::automation::{ChatMessage, ChatThread};
use teamai_core::collab::InboxItem;
use teamai_core::doc::{DocComment, DocRevision};
use teamai_core::event::DomainEvent;
use teamai_core::exec::{Review, ReviewVerdict, Run, RunLogEntry};
use teamai_core::ids::{
    AgentId, AttachmentId, BatchId, ChannelId, ChatThreadId, CommentId, DocCommentId,
    InboxItemId, IntegrationId, IssueId, MemberId, ProjectId, PullRequestId, RunId, RuntimeId,
    SquadId,
};
use teamai_core::integration::{
    Channel, ChannelKind, Integration, IntegrationKind, PullRequest, PullRequestStatus,
};
use teamai_core::issue::{Activity, Comment, Issue, IssuePriority, IssueRelation, RelationKind};
use teamai_core::issue_batch::IssueBatch;
use teamai_core::issue_view::{
    IssueView, builtin_issue_view,
};
use teamai_core::org::{AgentAccess, Invitation, Member, MemberToken, Role, Squad};
use teamai_core::project::{AccessLevel, Project, ProjectAccess, ProjectDoc, ProjectWorkflow};
use teamai_core::property::{IssueProperty, property_filters_json};
use teamai_core::usage::{AgentUsage, IssueUsage, Usage};
use teamai_core::workflow::{StateCategory, WorkflowState};
use teamai_service::{BatchIssuePatch, NewAttachment, NewIssue, ViewPatch};
use teamai_store::IssueFilter;

use crate::CliResult;
use crate::backend::WorkspaceInfo;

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

    async fn put<T: DeserializeOwned>(&self, path: &str, body: Value) -> CliResult<T> {
        let res = self
            .auth(self.client.put(self.url(path)))
            .json(&body)
            .send()
            .await?;
        Self::decode(res).await
    }

    // ------------------------------------------------------------ 元数据

    pub fn states(&self) -> CliResult<Vec<WorkflowState>> {
        self.block(self.get("/api/states"))
    }

    pub fn create_workflow_state(
        &self,
        name: &str,
        category: StateCategory,
        color: Option<&str>,
    ) -> CliResult<WorkflowState> {
        let mut body = json!({ "name": name, "category": category.as_str() });
        if let Some(color) = color {
            body["color"] = json!(color);
        }
        self.block(self.post("/api/states", body))
    }

    pub fn delete_workflow_state(&self, id: teamai_core::ids::StateId) -> CliResult<()> {
        let fut = async {
            let res = self
                .auth(self.client.delete(self.url(&format!("/api/states/{id}"))))
                .send()
                .await?;
            let _ = Self::text_of(res).await?;
            Ok(())
        };
        self.block(fut)
    }

    pub fn update_workflow_state(
        &self,
        id: teamai_core::ids::StateId,
        name: Option<&str>,
        color: Option<&str>,
    ) -> CliResult<WorkflowState> {
        let mut body = json!({});
        if let Some(name) = name {
            body["name"] = json!(name);
        }
        if let Some(color) = color {
            body["color"] = json!(color);
        }
        self.block(self.patch(&format!("/api/states/{id}"), body))
    }

    pub fn move_workflow_state(
        &self,
        id: teamai_core::ids::StateId,
        direction: &str,
    ) -> CliResult<Vec<WorkflowState>> {
        self.block(self.post(
            &format!("/api/states/{id}/move"),
            json!({ "direction": direction }),
        ))
    }

    pub fn project_workflow(&self, project_id: ProjectId) -> CliResult<ProjectWorkflow> {
        self.block(self.get(&format!("/api/projects/{project_id}/workflow")))
    }

    pub fn set_project_workflow(
        &self,
        project_id: ProjectId,
        state_ids: &[teamai_core::ids::StateId],
    ) -> CliResult<ProjectWorkflow> {
        let ids: Vec<String> = state_ids.iter().map(|id| id.to_string()).collect();
        self.block(
            self.put(
                &format!("/api/projects/{project_id}/workflow"),
                json!({ "state_ids": ids }),
            ),
        )
    }

    pub fn reset_project_workflow(&self, project_id: ProjectId) -> CliResult<ProjectWorkflow> {
        self.block(self.delete(&format!("/api/projects/{project_id}/workflow")))
    }

    pub fn members_filtered(
        &self,
        role: Option<&str>,
        kind: Option<&str>,
    ) -> CliResult<Vec<Member>> {
        let fut = async {
            let mut req = self.auth(self.client.get(self.url("/api/members")));
            if let Some(role) = role {
                req = req.query(&[("role", role)]);
            }
            if let Some(kind) = kind {
                req = req.query(&[("kind", kind)]);
            }
            let res = req.send().await?;
            Self::decode(res).await
        };
        self.block(fut)
    }

    pub fn create_member(
        &self,
        name: &str,
        email: Option<String>,
        role: Role,
    ) -> CliResult<Member> {
        self.block(self.post(
            "/api/members",
            json!({ "name": name, "email": email, "role": role }),
        ))
    }

    pub fn update_member(&self, member: Member) -> CliResult<Member> {
        self.block(self.patch(
            &format!("/api/members/{}", member.id),
            json!({
                "name": member.name,
                "email": member.email,
                "role": member.role,
            }),
        ))
    }

    pub fn delete_member(&self, id: MemberId) -> CliResult<()> {
        let fut = async {
            let res = self
                .auth(self.client.delete(self.url(&format!("/api/members/{id}"))))
                .send()
                .await?;
            let _ = Self::text_of(res).await?;
            Ok(())
        };
        self.block(fut)
    }

    pub fn invitations(&self) -> CliResult<Vec<Invitation>> {
        self.block(self.get("/api/invitations"))
    }

    pub fn invite(&self, email: &str, role: Role) -> CliResult<Invitation> {
        self.block(self.post(
            "/api/invitations",
            json!({ "email": email, "role": role }),
        ))
    }

    pub fn accept_invitation(
        &self,
        id: teamai_core::ids::InvitationId,
        name: &str,
    ) -> CliResult<Member> {
        self.block(self.post(
            &format!("/api/invitations/{id}/accept"),
            json!({ "name": name }),
        ))
    }

    pub fn revoke_invitation(
        &self,
        id: teamai_core::ids::InvitationId,
    ) -> CliResult<Invitation> {
        self.block(self.post(&format!("/api/invitations/{id}/revoke"), json!({})))
    }

    pub fn member_tokens(&self) -> CliResult<Vec<MemberToken>> {
        self.block(self.get("/api/tokens"))
    }

    pub fn create_member_token(
        &self,
        member_id: MemberId,
        name: &str,
    ) -> CliResult<(MemberToken, String)> {
        let fut = async {
            let payload: Value = self
                .post(
                    "/api/tokens",
                    json!({ "member_id": member_id.to_string(), "name": name }),
                )
                .await?;
            let token = payload
                .get("token")
                .and_then(Value::as_str)
                .ok_or_else(|| "响应缺少 token".to_string())?
                .to_string();
            let info: MemberToken = serde_json::from_value(payload)?;
            Ok((info, token))
        };
        self.block(fut)
    }

    pub fn revoke_member_token(&self, id: teamai_core::ids::TokenId) -> CliResult<()> {
        let fut = async {
            let res = self
                .auth(self.client.delete(self.url(&format!("/api/tokens/{id}"))))
                .send()
                .await?;
            let _ = Self::text_of(res).await?;
            Ok(())
        };
        self.block(fut)
    }

    pub fn member_agent_access(&self, member_id: MemberId) -> CliResult<Vec<AgentAccess>> {
        self.block(self.get(&format!("/api/members/{member_id}/agent-access")))
    }

    pub fn set_agent_access(
        &self,
        member_id: MemberId,
        agent_id: AgentId,
    ) -> CliResult<AgentAccess> {
        self.block(self.post(
            &format!("/api/members/{member_id}/agent-access"),
            json!({ "agent_id": agent_id.to_string() }),
        ))
    }

    pub fn remove_agent_access(&self, member_id: MemberId, agent_id: AgentId) -> CliResult<()> {
        let fut = async {
            let res = self
                .auth(self.client.delete(self.url(&format!(
                    "/api/members/{member_id}/agent-access/{agent_id}"
                ))))
                .send()
                .await?;
            let _ = Self::text_of(res).await?;
            Ok(())
        };
        self.block(fut)
    }

    pub fn projects(&self) -> CliResult<Vec<Project>> {
        self.block(self.get("/api/projects"))
    }

    pub fn agents_filtered(&self, enabled: Option<bool>) -> CliResult<Vec<Agent>> {
        let fut = async {
            let mut req = self.auth(self.client.get(self.url("/api/agents")));
            if let Some(enabled) = enabled {
                req = req.query(&[("enabled", if enabled { "true" } else { "false" })]);
            }
            let res = req.send().await?;
            Self::decode(res).await
        };
        self.block(fut)
    }

    pub fn runtimes(&self) -> CliResult<Vec<teamai_core::agent::Runtime>> {
        self.block(self.get("/api/runtimes"))
    }

    pub fn detect_runtimes(&self) -> CliResult<Vec<teamai_core::agent::RuntimeApp>> {
        self.block(self.post("/api/runtimes/detect", json!({})))
    }

    pub fn providers(&self) -> CliResult<Vec<teamai_core::provider::ProviderInfo>> {
        self.block(self.get("/api/providers"))
    }

    pub fn labels(&self) -> CliResult<Vec<teamai_core::issue::Label>> {
        self.block(self.get("/api/labels"))
    }

    pub fn properties(&self, include_archived: bool) -> CliResult<Vec<IssueProperty>> {
        let fut = async {
            let payload: Value = self
                .get(if include_archived {
                    "/api/properties?include_archived=true&include_usage=false"
                } else {
                    "/api/properties?include_archived=false&include_usage=false"
                })
                .await?;
            Ok(serde_json::from_value(payload["properties"].clone())?)
        };
        self.block(fut)
    }

    pub fn create_property(&self, prop: &IssueProperty) -> CliResult<IssueProperty> {
        let body = json!({
            "name": prop.name,
            "type": prop.property_type,
            "description": prop.description,
            "icon": prop.icon,
            "config": prop.config,
        });
        self.block(self.post("/api/properties", body))
    }

    pub fn update_property(&self, prop: &IssueProperty) -> CliResult<IssueProperty> {
        let body = json!({
            "name": prop.name,
            "description": prop.description,
            "icon": prop.icon,
            "config": prop.config,
        });
        self.block(self.patch(&format!("/api/properties/{}", prop.id), body))
    }

    pub fn set_property_archived(
        &self,
        id: teamai_core::ids::IssuePropertyId,
        archived: bool,
    ) -> CliResult<IssueProperty> {
        self.block(self.patch(
            &format!("/api/properties/{id}"),
            json!({"archived": archived}),
        ))
    }

    pub fn set_issue_property(
        &self,
        issue: IssueId,
        property: teamai_core::ids::IssuePropertyId,
        value: Value,
    ) -> CliResult<Issue> {
        self.block(self.put(
            &format!("/api/issues/{issue}/properties/{property}"),
            json!({"value": value}),
        ))
    }

    pub fn clear_issue_property(
        &self,
        issue: IssueId,
        property: teamai_core::ids::IssuePropertyId,
    ) -> CliResult<Issue> {
        self.block(self.delete(&format!(
            "/api/issues/{issue}/properties/{property}"
        )))
    }

    pub fn saved_views(
        &self,
        scope_type: Option<&str>,
        project: Option<&str>,
    ) -> CliResult<Vec<IssueView>> {
        let fut = async {
            let mut pairs: Vec<(&str, &str)> = Vec::new();
            if let Some(scope) = scope_type {
                pairs.push(("scope_type", scope));
            }
            if let Some(project) = project {
                pairs.push(("scope_id", project));
            }
            let mut rb = self.auth(self.client.get(self.url("/api/views")));
            if !pairs.is_empty() {
                rb = rb.query(&pairs);
            }
            let payload: Value = Self::decode(rb.send().await?).await?;
            Ok(serde_json::from_value(payload["views"].clone())?)
        };
        self.block(fut)
    }

    pub fn saved_view(&self, raw: &str) -> CliResult<Option<IssueView>> {
        let views = self.saved_views(None, None)?;
        if let Some(view) = views.iter().find(|view| {
            view.id.to_string() == raw || view.name.eq_ignore_ascii_case(raw)
        }) {
            return Ok(Some(view.clone()));
        }
        Ok(None)
    }

    pub fn create_view(&self, view: &IssueView) -> CliResult<IssueView> {
        let body = json!({
            "name": view.name,
            "scope_type": view.scope_type.as_str(),
            "scope_id": view.scope_id.map(|id| id.to_string()),
            "scope_variant": view.scope_variant.map(|v| v.as_str()),
            "visibility": view.visibility.as_str(),
            "definition_version": view.definition_version,
            "query": view.query,
            "display": view.display,
        });
        self.block(self.post("/api/views", body))
    }

    pub fn update_view(
        &self,
        id: teamai_core::ids::IssueViewId,
        patch: ViewPatch,
    ) -> CliResult<IssueView> {
        let expected = match patch.expected_revision {
            Some(revision) => revision,
            None => self
                .saved_view(&id.to_string())?
                .map(|view| view.revision)
                .ok_or_else(|| format!("找不到视图：{id}"))?,
        };
        let mut body = serde_json::Map::new();
        if let Some(name) = patch.name {
            body.insert("name".into(), json!(name));
        }
        if let Some(variant) = patch.scope_variant {
            body.insert(
                "scope_variant".into(),
                match variant {
                    Some(variant) => json!(variant.as_str()),
                    None => Value::Null,
                },
            );
        }
        if let Some(visibility) = patch.visibility {
            body.insert("visibility".into(), json!(visibility.as_str()));
        }
        if let Some(version) = patch.definition_version {
            body.insert("definition_version".into(), json!(version));
        }
        if let Some(query) = patch.query {
            body.insert("query".into(), query);
        }
        if let Some(display) = patch.display {
            body.insert("display".into(), display);
        }
        body.insert("expected_revision".into(), json!(expected));
        self.block(self.patch(
            &format!("/api/views/{id}"),
            Value::Object(body),
        ))
    }

    pub fn delete_view(&self, id: teamai_core::ids::IssueViewId) -> CliResult<()> {
        let fut = async {
            let res = self
                .auth(self.client.delete(self.url(&format!("/api/views/{id}"))))
                .send()
                .await?;
            Self::text_of(res).await?;
            Ok(())
        };
        self.block(fut)
    }

    pub fn view_issues(
        &self,
        view: &str,
        limit: Option<usize>,
        offset: usize,
    ) -> CliResult<(i64, Vec<Issue>)> {
        let id = if builtin_issue_view(view).is_some()
            || view.parse::<teamai_core::ids::IssueViewId>().is_ok()
        {
            view.to_string()
        } else if let Some(saved) = self.saved_view(view)? {
            saved.id.to_string()
        } else {
            return Err(format!("找不到视图：{view}").into());
        };
        let fut = async {
            let mut pairs: Vec<(&str, String)> = Vec::new();
            if let Some(limit) = limit {
                pairs.push(("limit", limit.to_string()));
            }
            if offset > 0 {
                pairs.push(("offset", offset.to_string()));
            }
            let mut rb = self.auth(
                self.client
                    .get(self.url(&format!("/api/views/{id}/issues"))),
            );
            if !pairs.is_empty() {
                rb = rb.query(&pairs);
            }
            let payload: Value = Self::decode(rb.send().await?).await?;
            let total = payload["total"].as_i64().unwrap_or(0);
            let issues: Vec<Issue> = serde_json::from_value(payload["issues"].clone())?;
            Ok((total, issues))
        };
        self.block(fut)
    }

    pub fn add_issue_label(
        &self,
        issue_id: IssueId,
        label_id: teamai_core::ids::LabelId,
    ) -> CliResult<Issue> {
        self.block(self.post(
            &format!("/api/issues/{issue_id}/labels"),
            json!({ "label": label_id.to_string() }),
        ))
    }

    pub fn remove_issue_label(
        &self,
        issue_id: IssueId,
        label_id: teamai_core::ids::LabelId,
    ) -> CliResult<Issue> {
        let fut = async {
            let res = self
                .auth(self.client.delete(self.url(&format!(
                    "/api/issues/{issue_id}/labels/{label_id}"
                ))))
                .send()
                .await?;
            Self::decode::<Issue>(res).await
        };
        self.block(fut)
    }

    pub fn skills(
        &self,
        source: Option<&str>,
        enabled: Option<bool>,
    ) -> CliResult<Vec<teamai_core::org::Skill>> {
        let fut = async {
            let mut req = self.auth(self.client.get(self.url("/api/skills")));
            if let Some(source) = source {
                req = req.query(&[("source", source)]);
            }
            if let Some(enabled) = enabled {
                req = req.query(&[("enabled", if enabled { "true" } else { "false" })]);
            }
            let res = req.send().await?;
            Self::decode(res).await
        };
        self.block(fut)
    }

    pub fn sync_repo_skills(&self) -> CliResult<teamai_service::SkillSyncReport> {
        self.block(self.post("/api/skills/sync", json!({})))
    }

    pub fn current_workspace(&self) -> CliResult<teamai_core::org::Workspace> {
        let fut = async {
            let payload: Value = self.get("/api/workspace").await?;
            Ok(serde_json::from_value(payload["workspace"].clone())?)
        };
        self.block(fut)
    }

    pub fn workspace_info(&self) -> CliResult<WorkspaceInfo> {
        let fut = async {
            let payload: Value = self.get("/api/workspace").await?;
            let workspace: teamai_core::org::Workspace =
                serde_json::from_value(payload["workspace"].clone())?;
            let states = payload["states"]
                .as_array()
                .map(|rows| {
                    rows.iter()
                        .filter_map(|s| s["name"].as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            Ok(WorkspaceInfo {
                workspace,
                me_name: payload["me"]["name"].as_str().unwrap_or_default().to_string(),
                repo: payload["repo"].as_str().unwrap_or_default().to_string(),
                issue_count: payload["issue_count"].as_u64().unwrap_or_default() as usize,
                open_issues: payload["open_issues"].as_u64().unwrap_or_default() as usize,
                agent_count: payload["agent_count"].as_u64().unwrap_or_default() as usize,
                total_tokens: payload["usage"]["total_tokens"].as_i64().unwrap_or_default(),
                cost_usd: payload["usage"]["cost_usd"].as_f64().unwrap_or_default(),
                states,
            })
        };
        self.block(fut)
    }

    pub fn me_id(&self) -> CliResult<MemberId> {
        let fut = async {
            let payload: Value = self.get("/api/workspace").await?;
            payload["me"]["id"]
                .as_str()
                .ok_or_else(|| "服务端没有返回当前成员".to_string())?
                .parse::<MemberId>()
                .map_err(|e| format!("当前成员编号无效：{e}").into())
        };
        self.block(fut)
    }

    pub fn workspaces(&self) -> CliResult<Vec<teamai_core::org::Workspace>> {
        self.block(self.get("/api/workspaces"))
    }

    pub fn switch_workspace(&self, selector: &str) -> CliResult<teamai_core::org::Workspace> {
        self.block(self.post(
            "/api/workspaces/switch",
            json!({ "workspace": selector }),
        ))
    }

    pub fn create_workspace(
        &self,
        name: &str,
        slug: Option<&str>,
    ) -> CliResult<teamai_core::org::Workspace> {
        self.block(self.post(
            "/api/workspaces",
            json!({ "name": name, "slug": slug }),
        ))
    }

    pub fn update_workspace(
        &self,
        selector: &str,
        name: Option<&str>,
        slug: Option<&str>,
    ) -> CliResult<teamai_core::org::Workspace> {
        let fut = async {
            let res = self
                .auth(
                    self.client
                        .patch(self.url(&format!("/api/workspaces/{selector}")))
                        .json(&json!({ "name": name, "slug": slug })),
                )
                .send()
                .await?;
            Self::decode(res).await
        };
        self.block(fut)
    }

    pub fn delete_workspace(&self, selector: &str) -> CliResult<teamai_core::org::Workspace> {
        let selector = selector.trim();
        let ws = self
            .workspaces()?
            .into_iter()
            .find(|w| w.id.to_string() == selector || w.slug == selector)
            .ok_or_else(|| format!("找不到工作区：{selector}"))?;
        let fut = async {
            let res = self
                .auth(self.client.delete(self.url(&format!("/api/workspaces/{selector}"))))
                .send()
                .await?;
            let _ = Self::text_of(res).await?;
            Ok(ws)
        };
        self.block(fut)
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
        thinking_level: Option<String>,
        mcp_config: Option<serde_json::Value>,
        system_prompt: Option<String>,
        max_concurrency: Option<u32>,
        runtime_id: Option<RuntimeId>,
    ) -> CliResult<Agent> {
        let body = json!({
            "name": name,
            "provider": provider,
            "model": model,
            "thinking_level": thinking_level,
            "mcp_config": mcp_config,
            "system_prompt": system_prompt.unwrap_or_default(),
            "max_concurrency": max_concurrency,
            "runtime_id": runtime_id.map(|id| id.to_string()),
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

    pub fn update_agent(&self, agent: Agent) -> CliResult<Agent> {
        let body = json!({
            "name": agent.name,
            "provider": agent.provider,
            "model": agent.model,
            "thinking_level": agent.thinking_level,
            "mcp_config": agent.mcp_config,
            "system_prompt": agent.system_prompt,
            "max_concurrency": agent.max_concurrency,
            "status": agent.status,
            "runtime_id": agent.runtime_id.map(|r| r.to_string()),
        });
        self.block(self.patch(&format!("/api/agents/{}", agent.id), body))
    }

    pub fn delete_issue(&self, id: IssueId) -> CliResult<()> {
        let fut = async {
            let res = self
                .auth(self.client.delete(self.url(&format!("/api/issues/{id}"))))
                .send()
                .await?;
            let _ = Self::text_of(res).await?;
            Ok(())
        };
        self.block(fut)
    }

    pub fn clone_issue(&self, id: IssueId, title: Option<&str>) -> CliResult<Issue> {
        let body = json!({ "title": title });
        self.block(self.post(&format!("/api/issues/{id}/clone"), body))
    }

    pub fn delete_comment(&self, issue_id: IssueId, comment_id: CommentId) -> CliResult<()> {
        let fut = async {
            let res = self
                .auth(self.client.delete(self.url(&format!(
                    "/api/issues/{issue_id}/comments/{comment_id}"
                ))))
                .send()
                .await?;
            let _ = Self::text_of(res).await?;
            Ok(())
        };
        self.block(fut)
    }

    pub fn update_comment(
        &self,
        issue_id: IssueId,
        comment_id: CommentId,
        body: &str,
    ) -> CliResult<Comment> {
        self.block(self.patch(
            &format!("/api/issues/{issue_id}/comments/{comment_id}"),
            json!({ "body": body }),
        ))
    }

    pub fn create_project(
        &self,
        name: &str,
        key: &str,
        repo_url: Option<String>,
        description: &str,
        default_branch: Option<String>,
    ) -> CliResult<Project> {
        let body = json!({
            "name": name,
            "key": key,
            "description": description,
            "repo_url": repo_url,
            "default_branch": default_branch,
        });
        self.block(self.post("/api/projects", body))
    }

    pub fn update_project(&self, project: Project) -> CliResult<Project> {
        let body = json!({
            "name": project.name,
            "key": project.key,
            "description": project.description,
            "repo_url": project.repo_url,
            "default_branch": project.default_branch,
        });
        self.block(self.patch(&format!("/api/projects/{}", project.id), body))
    }

    // ------------------------------------------------------------ 项目文档

    pub fn project_docs(
        &self,
        project_id: ProjectId,
        source: Option<&str>,
    ) -> CliResult<Vec<ProjectDoc>> {
        let fut = async {
            let mut req = self.auth(
                self.client
                    .get(self.url(&format!("/api/projects/{project_id}/docs"))),
            );
            if let Some(source) = source {
                req = req.query(&[("source", source)]);
            }
            let res = req.send().await?;
            Self::decode(res).await
        };
        self.block(fut)
    }

    pub fn sync_project_docs(
        &self,
        project_id: ProjectId,
    ) -> CliResult<teamai_service::ProjectDocSyncReport> {
        self.block(self.post(
            &format!("/api/projects/{project_id}/docs/sync"),
            json!({}),
        ))
    }

    pub fn search(
        &self,
        query: &str,
        limit: usize,
        kind: Option<&str>,
    ) -> CliResult<teamai_service::SearchResults> {
        let fut = async {
            let mut pairs = vec![
                ("q", query.to_string()),
                ("limit", limit.to_string()),
            ];
            if let Some(kind) = kind {
                pairs.push(("kind", kind.to_string()));
            }
            let res = self
                .auth(self.client.get(self.url("/api/search")).query(&pairs))
                .send()
                .await?;
            Self::decode(res).await
        };
        self.block(fut)
    }

    pub fn create_project_doc(
        &self,
        project_id: ProjectId,
        title: &str,
        body: &str,
    ) -> CliResult<ProjectDoc> {
        self.block(self.post(
            &format!("/api/projects/{project_id}/docs"),
            json!({ "title": title, "body": body }),
        ))
    }

    pub fn update_project_doc(
        &self,
        doc: ProjectDoc,
        base_revision: Option<i64>,
        message: Option<&str>,
    ) -> CliResult<ProjectDoc> {
        let mut body = json!({ "title": doc.title, "body": doc.body });
        if let Some(revision) = base_revision {
            body["base_revision"] = json!(revision);
        }
        if let Some(message) = message {
            body["message"] = json!(message);
        }
        self.block(self.patch(
            &format!(
                "/api/projects/{}/docs/{}",
                doc.project_id, doc.id
            ),
            body,
        ))
    }

    pub fn project_doc_revisions(&self, doc: &ProjectDoc) -> CliResult<Vec<DocRevision>> {
        self.block(self.get(&format!(
            "/api/projects/{}/docs/{}/revisions",
            doc.project_id, doc.id
        )))
    }

    pub fn restore_project_doc(
        &self,
        doc: &ProjectDoc,
        revision: i64,
    ) -> CliResult<ProjectDoc> {
        self.block(self.post(
            &format!(
                "/api/projects/{}/docs/{}/revisions/{revision}/restore",
                doc.project_id, doc.id
            ),
            json!({}),
        ))
    }

    pub fn doc_comments(&self, doc: &ProjectDoc) -> CliResult<Vec<DocComment>> {
        self.block(self.get(&format!(
            "/api/projects/{}/docs/{}/comments",
            doc.project_id, doc.id
        )))
    }

    pub fn add_doc_comment(
        &self,
        doc: &ProjectDoc,
        body: &str,
        quote: Option<&str>,
        parent: Option<DocCommentId>,
    ) -> CliResult<DocComment> {
        let mut payload = json!({ "body": body });
        if let Some(quote) = quote {
            payload["quote"] = json!(quote);
        }
        if let Some(parent) = parent {
            payload["parent_id"] = json!(parent.to_string());
        }
        self.block(self.post(
            &format!(
                "/api/projects/{}/docs/{}/comments",
                doc.project_id, doc.id
            ),
            payload,
        ))
    }

    pub fn update_doc_comment(
        &self,
        doc: &ProjectDoc,
        id: DocCommentId,
        body: &str,
    ) -> CliResult<DocComment> {
        self.block(self.patch(
            &format!(
                "/api/projects/{}/docs/{}/comments/{}",
                doc.project_id, doc.id, id
            ),
            json!({ "body": body }),
        ))
    }

    pub fn delete_doc_comment(&self, doc: &ProjectDoc, id: DocCommentId) -> CliResult<()> {
        let fut = async {
            let res = self
                .auth(self.client.delete(self.url(&format!(
                    "/api/projects/{}/docs/{}/comments/{}",
                    doc.project_id, doc.id, id
                ))))
                .send()
                .await?;
            let _ = Self::text_of(res).await?;
            Ok(())
        };
        self.block(fut)
    }

    pub fn set_doc_comment_resolved(
        &self,
        doc: &ProjectDoc,
        id: DocCommentId,
        resolved: bool,
    ) -> CliResult<DocComment> {
        self.block(self.patch(
            &format!(
                "/api/projects/{}/docs/{}/comments/{}",
                doc.project_id, doc.id, id
            ),
            json!({ "resolved": resolved }),
        ))
    }

    pub fn delete_project_doc(
        &self,
        project_id: ProjectId,
        doc_id: teamai_core::ids::DocId,
    ) -> CliResult<()> {
        let fut = async {
            let res = self
                .auth(self.client.delete(self.url(&format!(
                    "/api/projects/{project_id}/docs/{doc_id}"
                ))))
                .send()
                .await?;
            let _ = Self::text_of(res).await?;
            Ok(())
        };
        self.block(fut)
    }

    pub fn delete_project(&self, id: ProjectId) -> CliResult<()> {
        let fut = async {
            let res = self
                .auth(self.client.delete(self.url(&format!("/api/projects/{id}"))))
                .send()
                .await?;
            let _ = Self::text_of(res).await?;
            Ok(())
        };
        self.block(fut)
    }

    pub fn project_access(&self, project_id: ProjectId) -> CliResult<Vec<ProjectAccess>> {
        self.block(self.get(&format!("/api/projects/{project_id}/access")))
    }

    pub fn set_project_access(
        &self,
        project_id: ProjectId,
        member_id: MemberId,
        level: AccessLevel,
    ) -> CliResult<ProjectAccess> {
        self.block(self.post(
            &format!("/api/projects/{project_id}/access"),
            json!({ "member_id": member_id.to_string(), "level": level }),
        ))
    }

    pub fn remove_project_access(
        &self,
        project_id: ProjectId,
        member_id: MemberId,
    ) -> CliResult<()> {
        let fut = async {
            let res = self
                .auth(self.client.delete(self.url(&format!(
                    "/api/projects/{project_id}/access/{member_id}"
                ))))
                .send()
                .await?;
            let _ = Self::text_of(res).await?;
            Ok(())
        };
        self.block(fut)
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

    pub fn update_label(&self, label: teamai_core::issue::Label) -> CliResult<teamai_core::issue::Label> {
        let body = json!({ "name": label.name, "color": label.color });
        self.block(self.patch(&format!("/api/labels/{}", label.id), body))
    }

    pub fn create_skill(
        &self,
        name: &str,
        body: &str,
    ) -> CliResult<teamai_core::org::Skill> {
        let payload = json!({ "name": name, "body": body });
        self.block(self.post("/api/skills", payload))
    }

    pub fn update_skill(&self, skill: teamai_core::org::Skill) -> CliResult<teamai_core::org::Skill> {
        let payload = json!({
            "name": skill.name,
            "description": skill.description,
            "body": skill.body,
            "enabled": skill.enabled,
        });
        self.block(self.patch(&format!("/api/skills/{}", skill.id), payload))
    }

    pub fn delete_skill(&self, id: teamai_core::ids::SkillId) -> CliResult<()> {
        let fut = async {
            let res = self
                .auth(self.client.delete(self.url(&format!("/api/skills/{id}"))))
                .send()
                .await?;
            let _ = Self::text_of(res).await?;
            Ok(())
        };
        self.block(fut)
    }

    pub fn set_skill_enabled(
        &self,
        id: teamai_core::ids::SkillId,
        enabled: bool,
    ) -> CliResult<teamai_core::org::Skill> {
        self.block(self.patch(
            &format!("/api/skills/{id}"),
            json!({ "enabled": enabled }),
        ))
    }

    pub fn autopilots_filtered(
        &self,
        enabled: Option<bool>,
        trigger: Option<&str>,
    ) -> CliResult<Vec<teamai_core::automation::Autopilot>> {
        let fut = async {
            let mut req = self.auth(self.client.get(self.url("/api/autopilots")));
            if let Some(enabled) = enabled {
                req = req.query(&[("enabled", if enabled { "true" } else { "false" })]);
            }
            if let Some(trigger) = trigger {
                req = req.query(&[("trigger", trigger)]);
            }
            let res = req.send().await?;
            Self::decode(res).await
        };
        self.block(fut)
    }

    pub fn create_autopilot(
        &self,
        name: &str,
        prompt: &str,
        cron_expr: Option<String>,
        webhook: bool,
        project_id: Option<teamai_core::ids::ProjectId>,
        agent_id: Option<AgentId>,
        squad_id: Option<SquadId>,
    ) -> CliResult<teamai_core::automation::Autopilot> {
        let body = json!({
            "name": name,
            "prompt": prompt,
            "trigger": if cron_expr.is_some() {
                "cron"
            } else if webhook {
                "webhook"
            } else {
                "manual"
            },
            "cron_expr": cron_expr,
            "project_id": project_id.map(|p| p.to_string()),
            "agent_id": agent_id.map(|a| a.to_string()),
            "squad_id": squad_id.map(|s| s.to_string()),
        });
        self.block(self.post("/api/autopilots", body))
    }

    pub fn update_autopilot(
        &self,
        auto: teamai_core::automation::Autopilot,
    ) -> CliResult<teamai_core::automation::Autopilot> {
        let mut body = json!({
            "name": auto.name,
            "prompt": auto.prompt,
            "trigger": auto.trigger,
            "project_id": auto.project_id.map(|p| p.to_string()).unwrap_or_default(),
            "agent_id": auto.agent_id.map(|a| a.to_string()).unwrap_or_default(),
            "assignee": auto.assignee.map(|m| m.to_string()).unwrap_or_default(),
            "squad_id": auto.squad_id.map(|s| s.to_string()).unwrap_or_default(),
            "enabled": auto.enabled,
        });
        if let Some(cron) = &auto.cron_expr {
            body["cron_expr"] = json!(cron);
        }
        if let Some(secret) = &auto.webhook_secret {
            body["webhook_secret"] = json!(secret);
        }
        self.block(self.patch(&format!("/api/autopilots/{}", auto.id), body))
    }

    pub fn delete_autopilot(&self, id: teamai_core::ids::AutopilotId) -> CliResult<()> {
        let fut = async {
            let res = self
                .auth(self.client.delete(self.url(&format!("/api/autopilots/{id}"))))
                .send()
                .await?;
            let _ = Self::text_of(res).await?;
            Ok(())
        };
        self.block(fut)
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

    pub fn autopilot_fires(
        &self,
        id: teamai_core::ids::AutopilotId,
        limit: usize,
    ) -> CliResult<Vec<teamai_core::automation::AutopilotFire>> {
        self.block(self.get(&format!("/api/autopilots/{id}/fires?limit={limit}")))
    }

    pub fn rotate_autopilot_secret(
        &self,
        id: teamai_core::ids::AutopilotId,
    ) -> CliResult<teamai_core::automation::Autopilot> {
        self.block(self.post(&format!("/api/autopilots/{id}/rotate-secret"), json!({})))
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
        if filter.overdue {
            pairs.push(("overdue".into(), "1".into()));
        }
        if filter.blocked {
            pairs.push(("blocked".into(), "1".into()));
        }
        if filter.no_due {
            pairs.push(("no_due".into(), "1".into()));
        }
        if filter.no_estimate {
            pairs.push(("no_estimate".into(), "1".into()));
        }
        if let Some(ts) = filter.due_after {
            pairs.push(("due_after".into(), ts.to_string()));
        }
        if let Some(ts) = filter.due_before {
            pairs.push(("due_before".into(), ts.to_string()));
        }
        if let Some(ts) = filter.created_after {
            pairs.push(("created_after".into(), ts.to_string()));
        }
        if let Some(ts) = filter.created_before {
            pairs.push(("created_before".into(), ts.to_string()));
        }
        if let Some(ts) = filter.updated_after {
            pairs.push(("updated_after".into(), ts.to_string()));
        }
        if let Some(ts) = filter.updated_before {
            pairs.push(("updated_before".into(), ts.to_string()));
        }
        if !filter.property_filters.is_empty() {
            pairs.push((
                "properties".into(),
                property_filters_json(&filter.property_filters).to_string(),
            ));
        }
        if filter.sort != teamai_store::IssueSort::Board {
            let sort = match filter.sort {
                teamai_store::IssueSort::Property(id) => format!("property:{id}"),
                other => other.as_str().to_string(),
            };
            pairs.push(("sort".into(), sort));
        }
        if let Some(p) = filter.project_id {
            pairs.push(("project".into(), p.to_string()));
        }
        if filter.unprojected {
            pairs.push(("project".into(), "none".into()));
        }
        if !filter.state_ids.is_empty() {
            let ids: Vec<String> = filter.state_ids.iter().map(ToString::to_string).collect();
            pairs.push(("state".into(), ids.join(",")));
        }
        if let Some(a) = filter.assignee {
            pairs.push(("assignee".into(), a.to_string()));
        } else if filter.unassigned {
            pairs.push(("assignee".into(), "none".into()));
        }
        if let Some(c) = filter.creator {
            pairs.push(("creator".into(), c.to_string()));
        }
        if let Some(p) = filter.parent {
            pairs.push(("parent".into(), p.to_string()));
        }
        if filter.unparented {
            pairs.push(("parent".into(), "none".into()));
        }
        if let Some(p) = filter.priority {
            pairs.push(("priority".into(), p.as_str().into()));
        }
        if !filter.label_ids.is_empty() {
            let ids: Vec<String> = filter.label_ids.iter().map(|l| l.to_string()).collect();
            pairs.push(("label".into(), ids.join(",")));
        }
        if let Some(s) = filter.squad_id {
            pairs.push(("squad".into(), s.to_string()));
        }
        if filter.unsquaded {
            pairs.push(("squad".into(), "none".into()));
        }
        if let Some(l) = filter.limit {
            pairs.push(("limit".into(), l.to_string()));
        }
        if filter.offset > 0 {
            pairs.push(("offset".into(), filter.offset.to_string()));
        }
        if filter.unlabeled {
            pairs.push(("unlabeled".into(), "1".into()));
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

    pub fn subscribe_issue(&self, id: IssueId) -> CliResult<bool> {
        let fut = async {
            let payload: Value = self
                .post(&format!("/api/issues/{id}/subscribe"), json!({}))
                .await?;
            Ok(payload["subscribed"].as_bool().unwrap_or(false))
        };
        self.block(fut)
    }

    pub fn unsubscribe_issue(&self, id: IssueId) -> CliResult<bool> {
        let fut = async {
            let payload: Value = self
                .delete(&format!("/api/issues/{id}/subscribe"))
                .await?;
            Ok(payload["subscribed"].as_bool().unwrap_or(false))
        };
        self.block(fut)
    }

    pub fn issue_subscribers(&self, id: IssueId) -> CliResult<Vec<Member>> {
        let fut = async {
            let payload: Value = self
                .get(&format!("/api/issues/{id}/subscription"))
                .await?;
            serde_json::from_value(payload["subscribers"].clone()).map_err(Into::into)
        };
        self.block(fut)
    }

    pub fn batch_update_issues(
        &self,
        ids: &[IssueId],
        patch: &BatchIssuePatch,
    ) -> CliResult<IssueBatch> {
        let mut body = json!({
            "issue_ids": ids.iter().map(ToString::to_string).collect::<Vec<_>>(),
            "add_labels": patch.add_labels.iter().map(ToString::to_string).collect::<Vec<_>>(),
            "remove_labels": patch.remove_labels.iter().map(ToString::to_string).collect::<Vec<_>>(),
        });
        let object = body.as_object_mut().expect("object");
        if let Some(state_id) = patch.state_id {
            object.insert("state_id".into(), json!(state_id.to_string()));
        }
        if let Some(priority) = patch.priority {
            object.insert("priority".into(), json!(priority.as_str()));
        }
        if let Some(assignee) = patch.assignee {
            object.insert(
                "assignee".into(),
                match assignee {
                    Some(id) => json!(id.to_string()),
                    None => Value::Null,
                },
            );
        }
        if let Some(project) = patch.project_id {
            object.insert(
                "project_id".into(),
                match project {
                    Some(id) => json!(id.to_string()),
                    None => Value::Null,
                },
            );
        }
        if let Some(squad) = patch.squad_id {
            object.insert(
                "squad_id".into(),
                match squad {
                    Some(id) => json!(id.to_string()),
                    None => Value::Null,
                },
            );
        }
        if let Some(stage) = patch.stage {
            object.insert(
                "stage".into(),
                match stage {
                    Some(stage) => json!(stage),
                    None => Value::Null,
                },
            );
        }
        self.block(self.post("/api/issues/batch", body))
    }

    pub fn undo_issue_batch(&self, id: BatchId) -> CliResult<IssueBatch> {
        self.block(self.post(
            &format!("/api/issue-batches/{id}/undo"),
            json!({}),
        ))
    }

    pub fn latest_issue_batch(&self) -> CliResult<Option<IssueBatch>> {
        self.block(self.get("/api/issue-batches/latest"))
    }

    pub fn issue_batches(&self, limit: usize) -> CliResult<Vec<IssueBatch>> {
        let fut = async {
            let payload: Value = self.get(&format!("/api/issue-batches?limit={limit}")).await?;
            serde_json::from_value(payload["batches"].clone()).map_err(Into::into)
        };
        self.block(fut)
    }

    pub fn create_issue(&self, new: &NewIssue) -> CliResult<Issue> {
        let properties: serde_json::Map<String, Value> = new
            .properties
            .iter()
            .map(|(id, value)| (id.to_string(), value.clone()))
            .collect();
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
            "stage": new.stage,
            "properties": Value::Object(properties),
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

    pub fn set_issue_title(&self, id: IssueId, title: &str) -> CliResult<Issue> {
        self.block(self.patch(&format!("/api/issues/{id}"), json!({ "title": title })))
    }

    pub fn set_issue_body(&self, id: IssueId, body: &str) -> CliResult<Issue> {
        self.block(self.patch(&format!("/api/issues/{id}"), json!({ "body": body })))
    }

    pub fn set_issue_priority(&self, id: IssueId, priority: IssuePriority) -> CliResult<Issue> {
        self.block(self.patch(
            &format!("/api/issues/{id}"),
            json!({ "priority": priority }),
        ))
    }

    pub fn set_issue_due(&self, id: IssueId, due_at: Option<i64>) -> CliResult<Issue> {
        self.block(self.patch(
            &format!("/api/issues/{id}"),
            json!({ "due_at": due_at }),
        ))
    }

    pub fn set_issue_estimate(&self, id: IssueId, estimate: Option<i32>) -> CliResult<Issue> {
        self.block(self.patch(
            &format!("/api/issues/{id}"),
            json!({ "estimate": estimate }),
        ))
    }

    pub fn assign_squad(&self, id: IssueId, squad: Option<SquadId>) -> CliResult<Issue> {
        let body = json!({ "squad_id": squad.map(|s| s.to_string()) });
        self.block(self.patch(&format!("/api/issues/{id}"), body))
    }

    pub fn set_parent(&self, id: IssueId, parent: Option<IssueId>) -> CliResult<Issue> {
        let body = json!({ "parent": parent.map(|p| p.to_string()) });
        self.block(self.patch(&format!("/api/issues/{id}"), body))
    }

    pub fn set_stage(&self, id: IssueId, stage: Option<i32>) -> CliResult<Issue> {
        let body = json!({ "stage": stage });
        self.block(self.patch(&format!("/api/issues/{id}"), body))
    }

    pub fn set_issue_project(
        &self,
        id: IssueId,
        project: Option<ProjectId>,
    ) -> CliResult<Issue> {
        let body = json!({ "project_id": project.map(|p| p.to_string()) });
        self.block(self.patch(&format!("/api/issues/{id}"), body))
    }

    pub fn issue_children(&self, parent: IssueId) -> CliResult<Vec<Issue>> {
        self.block(self.get(&format!("/api/issues/{parent}/subtasks")))
    }

    pub fn comment(
        &self,
        id: IssueId,
        body: &str,
    ) -> CliResult<(Comment, Vec<String>, Vec<String>)> {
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
            let queued: Vec<String> = serde_json::from_value(
                payload
                    .get("queued_to")
                    .cloned()
                    .unwrap_or_else(|| json!([])),
            )?;
            Ok((comment, relayed, queued))
        };
        self.block(fut)
    }

    pub fn comments(&self, id: IssueId, limit: usize) -> CliResult<Vec<Comment>> {
        self.block(self.get(&format!("/api/issues/{id}/comments?limit={limit}")))
    }

    pub fn attachments(&self, issue_id: IssueId) -> CliResult<Vec<Attachment>> {
        self.block(self.get(&format!("/api/issues/{issue_id}/attachments")))
    }

    pub fn deliverables(&self, issue_id: IssueId) -> CliResult<Vec<Deliverable>> {
        self.block(self.get(&format!("/api/issues/{issue_id}/deliverables")))
    }

    pub fn attachment(&self, id: AttachmentId) -> CliResult<Attachment> {
        self.block(self.get(&format!("/api/attachments/{id}")))
    }

    pub fn attachment_data(&self, id: AttachmentId) -> CliResult<Vec<u8>> {
        let fut = async {
            let res = self
                .auth(self.client.get(self.url(&format!("/api/attachments/{id}/download"))))
                .send()
                .await?;
            let status = res.status();
            if !status.is_success() {
                let text = res.text().await?;
                let message = serde_json::from_str::<Value>(&text)
                    .ok()
                    .and_then(|v| v["error"].as_str().map(str::to_string))
                    .unwrap_or(text);
                return Err(format!("服务端 {}：{message}", status.as_u16()).into());
            }
            Ok(res.bytes().await?.to_vec())
        };
        self.block(fut)
    }

    pub fn upload_attachment(
        &self,
        issue_id: IssueId,
        comment_id: Option<CommentId>,
        file: NewAttachment,
    ) -> CliResult<Attachment> {
        let fut = async {
            let mut query: Vec<(&str, String)> = vec![
                ("filename", file.filename),
                ("content_type", file.content_type),
            ];
            if let Some(comment_id) = comment_id {
                query.push(("comment_id", comment_id.to_string()));
            }
            let res = self
                .auth(
                    self.client
                        .post(self.url(&format!("/api/issues/{issue_id}/attachments"))),
                )
                .query(&query)
                .header("content-type", "application/octet-stream")
                .body(file.data)
                .send()
                .await?;
            Self::decode(res).await
        };
        self.block(fut)
    }

    pub fn delete_attachment(&self, id: AttachmentId) -> CliResult<Attachment> {
        self.block(self.delete(&format!("/api/attachments/{id}")))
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

    pub fn reviews(&self, id: IssueId) -> CliResult<Vec<Review>> {
        self.block(self.get(&format!("/api/issues/{id}/reviews")))
    }

    pub fn run_logs_filtered(
        &self,
        run: RunId,
        after_seq: i64,
        limit: usize,
        kind: Option<&str>,
    ) -> CliResult<Vec<RunLogEntry>> {
        let mut path = format!("/api/runs/{run}/logs?after_seq={after_seq}&limit={limit}");
        if let Some(kind) = kind {
            path.push_str("&kind=");
            path.push_str(kind);
        }
        self.block(self.get(&path))
    }

    pub fn active_runs(&self) -> CliResult<Vec<Run>> {
        self.block(self.get("/api/runs/active"))
    }

    pub fn usage(&self) -> CliResult<Usage> {
        self.block(self.get("/api/usage"))
    }

    pub fn usage_by_agent(&self) -> CliResult<Vec<AgentUsage>> {
        self.block(self.get("/api/usage/agents"))
    }

    pub fn usage_by_issue(&self, limit: usize) -> CliResult<Vec<IssueUsage>> {
        self.block(self.get(&format!("/api/usage/issues?limit={limit}")))
    }

    pub fn recent_events_kind(
        &self,
        limit: usize,
        kind: Option<&str>,
    ) -> CliResult<Vec<DomainEvent>> {
        let path = match kind {
            Some(kind) => format!("/api/events?limit={limit}&kind={kind}"),
            None => format!("/api/events?limit={limit}"),
        };
        self.block(self.get(&path))
    }

    pub fn issue_events_kind(
        &self,
        issue_id: IssueId,
        limit: usize,
        kind: Option<&str>,
    ) -> CliResult<Vec<DomainEvent>> {
        let path = match kind {
            Some(kind) => {
                format!("/api/events?limit={limit}&issue={issue_id}&kind={kind}")
            }
            None => format!("/api/events?limit={limit}&issue={issue_id}"),
        };
        self.block(self.get(&path))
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

    pub fn retry_run(&self, run: RunId) -> CliResult<RunId> {
        let fut = async {
            let payload: Value = self
                .post(&format!("/api/runs/{run}/retry"), json!({}))
                .await?;
            Ok(serde_json::from_value(payload["run_id"].clone())?)
        };
        self.block(fut)
    }

    // ------------------------------------------------------------ 收件箱

    pub fn inbox_filtered(
        &self,
        unread_only: bool,
        kind: Option<&str>,
        limit: usize,
    ) -> CliResult<Vec<InboxItem>> {
        let mut path = format!("/api/inbox?limit={limit}");
        if unread_only {
            path.push_str("&unread_only=1");
        }
        if let Some(kind) = kind {
            path.push_str("&kind=");
            path.push_str(kind);
        }
        self.block(self.get(&path))
    }

    pub fn mark_all_inbox_read(&self) -> CliResult<usize> {
        let fut = async {
            let payload: Value = self.post("/api/inbox/read_all", json!({})).await?;
            Ok(payload["marked"].as_u64().unwrap_or(0) as usize)
        };
        self.block(fut)
    }

    pub fn unread_count_filtered(&self, kind: Option<&str>) -> CliResult<i64> {
        let fut = async {
            let mut req = self.auth(
                self.client
                    .get(self.url("/api/inbox/unread_count")),
            );
            if let Some(kind) = kind {
                req = req.query(&[("kind", kind)]);
            }
            let res = req.send().await?;
            let payload: Value = Self::decode(res).await?;
            Ok(payload["count"].as_i64().unwrap_or(0))
        };
        self.block(fut)
    }

    pub fn mark_inbox_kinds_read(
        &self,
        kinds: &[teamai_core::collab::InboxKind],
    ) -> CliResult<usize> {
        let joined = kinds
            .iter()
            .map(|k| k.as_str())
            .collect::<Vec<_>>()
            .join(",");
        let path = format!("/api/inbox/read_all?kind={joined}");
        let fut = async {
            let payload: Value = self.post(&path, json!({})).await?;
            Ok(payload["marked"].as_u64().unwrap_or(0) as usize)
        };
        self.block(fut)
    }

    pub fn mark_inbox_read(&self, id: InboxItemId) -> CliResult<()> {
        let fut = async {
            let res = self
                .auth(self.client.post(self.url(&format!("/api/inbox/{id}/read"))))
                .json(&json!({}))
                .send()
                .await?;
            let _ = Self::text_of(res).await?;
            Ok(())
        };
        self.block(fut)
    }

    pub fn mark_inbox_unread(&self, id: InboxItemId) -> CliResult<()> {
        let fut = async {
            let res = self
                .auth(self.client.post(self.url(&format!("/api/inbox/{id}/unread"))))
                .json(&json!({}))
                .send()
                .await?;
            let _ = Self::text_of(res).await?;
            Ok(())
        };
        self.block(fut)
    }

    pub fn delete_inbox(&self, id: InboxItemId) -> CliResult<()> {
        let fut = async {
            let res = self
                .auth(self.client.delete(self.url(&format!("/api/inbox/{id}"))))
                .send()
                .await?;
            let _ = Self::text_of(res).await?;
            Ok(())
        };
        self.block(fut)
    }

    pub fn clear_read_inbox(&self) -> CliResult<usize> {
        let fut = async {
            let payload: Value = self.post("/api/inbox/clear_read", json!({})).await?;
            Ok(payload["removed"].as_u64().unwrap_or(0) as usize)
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

    pub fn create_direct_thread(
        &self,
        agent_id: AgentId,
        title: Option<&str>,
    ) -> CliResult<ChatThread> {
        self.block(self.post(
            "/api/chat/threads",
            json!({
                "agent_id": agent_id.to_string(),
                "title": title,
            }),
        ))
    }

    pub fn rename_thread(&self, id: ChatThreadId, title: &str) -> CliResult<ChatThread> {
        let fut = async {
            let res = self
                .auth(
                    self.client
                        .patch(self.url(&format!("/api/chat/threads/{id}")))
                        .json(&json!({ "title": title })),
                )
                .send()
                .await?;
            Self::decode(res).await
        };
        self.block(fut)
    }

    pub fn delete_thread(&self, id: ChatThreadId) -> CliResult<()> {
        let fut = async {
            let res = self
                .auth(self.client.delete(self.url(&format!("/api/chat/threads/{id}"))))
                .send()
                .await?;
            let _ = Self::text_of(res).await?;
            Ok(())
        };
        self.block(fut)
    }

    pub fn send_message(&self, thread: ChatThreadId, body: &str) -> CliResult<ChatMessage> {
        self.block(self.post(
            &format!("/api/chat/threads/{thread}/messages"),
            json!({ "body": body }),
        ))
    }

    pub fn stop_thread(&self, thread: ChatThreadId) -> CliResult<bool> {
        let fut = async {
            let payload: Value = self
                .post(&format!("/api/chat/threads/{thread}/stop"), json!({}))
                .await?;
            Ok(payload["stopped"].as_bool().unwrap_or(false))
        };
        self.block(fut)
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

    // ------------------------------------------------------------ 集成 / 渠道 / PR

    pub fn integrations_filtered(
        &self,
        enabled: Option<bool>,
        kind: Option<&str>,
    ) -> CliResult<Vec<Integration>> {
        let fut = async {
            let mut req = self.auth(self.client.get(self.url("/api/integrations")));
            if let Some(enabled) = enabled {
                req = req.query(&[("enabled", if enabled { "true" } else { "false" })]);
            }
            if let Some(kind) = kind {
                req = req.query(&[("kind", kind)]);
            }
            let res = req.send().await?;
            Self::decode(res).await
        };
        self.block(fut)
    }

    pub fn create_integration(
        &self,
        name: &str,
        kind: IntegrationKind,
        base_url: Option<String>,
    ) -> CliResult<Integration> {
        self.block(self.post(
            "/api/integrations",
            json!({ "name": name, "kind": kind, "base_url": base_url }),
        ))
    }

    pub fn update_integration(&self, integration: Integration) -> CliResult<Integration> {
        self.block(self.patch(
            &format!("/api/integrations/{}", integration.id),
            json!({
                "name": integration.name,
                "kind": integration.kind,
                "base_url": integration.base_url,
                "config": integration.config,
                "enabled": integration.enabled,
            }),
        ))
    }

    pub fn delete_integration(&self, id: IntegrationId) -> CliResult<()> {
        let fut = async {
            let res = self
                .auth(self.client.delete(self.url(&format!("/api/integrations/{id}"))))
                .send()
                .await?;
            let _ = Self::text_of(res).await?;
            Ok(())
        };
        self.block(fut)
    }

    pub fn channels_filtered(
        &self,
        enabled: Option<bool>,
        kind: Option<&str>,
    ) -> CliResult<Vec<Channel>> {
        let fut = async {
            let mut req = self.auth(self.client.get(self.url("/api/channels")));
            if let Some(enabled) = enabled {
                req = req.query(&[("enabled", if enabled { "true" } else { "false" })]);
            }
            if let Some(kind) = kind {
                req = req.query(&[("kind", kind)]);
            }
            let res = req.send().await?;
            Self::decode(res).await
        };
        self.block(fut)
    }

    pub fn create_channel(
        &self,
        name: &str,
        kind: ChannelKind,
        room: Option<String>,
        enabled: bool,
    ) -> CliResult<Channel> {
        self.block(self.post(
            "/api/channels",
            json!({ "name": name, "kind": kind, "room": room, "enabled": enabled }),
        ))
    }

    pub fn update_channel(&self, channel: Channel) -> CliResult<Channel> {
        self.block(self.patch(
            &format!("/api/channels/{}", channel.id),
            json!({
                "name": channel.name,
                "kind": channel.kind,
                "room": channel.room,
                "config": channel.config,
                "enabled": channel.enabled,
            }),
        ))
    }

    pub fn delete_channel(&self, id: ChannelId) -> CliResult<()> {
        let fut = async {
            let res = self
                .auth(self.client.delete(self.url(&format!("/api/channels/{id}"))))
                .send()
                .await?;
            let _ = Self::text_of(res).await?;
            Ok(())
        };
        self.block(fut)
    }

    pub fn notify_channel(&self, id: ChannelId, text: &str) -> CliResult<()> {
        let fut = async {
            let _: Value = self
                .post(
                    &format!("/api/channels/{id}/notify"),
                    json!({ "text": text }),
                )
                .await?;
            Ok(())
        };
        self.block(fut)
    }

    pub fn pull_requests(&self, issue_id: IssueId) -> CliResult<Vec<PullRequest>> {
        self.block(self.get(&format!("/api/issues/{issue_id}/pull_requests")))
    }

    pub fn link_pull_request(
        &self,
        issue_id: IssueId,
        provider: &str,
        number: i64,
        url: &str,
        integration_id: Option<IntegrationId>,
        head: Option<String>,
        base: Option<String>,
    ) -> CliResult<PullRequest> {
        self.block(self.post(
            &format!("/api/issues/{issue_id}/pull_requests"),
            json!({
                "provider": provider,
                "number": number,
                "url": url,
                "integration_id": integration_id.map(|id| id.to_string()),
                "head": head,
                "base": base,
            }),
        ))
    }

    pub fn update_pull_request_status(
        &self,
        issue_id: IssueId,
        pr_id: PullRequestId,
        status: PullRequestStatus,
    ) -> CliResult<PullRequest> {
        self.block(self.patch(
            &format!("/api/issues/{issue_id}/pull_requests/{pr_id}"),
            json!({ "status": status }),
        ))
    }

    pub fn unlink_pull_request(&self, issue_id: IssueId, pr_id: PullRequestId) -> CliResult<()> {
        let fut = async {
            let res = self
                .auth(self.client.delete(self.url(&format!(
                    "/api/issues/{issue_id}/pull_requests/{pr_id}"
                ))))
                .send()
                .await?;
            let _ = Self::text_of(res).await?;
            Ok(())
        };
        self.block(fut)
    }

    pub fn issue_relations(&self, issue_id: IssueId) -> CliResult<Vec<IssueRelation>> {
        self.block(self.get(&format!("/api/issues/{issue_id}/relations")))
    }

    pub fn add_issue_relation(
        &self,
        from: IssueId,
        to: IssueId,
        kind: RelationKind,
    ) -> CliResult<IssueRelation> {
        self.block(self.post(
            &format!("/api/issues/{from}/relations"),
            json!({ "to": to.to_string(), "kind": kind }),
        ))
    }

    pub fn remove_issue_relation(
        &self,
        from: IssueId,
        to: IssueId,
        kind: RelationKind,
    ) -> CliResult<()> {
        let fut = async {
            let res = self
                .auth(self.client.delete(self.url(&format!(
                    "/api/issues/{from}/relations/{to}?kind={}",
                    kind.as_str()
                ))))
                .send()
                .await?;
            let _ = Self::text_of(res).await?;
            Ok(())
        };
        self.block(fut)
    }

    pub fn open_blockers(&self, issue_id: IssueId) -> CliResult<Vec<IssueId>> {
        self.block(self.get(&format!("/api/issues/{issue_id}/blockers")))
    }
}
