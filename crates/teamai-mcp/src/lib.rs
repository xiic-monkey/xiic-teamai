//! teamai 的 MCP 服务端。
//!
//! 目的只有一个：让正在干活的 agent（mcode、codex、cursor……）能直接读写这个
//! 工作台——查任务、建任务、评论、派活——不用人再切到终端敲 CLI。
//!
//! 传输用 MCP 的 stdio 约定：一行一条 JSON-RPC 消息。协议实现是手写的，
//! 只依赖 `serde_json`：MCP 在这条链路上要的东西很少，引一个 SDK 反而更难对齐版本。

#![recursion_limit = "1024"]

use serde_json::{json, Value};
use std::io::{BufRead, Write};
use std::sync::Arc;
use teamai_core::agent::{Agent, AgentStatus};
use teamai_core::automation::{Autopilot, TriggerKind};
use teamai_core::integration::{
    Channel, ChannelKind, Integration, IntegrationKind, PullRequest, PullRequestStatus,
};
use teamai_core::issue::{Issue, IssuePriority, Label, RelationKind};
use teamai_core::issue_view::{
    BuiltinIssueView, IssueView, IssueViewScopeType, IssueViewScopeVariant, IssueViewVisibility,
    builtin_issue_views,
};
use teamai_core::org::{Role, Skill};
use teamai_core::project::Project;
use teamai_core::property::{
    DEFAULT_OPTION_COLOR, IssueProperty, PropertyConfig, PropertyOption, PropertyType,
};
use teamai_core::ids::ChatThreadId;
use teamai_core::workflow::StateCategory;
use teamai_service::{BatchIssuePatch, NewAttachment, NewIssue, Team, ViewHandle, ViewPatch};
use teamai_store::IssueFilter;

/// 说话用的协议版本。MCP 客户端会拿这个跟自己的版本对一下。
pub const PROTOCOL_VERSION: &str = "2024-11-05";

/// JSON-RPC 错误码（只用到这几个）。
mod code {
    pub const PARSE: i64 = -32700;
    pub const METHOD_NOT_FOUND: i64 = -32601;
}

pub struct McpServer {
    team: Arc<Team>,
    rt: tokio::runtime::Handle,
}

impl McpServer {
    pub fn new(team: Arc<Team>, rt: tokio::runtime::Handle) -> Self {
        Self { team, rt }
    }

    /// 处理一条消息。返回 `None` 表示这是通知，按协议不该回应。
    pub fn handle(&self, msg: &Value) -> Option<Value> {
        let id = msg.get("id").cloned()?;
        let method = msg
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let params = msg.get("params").cloned().unwrap_or(Value::Null);

        let outcome = match method {
            "initialize" => Ok(json!({
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": { "tools": {} },
                "serverInfo": {
                    "name": "teamai",
                    "version": env!("CARGO_PKG_VERSION"),
                },
            })),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": tool_list() })),
            "tools/call" => return Some(self.call_tool(id, &params)),
            other => Err((
                code::METHOD_NOT_FOUND,
                format!("不认识的方法：{other}"),
            )),
        };

        Some(match outcome {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err((c, message)) => json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": c, "message": message },
            }),
        })
    }

    /// `tools/call`。工具自身的失败走 `isError`，不占 JSON-RPC 的 error 通道——
    /// 这样客户端能把「工具说这活干不成」和「协议层出错」分开处理。
    fn call_tool(&self, id: Value, params: &Value) -> Value {
        let name = params.get("name").and_then(Value::as_str).unwrap_or("");
        let args = params.get("arguments").cloned().unwrap_or(json!({}));

        let outcome = self.run_tool(name, &args);
        let (text, is_error) = match outcome {
            Ok(v) => (serde_json::to_string_pretty(&v).unwrap_or_default(), false),
            Err(e) => (e, true),
        };
        json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "content": [{ "type": "text", "text": text }],
                "isError": is_error,
            },
        })
    }

    fn run_tool(&self, name: &str, args: &Value) -> Result<Value, String> {
        match name {
            "teamai_issue_list" => self.issue_list(args),
            "teamai_view_list" => self.view_list(args),
            "teamai_view_get" => self.view_get(args),
            "teamai_view_create" => self.view_create(args),
            "teamai_view_update" => self.view_update(args),
            "teamai_view_delete" => self.view_delete(args),
            "teamai_issue_get" => self.issue_get(args),
            "teamai_issue_create" => self.issue_create(args),
            "teamai_issue_clone" => self.issue_clone(args),
            "teamai_issue_assign" => self.issue_assign(args),
            "teamai_issue_set_project" => self.issue_set_project(args),
            "teamai_issue_move" => self.issue_move(args),
            "teamai_issue_comment" => self.issue_comment(args),
            "teamai_issue_attachments" => self.issue_attachments(args),
            "teamai_issue_deliverables" => self.issue_deliverables(args),
            "teamai_attachment_upload" => self.attachment_upload(args),
            "teamai_attachment_delete" => self.attachment_delete(args),
            "teamai_comment_delete" => self.comment_delete(args),
            "teamai_comment_update" => self.comment_update(args),
            "teamai_issue_update" => self.issue_update(args),
            "teamai_issue_batch_update" => self.issue_batch_update(args),
            "teamai_issue_batch_undo" => self.issue_batch_undo(args),
            "teamai_issue_batch_list" => self.issue_batch_list(args),
            "teamai_issue_subscribe" => self.issue_subscribe(args),
            "teamai_issue_unsubscribe" => self.issue_unsubscribe(args),
            "teamai_issue_subscribers" => self.issue_subscribers(args),
            "teamai_issue_delete" => self.issue_delete(args),
            "teamai_issue_dispatch" => self.issue_dispatch(args),
            "teamai_issue_review" => self.issue_review(args),
            "teamai_agent_list" => self.agent_list(args),
            "teamai_provider_list" => self.provider_list(),
            "teamai_provider_models" => self.provider_models(args),
            "teamai_runtime_list" => self.runtime_list(),
            "teamai_state_list" => self.state_list(),
            "teamai_state_update" => self.state_update(args),
            "teamai_state_create" => self.state_create(args),
            "teamai_state_delete" => self.state_delete(args),
            "teamai_project_workflow_get" => self.project_workflow_get(args),
            "teamai_project_workflow_set" => self.project_workflow_set(args),
            "teamai_project_workflow_reset" => self.project_workflow_reset(args),
            "teamai_runtime_detect" => self.runtime_detect(),
            "teamai_agent_create" => self.agent_create(args),
            "teamai_agent_update" => self.agent_update(args),
            "teamai_agent_delete" => self.agent_delete(args),
            "teamai_project_list" => self.project_list(),
            "teamai_project_doc_list" => self.project_doc_list(args),
            "teamai_project_doc_create" => self.project_doc_create(args),
            "teamai_project_doc_update" => self.project_doc_update(args),
            "teamai_project_doc_history" => self.project_doc_history(args),
            "teamai_project_doc_restore" => self.project_doc_restore(args),
            "teamai_project_doc_comments" => self.project_doc_comments(args),
            "teamai_project_doc_comment_add" => self.project_doc_comment_add(args),
            "teamai_project_doc_comment_update" => self.project_doc_comment_update(args),
            "teamai_project_doc_comment_delete" => self.project_doc_comment_delete(args),
            "teamai_project_doc_comment_resolve" => self.project_doc_comment_resolve(args),
            "teamai_project_doc_delete" => self.project_doc_delete(args),
            "teamai_project_doc_sync" => self.project_doc_sync(args),
            "teamai_project_access_list" => self.project_access_list(args),
            "teamai_project_access_set" => self.project_access_set(args),
            "teamai_project_access_remove" => self.project_access_remove(args),
            "teamai_squad_list" => self.squad_list(),
            "teamai_squad_create" => self.squad_create(args),
            "teamai_squad_update" => self.squad_update(args),
            "teamai_squad_add_member" => self.squad_add_member(args),
            "teamai_squad_remove_member" => self.squad_remove_member(args),
            "teamai_issue_assign_squad" => self.issue_assign_squad(args),
            "teamai_inbox_list" => self.inbox_list(args),
            "teamai_inbox_read" => self.inbox_read(args),
            "teamai_inbox_read_all" => self.inbox_read_all(args),
            "teamai_inbox_unread" => self.inbox_unread(args),
            "teamai_inbox_delete" => self.inbox_delete(args),
            "teamai_inbox_clear_read" => self.inbox_clear_read(args),
            "teamai_run_logs" => self.run_logs(args),
            "teamai_usage" => self.usage(),
            "teamai_usage_by_agent" => self.usage_by_agent(),
            "teamai_usage_by_issue" => self.usage_by_issue(args),
            "teamai_member_list" => self.member_list(args),
            "teamai_member_create" => self.member_create(args),
            "teamai_member_update" => self.member_update(args),
            "teamai_member_delete" => self.member_delete(args),
            "teamai_invitation_list" => self.invitation_list(),
            "teamai_invitation_create" => self.invitation_create(args),
            "teamai_invitation_accept" => self.invitation_accept(args),
            "teamai_invitation_revoke" => self.invitation_revoke(args),
            "teamai_member_agent_access_list" => self.member_agent_access_list(args),
            "teamai_member_agent_access_set" => self.member_agent_access_set(args),
            "teamai_member_agent_access_remove" => self.member_agent_access_remove(args),
            "teamai_member_token_list" => self.member_token_list(),
            "teamai_member_token_create" => self.member_token_create(args),
            "teamai_member_token_remove" => self.member_token_remove(args),
            "teamai_autopilot_fires" => self.autopilot_fires(args),
            "teamai_autopilot_list" => self.autopilot_list(args),
            "teamai_autopilot_create" => self.autopilot_create(args),
            "teamai_autopilot_update" => self.autopilot_update(args),
            "teamai_autopilot_delete" => self.autopilot_delete(args),
            "teamai_autopilot_fire" => self.autopilot_fire(args),
            "teamai_autopilot_rotate_secret" => self.autopilot_rotate_secret(args),
            "teamai_project_create" => self.project_create(args),
            "teamai_project_update" => self.project_update(args),
            "teamai_project_delete" => self.project_delete(args),
            "teamai_workspace_info" => self.workspace_info(),
            "teamai_workspace_update" => self.workspace_update(args),
            "teamai_workspace_create" => self.workspace_create(args),
            "teamai_workspace_delete" => self.workspace_delete(args),
            "teamai_workspace_list" => self.workspace_list(),
            "teamai_workspace_switch" => self.workspace_switch(args),
            "teamai_chat_thread_list" => self.chat_thread_list(),
            "teamai_chat_thread_create" => self.chat_thread_create(args),
            "teamai_chat_thread_rename" => self.chat_thread_rename(args),
            "teamai_chat_thread_delete" => self.chat_thread_delete(args),
            "teamai_chat_message_list" => self.chat_message_list(args),
            "teamai_chat_send" => self.chat_send(args),
            "teamai_chat_dispatch" => self.chat_dispatch(args),
            "teamai_chat_stop" => self.chat_stop(args),
            "teamai_search" => self.search(args),
            "teamai_events" => self.events(args),
            "teamai_integration_list" => self.integration_list(args),
            "teamai_integration_create" => self.integration_create(args),
            "teamai_integration_update" => self.integration_update(args),
            "teamai_integration_delete" => self.integration_delete(args),
            "teamai_channel_list" => self.channel_list(args),
            "teamai_channel_create" => self.channel_create(args),
            "teamai_channel_update" => self.channel_update(args),
            "teamai_channel_delete" => self.channel_delete(args),
            "teamai_channel_notify" => self.channel_notify(args),
            "teamai_label_list" => self.label_list(),
            "teamai_label_create" => self.label_create(args),
            "teamai_label_update" => self.label_update(args),
            "teamai_label_delete" => self.label_delete(args),
            "teamai_skill_list" => self.skill_list(args),
            "teamai_skill_create" => self.skill_create(args),
            "teamai_skill_update" => self.skill_update(args),
            "teamai_skill_delete" => self.skill_delete(args),
            "teamai_skill_sync" => self.skill_sync(),
            "teamai_issue_pr_list" => self.issue_pr_list(args),
            "teamai_issue_pr_add" => self.issue_pr_add(args),
            "teamai_issue_pr_status" => self.issue_pr_status(args),
            "teamai_issue_pr_remove" => self.issue_pr_remove(args),
            "teamai_run_cancel" => self.run_cancel(args),
            "teamai_run_retry" => self.run_retry(args),
            "teamai_issue_relation_list" => self.issue_relation_list(args),
            "teamai_issue_relation_add" => self.issue_relation_add(args),
            "teamai_issue_relation_remove" => self.issue_relation_remove(args),
            "teamai_issue_blockers" => self.issue_blockers(args),
            "teamai_issue_label_add" => self.issue_label_add(args),
            "teamai_issue_label_remove" => self.issue_label_remove(args),
            "teamai_property_list" => self.property_list(args),
            "teamai_property_get" => self.property_get(args),
            "teamai_property_create" => self.property_create(args),
            "teamai_property_update" => self.property_update(args),
            "teamai_property_archive" => self.property_archive(args),
            "teamai_property_unarchive" => self.property_unarchive(args),
            "teamai_issue_property_list" => self.issue_property_list(args),
            "teamai_issue_property_set" => self.issue_property_set(args),
            "teamai_issue_property_unset" => self.issue_property_unset(args),
            "teamai_issue_set_parent" => self.issue_set_parent(args),
            "teamai_issue_subtasks" => self.issue_subtasks(args),
            other => Err(format!("没有这个工具：{other}（先调 tools/list 看清单）")),
        }
    }

    // ------------------------------------------------------------ 读

    fn issue_list(&self, args: &Value) -> Result<Value, String> {
        let mut filter = if let Some(raw) = args.get("view").and_then(Value::as_str) {
            self.team
                .view_filter(&self.team.me(), raw)
                .map_err(|e| e.to_string())?
        } else {
            IssueFilter::default()
        };
        filter.limit = Some(
            args.get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(50) as usize,
        );
        if let Some(text) = args.get("search").and_then(Value::as_str) {
            filter.search = Some(text.to_string());
        }
        if args.get("open_only").and_then(Value::as_bool) == Some(true) {
            filter.open_only = true;
        }
        if args.get("overdue").and_then(Value::as_bool) == Some(true) {
            filter.overdue = true;
        }
        if args.get("unlabeled").and_then(Value::as_bool) == Some(true) {
            filter.unlabeled = true;
        }
        if args.get("blocked").and_then(Value::as_bool) == Some(true) {
            filter.blocked = true;
        }
        if args.get("no_due").and_then(Value::as_bool) == Some(true) {
            filter.no_due = true;
        }
        if args.get("no_estimate").and_then(Value::as_bool) == Some(true) {
            filter.no_estimate = true;
        }
        filter.due_after = parse_due_bound_arg(args, "due_after")?;
        filter.due_before = parse_due_bound_arg(args, "due_before")?;
        filter.created_after = parse_due_bound_arg(args, "created_after")?;
        filter.created_before = parse_due_bound_arg(args, "created_before")?;
        filter.updated_after = parse_due_bound_arg(args, "updated_after")?;
        filter.updated_before = parse_due_bound_arg(args, "updated_before")?;
        if let Some(raw) = args.get("sort").and_then(Value::as_str) {
            filter.sort = self
                .team
                .resolve_issue_sort(raw)
                .map_err(|e| e.to_string())?;
        }
        if let Some(offset) = args.get("offset").and_then(Value::as_u64) {
            filter.offset = offset.min(100_000) as usize;
        }
        if let Some(want) = args.get("state").and_then(Value::as_str) {
            for part in want.split(',').map(str::trim).filter(|p| !p.is_empty()) {
                filter.state_ids.push(self.resolve_state(part)?.id);
            }
        }
        if let Some(squad) = args.get("squad").and_then(Value::as_str) {
            let squad = squad.trim();
            if matches!(
                squad.to_ascii_lowercase().as_str(),
                "none" | "-" | "0" | "null"
            ) {
                filter.unsquaded = true;
            } else {
                filter.squad_id = Some(self.find_squad(squad)?.id);
            }
        }
        if let Some(project) = args.get("project").and_then(Value::as_str) {
            let project = project.trim();
            if matches!(
                project.to_ascii_lowercase().as_str(),
                "none" | "-" | "0" | "null"
            ) {
                filter.unprojected = true;
            } else {
                filter.project_id = Some(self.find_project(project)?.id);
            }
        }
        if let Some(assignee) = args.get("assignee").and_then(Value::as_str) {
            let assignee = assignee.trim();
            if assignee == "none" || assignee == "-" || assignee == "unassigned" || assignee.is_empty() {
                filter.unassigned = true;
            } else {
                filter.assignee = Some(self.find_member(assignee)?.id);
            }
        }
        if let Some(raw) = args.get("creator").and_then(Value::as_str) {
            let raw = raw.trim();
            if raw == "我" || raw.eq_ignore_ascii_case("me") {
                filter.creator = Some(self.team.me().id);
            } else {
                filter.creator = Some(self.find_member(raw)?.id);
            }
        }
        if let Some(raw) = args.get("parent").and_then(Value::as_str) {
            let raw = raw.trim();
            if matches!(raw.to_ascii_lowercase().as_str(), "none" | "-" | "0" | "null") {
                filter.unparented = true;
            } else {
                filter.parent = Some(self.find_issue(&json!({"key": raw}))?.id);
            }
        }
        if let Some(priority) = args.get("priority").and_then(Value::as_str) {
            filter.priority = Some(priority.parse::<IssuePriority>()?);
        }
        if let Some(label) = args.get("label").and_then(Value::as_str) {
            for part in label.split(',').map(str::trim).filter(|p| !p.is_empty()) {
                filter.label_ids.push(self.find_label(part)?.id);
            }
        }
        if let Some(raw) = args.get("properties") {
            let value = Value::Object(json_object_arg(raw, "properties")?);
            filter.property_filters = self
                .team
                .property_filters_from_json(&value)
                .map_err(|e| e.to_string())?;
        }

        let mut count_filter = filter.clone();
        count_filter.limit = None;
        count_filter.offset = 0;
        let total = self
            .team
            .issues(&count_filter)
            .map_err(|e| e.to_string())?
            .len();
        let issues = self.team.issues(&filter).map_err(|e| e.to_string())?;
        let states = self.team.states().map_err(|e| e.to_string())?;
        let projects = self.team.projects().map_err(|e| e.to_string())?;
        let members = self.team.members().map_err(|e| e.to_string())?;
        let squads = self.team.squads().map_err(|e| e.to_string())?;
        let labels = self.team.labels().map_err(|e| e.to_string())?;
        let properties = self.team.properties(true).map_err(|e| e.to_string())?;

        let rows: Vec<Value> = issues
            .iter()
            .map(|i| {
                let key = i
                    .project_id
                    .and_then(|p| projects.iter().find(|x| x.id == p))
                    .map(|p| p.issue_key(i.number))
                    .unwrap_or_else(|| format!("#{}", i.number));
                let project = i
                    .project_id
                    .and_then(|p| projects.iter().find(|x| x.id == p));
                json!({
                    "key": key,
                    "title": i.title,
                    "project": project.map(|p| p.key.clone()),
                    "project_name": project.map(|p| p.name.clone()),
                    "state": states.iter().find(|s| s.id == i.state_id).map(|s| s.name.clone()),
                    "category": states.iter().find(|s| s.id == i.state_id).map(|s| enum_name(s.category)),
                    "priority": i.priority.label(),
                    "stage": i.stage,
                    "due_at": i.due_at,
                    "due_date": i.due_at.map(teamai_core::time::format_date),
                    "estimate": i.estimate,
                    "assignee": i.assignee
                        .and_then(|m| members.iter().find(|x| x.id == m))
                        .map(|m| m.name.clone()),
                    "creator": i.creator
                        .and_then(|m| members.iter().find(|x| x.id == m))
                        .map(|m| m.name.clone()),
                    "parent": i.parent
                        .and_then(|pid| self.team.issue(pid).ok())
                        .map(|p| self.key_of(p.project_id, p.number)),
                    "squad": i.squad_id
                        .and_then(|s| squads.iter().find(|x| x.id == s))
                        .map(|s| s.name.clone()),
                    "labels": i
                        .labels
                        .iter()
                        .filter_map(|id| labels.iter().find(|l| l.id == *id))
                        .map(|l| l.name.clone())
                        .collect::<Vec<_>>(),
                    "properties": property_values_map(i, &properties, &members),
                    "created_at": i.created_at,
                    "updated_at": i.updated_at,
                })
            })
            .collect();
        Ok(json!({ "count": rows.len(), "total": total, "issues": rows }))
    }

    fn view_list(&self, args: &Value) -> Result<Value, String> {
        let scope_type = match args.get("scope_type").and_then(Value::as_str) {
            None | Some("") | Some("all") => None,
            Some(raw) => Some(
                raw.parse::<IssueViewScopeType>()
                    .map_err(|e: String| e)?,
            ),
        };
        let scope_id = match args.get("scope_id").and_then(Value::as_str) {
            Some(raw) if scope_type == Some(IssueViewScopeType::Project) => {
                Some(self.find_project(raw)?.id)
            }
            Some(_) => {
                return Err("只有 scope_type=project 时才能传 scope_id".into());
            }
            None => None,
        };
        let views = self
            .team
            .list_views(&self.team.me(), scope_type, scope_id)
            .map_err(|e| e.to_string())?;
        let include_builtins = args
            .get("include_builtins")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let builtins: Vec<Value> = if include_builtins {
            builtin_issue_views().iter().map(builtin_view_json).collect()
        } else {
            Vec::new()
        };
        Ok(json!({
            "count": views.len(),
            "views": views.iter().map(view_json).collect::<Vec<_>>(),
            "builtins": builtins,
        }))
    }

    fn view_get(&self, args: &Value) -> Result<Value, String> {
        let raw = view_ref_arg(args)?;
        match self
            .team
            .resolve_view(&self.team.me(), &raw)
            .map_err(|e| e.to_string())?
        {
            ViewHandle::Saved(view) => Ok(view_json(&view)),
            ViewHandle::Builtin(view) => Ok(builtin_view_json(&view)),
        }
    }

    fn view_create(&self, args: &Value) -> Result<Value, String> {
        let name = args
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or("缺少视图名 name")?;
        let scope_type = args
            .get("scope_type")
            .and_then(Value::as_str)
            .unwrap_or("workspace")
            .parse::<IssueViewScopeType>()
            .map_err(|e: String| e)?;
        let scope_id = match scope_type {
            IssueViewScopeType::Project => {
                let raw = args
                    .get("scope_id")
                    .and_then(Value::as_str)
                    .ok_or("项目视图必须提供 scope_id")?;
                Some(self.find_project(raw)?.id)
            }
            _ => None,
        };
        let mut view = IssueView::new(
            self.team.workspace().id,
            self.team.me().id,
            name,
            scope_type,
            scope_id,
        );
        if let Some(raw) = args.get("scope_variant").and_then(Value::as_str) {
            view.scope_variant = view_variant_arg(raw)?;
        }
        if let Some(raw) = args.get("visibility").and_then(Value::as_str) {
            view.visibility = raw
                .parse::<IssueViewVisibility>()
                .map_err(|e: String| e)?;
        }
        if let Some(version) = args.get("definition_version").and_then(Value::as_i64) {
            view.definition_version = version as i32;
        }
        if args.get("query").is_some() && !args["query"].is_null() {
            view.query = view_object_arg(args, "query")?;
        }
        if args.get("display").is_some() && !args["display"].is_null() {
            view.display = view_object_arg(args, "display")?;
        }
        let created = self
            .team
            .create_view(&self.team.me(), view)
            .map_err(|e| e.to_string())?;
        Ok(view_json(&created))
    }

    fn view_update(&self, args: &Value) -> Result<Value, String> {
        let raw = view_ref_arg(args)?;
        let existing = match self
            .team
            .resolve_view(&self.team.me(), &raw)
            .map_err(|e| e.to_string())?
        {
            ViewHandle::Saved(view) => view,
            ViewHandle::Builtin(_) => return Err("内置视图不能编辑".into()),
        };
        let mut patch = ViewPatch {
            expected_revision: args
                .get("expected_revision")
                .and_then(Value::as_i64)
                .or(Some(existing.revision)),
            ..Default::default()
        };
        if let Some(name) = args.get("name").and_then(Value::as_str) {
            patch.name = Some(name.to_string());
        }
        if let Some(raw) = args.get("visibility").and_then(Value::as_str) {
            patch.visibility = Some(raw.parse::<IssueViewVisibility>().map_err(|e: String| e)?);
        }
        if let Some(value) = args.get("scope_variant") {
            match value {
                Value::Null => patch.scope_variant = Some(None),
                Value::String(text) => patch.scope_variant = Some(view_variant_arg(text)?),
                _ => return Err("scope_variant 必须是字符串或 null".into()),
            }
        }
        if let Some(version) = args.get("definition_version").and_then(Value::as_i64) {
            patch.definition_version = Some(version as i32);
        }
        if args.get("query").is_some() && !args["query"].is_null() {
            patch.query = Some(view_object_arg(args, "query")?);
        }
        if args.get("display").is_some() && !args["display"].is_null() {
            patch.display = Some(view_object_arg(args, "display")?);
        }
        let updated = self
            .team
            .update_view(&self.team.me(), existing.id, patch)
            .map_err(|e| e.to_string())?;
        Ok(view_json(&updated))
    }

    fn view_delete(&self, args: &Value) -> Result<Value, String> {
        let raw = view_ref_arg(args)?;
        let view = match self
            .team
            .resolve_view(&self.team.me(), &raw)
            .map_err(|e| e.to_string())?
        {
            ViewHandle::Saved(view) => view,
            ViewHandle::Builtin(_) => return Err("内置视图不能删除".into()),
        };
        self.team
            .delete_view(&self.team.me(), view.id)
            .map_err(|e| e.to_string())?;
        Ok(json!({"deleted": true, "id": view.id.to_string(), "name": view.name}))
    }

    fn issue_get(&self, args: &Value) -> Result<Value, String> {
        let issue = self.find_issue(args)?;
        let states = self.team.states().map_err(|e| e.to_string())?;
        let projects = self.team.projects().map_err(|e| e.to_string())?;
        let members = self.team.members().map_err(|e| e.to_string())?;
        let squads = self.team.squads().map_err(|e| e.to_string())?;
        let labels = self.team.labels().map_err(|e| e.to_string())?;
        let properties = self.team.properties(true).map_err(|e| e.to_string())?;
        let attachments = self.team.attachments(issue.id).map_err(|e| e.to_string())?;
        let deliverables = self.team.deliverables(issue.id).map_err(|e| e.to_string())?;
        let squad = issue
            .squad_id
            .and_then(|id| squads.iter().find(|s| s.id == id));
        let project = issue
            .project_id
            .and_then(|id| projects.iter().find(|p| p.id == id));
        let squad_json = match squad {
            Some(s) => {
                let roster: Vec<String> = self
                    .team
                    .squad_members(s.id)
                    .unwrap_or_default()
                    .iter()
                    .filter_map(|id| members.iter().find(|m| &m.id == id))
                    .map(|m| m.name.clone())
                    .collect();
                json!({
                    "name": s.name,
                    "leader": s.leader_id
                        .and_then(|id| members.iter().find(|m| m.id == id))
                        .map(|m| m.name.clone()),
                    "members": roster,
                })
            }
            None => Value::Null,
        };
        let key = projects
            .iter()
            .find(|p| Some(p.id) == issue.project_id)
            .map(|p| p.issue_key(issue.number))
            .unwrap_or_else(|| format!("#{}", issue.number));
        let state = states.iter().find(|s| s.id == issue.state_id);

        let comments: Vec<Value> = self
            .team
            .comments(issue.id, 50)
            .unwrap_or_default()
            .into_iter()
            .map(|c| {
                json!({
                    "id": c.id.to_string(),
                    "author": c.author.and_then(|a| members.iter().find(|m| m.id == a))
                        .map(|m| m.name.clone()),
                    "body": c.body,
                    "at": c.created_at,
                    "updated_at": c.updated_at,
                })
            })
            .collect();

        let subtasks: Vec<Value> = self
            .team
            .issue_children(issue.id)
            .unwrap_or_default()
            .into_iter()
            .map(|child| {
                let state = states.iter().find(|s| s.id == child.state_id);
                json!({
                    "key": self.key_of(child.project_id, child.number),
                    "title": child.title,
                    "stage": child.stage,
                    "state": state.map(|s| s.name.clone()),
                    "category": state.map(|s| enum_name(s.category)),
                })
            })
            .collect();
        let blockers: Vec<Value> = self
            .team
            .open_blockers(issue.id)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|id| self.team.issue(id).ok())
            .map(|blocker| {
                json!({
                    "key": self.key_of(blocker.project_id, blocker.number),
                    "title": blocker.title,
                })
            })
            .collect();
        let relations: Vec<Value> = self
            .team
            .issue_relations(issue.id)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|rel| {
                let peer_id = if rel.from == issue.id { rel.to } else { rel.from };
                let peer = self.team.issue(peer_id).ok()?;
                Some(json!({
                    "kind": rel.kind.label(),
                    "key": self.key_of(peer.project_id, peer.number),
                    "title": peer.title,
                }))
            })
            .collect();

        let runs: Vec<Value> = self
            .team
            .runs(issue.id, 5)
            .unwrap_or_default()
            .into_iter()
            .map(|r| {
                json!({
                    "run": r.id.to_string(),
                    "attempt": r.attempt,
                    "status": r.status.label(),
                    "branch": r.branch,
                    "error": r.error,
                    "started_at": r.started_at,
                    "ended_at": r.ended_at,
                    "tokens": r.usage.total_tokens(),
                    "cost_usd": r.usage.cost_usd(),
                })
            })
            .collect();
        let pull_requests: Vec<Value> = self
            .team
            .pull_requests(issue.id)
            .unwrap_or_default()
            .into_iter()
            .map(|pr| {
                json!({
                    "id": pr.id.to_string(),
                    "provider": pr.provider,
                    "number": pr.number,
                    "url": pr.url,
                    "status": pr.status.label(),
                    "head": pr.head,
                    "base": pr.base,
                })
            })
            .collect();
        let activities: Vec<Value> = self
            .team
            .store()
            .list_activities(issue.id, 20)
            .unwrap_or_default()
            .into_iter()
            .map(|a| {
                let summary = a.kind.summary(|sid| {
                    states
                        .iter()
                        .find(|s| s.id == sid)
                        .map(|s| s.name.clone())
                        .unwrap_or_else(|| "-".into())
                });
                json!({
                    "id": a.id.to_string(),
                    "actor": a.actor.and_then(|m| members.iter().find(|x| x.id == m))
                        .map(|m| m.name.clone()),
                    "at": a.at,
                    "summary": summary,
                    "kind": serde_json::to_value(&a.kind).unwrap_or(Value::Null),
                })
            })
            .collect();
        let reviews: Vec<Value> = self
            .team
            .reviews(issue.id)
            .unwrap_or_default()
            .into_iter()
            .map(|r| {
                json!({
                    "id": r.id.to_string(),
                    "reviewer": r.reviewer.and_then(|m| members.iter().find(|x| x.id == m))
                        .map(|m| m.name.clone()),
                    "verdict": r.verdict.label(),
                    "body": r.body,
                    "run": r.run_id.map(|id| id.to_string()),
                    "at": r.created_at,
                })
            })
            .collect();

        Ok(json!({
            "key": key,
            "title": issue.title,
            "body": issue.body,
            "state": state.map(|s| s.name.clone()),
            "category": state.map(|s| enum_name(s.category)),
            "priority": issue.priority.label(),
            "stage": issue.stage,
            "due_at": issue.due_at,
            "due_date": issue.due_at.map(teamai_core::time::format_date),
            "estimate": issue.estimate,
            "assignee": issue.assignee
                .and_then(|m| members.iter().find(|x| x.id == m))
                .map(|m| m.name.clone()),
            "creator": issue.creator
                .and_then(|m| members.iter().find(|x| x.id == m))
                .map(|m| m.name.clone()),
            "created_at": issue.created_at,
            "updated_at": issue.updated_at,
            "closed_at": issue.closed_at,
            "project": project.map(|p| json!({
                "id": p.id.to_string(),
                "key": p.key,
                "name": p.name,
                "vcs": serde_json::to_value(&p.vcs).unwrap_or(Value::Null),
                "repo_url": p.repo_url,
                "default_branch": p.default_branch,
            })),
            "squad": squad_json,
            "labels": issue
                .labels
                .iter()
                .filter_map(|id| labels.iter().find(|l| l.id == *id))
                .map(|l| l.name.clone())
                .collect::<Vec<_>>(),
            "properties": property_values_map(&issue, &properties, &members),
            "attachments": attachments,
            "deliverables": deliverables,
            "parent": issue.parent.and_then(|pid| self.team.issue(pid).ok()).map(|p| json!({
                "key": self.key_of(p.project_id, p.number),
                "title": p.title,
            })),
            "subtasks": subtasks,
            "blockers": blockers,
            "relations": relations,
            "pull_requests": pull_requests,
            "activities": activities,
            "reviews": reviews,
            "comments": comments,
            "runs": runs,
        }))
    }

    fn run_logs(&self, args: &Value) -> Result<Value, String> {
        let issue = self.find_issue(args)?;
        let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(80) as usize;
        let run = match args
            .get("run")
            .or_else(|| args.get("run_id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(raw) => {
                let run_id = raw
                    .parse::<teamai_core::ids::RunId>()
                    .map_err(|_| format!("无法解析的运行编号：{raw}"))?;
                self.team
                    .runs(issue.id, 500)
                    .map_err(|e| e.to_string())?
                    .into_iter()
                    .find(|r| r.id == run_id)
                    .ok_or_else(|| format!("这个任务没有这次运行：{raw}"))?
            }
            None => {
                let Some(run) = self
                    .team
                    .runs(issue.id, 1)
                    .map_err(|e| e.to_string())?
                    .into_iter()
                    .next()
                else {
                    return Ok(json!({ "run": null, "logs": [], "note": "这个任务还没跑过" }));
                };
                run
            }
        };
        let kind = args.get("kind").and_then(Value::as_str);
        let logs: Vec<Value> = self
            .team
            .run_logs_filtered(run.id, 0, limit, kind)
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|l| {
                json!({
                    "kind": format!("{:?}", l.kind).to_lowercase(),
                    "text": l.text().unwrap_or(""),
                    "at": l.at,
                })
            })
            .collect();
        Ok(json!({
            "run": run.id.to_string(),
            "status": run.status.label(),
            "attempt": run.attempt,
            "error": run.error,
            "logs": logs,
        }))
    }

    fn agent_list(&self, args: &Value) -> Result<Value, String> {
        let enabled = match args.get("enabled") {
            None | Some(Value::Null) => None,
            Some(Value::Bool(value)) => Some(*value),
            Some(Value::String(raw)) => match raw.trim().to_ascii_lowercase().as_str() {
                "true" | "1" | "yes" | "enabled" | "启用" => Some(true),
                "false" | "0" | "no" | "disabled" | "停用" => Some(false),
                other => return Err(format!("enabled 应为 true/false：{other}")),
            },
            _ => return Err("enabled 必须是布尔值".into()),
        };
        let agents = self
            .team
            .agents_filtered(enabled)
            .map_err(|e| e.to_string())?;
        let rows: Vec<Value> = agents
            .iter()
            .map(|a| self.agent_json(a))
            .collect();
        Ok(json!({ "count": rows.len(), "agents": rows }))
    }

    fn runtime_list(&self) -> Result<Value, String> {
        let rows: Vec<Value> = self
            .team
            .runtimes()
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|r| {
                json!({
                    "id": r.id.to_string(),
                    "name": r.name,
                    "kind": r.kind.label(),
                    "host": r.host,
                    "status": r.status.label(),
                    "last_seen_at": r.last_seen_at,
                })
            })
            .collect();
        Ok(json!({ "count": rows.len(), "runtimes": rows }))
    }

    fn provider_list(&self) -> Result<Value, String> {
        let rows: Vec<Value> = self
            .team
            .providers()
            .into_iter()
            .map(|p| {
                json!({
                    "name": p.name,
                    "display_name": p.display_name,
                    "command": p.command,
                    "executable": p.executable,
                    "protocol": p.protocol.code(),
                    "acp": p.protocol.is_acp(),
                    "description": p.description,
                    "builtin": p.builtin,
                    "env_key": p.env_key,
                    "models": p.models,
                })
            })
            .collect();
        Ok(json!({ "count": rows.len(), "providers": rows }))
    }

    fn provider_models(&self, args: &Value) -> Result<Value, String> {
        let name = args
            .get("provider")
            .and_then(Value::as_str)
            .ok_or("必须给 provider")?;
        let provider = self
            .team
            .providers()
            .into_iter()
            .find(|p| p.name == name || p.display_name == name)
            .ok_or_else(|| format!("找不到 provider：{name}"))?;
        let default = provider
            .models
            .iter()
            .find(|m| m.is_default)
            .map(|m| m.id.clone());
        Ok(json!({
            "provider": provider.name,
            "count": provider.models.len(),
            "default": default,
            "models": provider.models,
        }))
    }

    fn state_list(&self) -> Result<Value, String> {
        let rows: Vec<Value> = self
            .team
            .states()
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|s| {
                json!({
                    "id": s.id.to_string(),
                    "name": s.name,
                    "category": enum_name(s.category),
                    "color": s.color,
                    "position": s.position,
                })
            })
            .collect();
        Ok(json!({ "count": rows.len(), "states": rows }))
    }

    fn state_update(&self, args: &Value) -> Result<Value, String> {
        let raw = args
            .get("state")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or("必须给 state（列名、类别或编号）")?;
        let state = self.resolve_state(raw)?;
        let name = args
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let color = args
            .get("color")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let direction = args
            .get("direction")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if direction.is_some() && (name.is_some() || color.is_some()) {
            return Err("direction 不能与 name/color 同时使用".into());
        }
        if let Some(direction) = direction {
            let states = self
                .team
                .move_workflow_state(state.id, direction)
                .map_err(|e| e.to_string())?;
            let moved = states
                .iter()
                .find(|s| s.id == state.id)
                .ok_or("移动后找不到状态列")?;
            return Ok(json!({
                "id": moved.id.to_string(),
                "name": moved.name,
                "category": enum_name(moved.category),
                "color": moved.color,
                "position": moved.position,
                "order": states.iter().map(|s| s.name.clone()).collect::<Vec<_>>(),
            }));
        }
        if name.is_none() && color.is_none() {
            return Err("至少提供 name 或 color".into());
        }
        let updated = self
            .team
            .update_workflow_state(state.id, name, color)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "id": updated.id.to_string(),
            "name": updated.name,
            "category": enum_name(updated.category),
            "color": updated.color,
        }))
    }

    fn state_create(&self, args: &Value) -> Result<Value, String> {
        let name = args
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or("必须给 name（状态列名称）")?;
        let raw_category = args
            .get("category")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or("必须给 category（backlog/todo/in_progress/in_review/done/cancelled）")?;
        let category = parse_category(raw_category)
            .ok_or_else(|| format!("未知状态类别：{raw_category}"))?;
        let color = args
            .get("color")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let state = self
            .team
            .create_workflow_state(name, category, color)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "id": state.id.to_string(),
            "name": state.name,
            "category": enum_name(state.category),
            "color": state.color,
            "position": state.position,
        }))
    }

    fn state_delete(&self, args: &Value) -> Result<Value, String> {
        let raw = args
            .get("state")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or("必须给 state（列名、类别或编号）")?;
        let state = self.resolve_state(raw)?;
        let removed = self
            .team
            .delete_workflow_state(state.id)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "id": removed.id.to_string(),
            "name": removed.name,
            "deleted": true,
        }))
    }

    fn state_rows(&self, states: &[teamai_core::workflow::WorkflowState]) -> Vec<Value> {
        states
            .iter()
            .map(|state| {
                json!({
                    "id": state.id.to_string(),
                    "name": state.name,
                    "category": enum_name(state.category),
                    "color": state.color,
                    "position": state.position,
                })
            })
            .collect()
    }

    fn workflow_value(
        &self,
        workflow: teamai_core::project::ProjectWorkflow,
    ) -> Value {
        let states = self.state_rows(&workflow.states);
        json!({
            "project_id": workflow.project_id.to_string(),
            "custom": workflow.custom,
            "count": states.len(),
            "states": states,
        })
    }

    fn project_workflow_get(&self, args: &Value) -> Result<Value, String> {
        let raw = args
            .get("project")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or("必须给 project（项目短码、名字或编号）")?;
        let project = self.find_project(raw)?;
        let workflow = self
            .team
            .project_workflow_info(project.id)
            .map_err(|e| e.to_string())?;
        Ok(self.workflow_value(workflow))
    }

    fn project_workflow_set(&self, args: &Value) -> Result<Value, String> {
        let raw = args
            .get("project")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or("必须给 project（项目短码、名字或编号）")?;
        let project = self.find_project(raw)?;
        let states = args
            .get("states")
            .ok_or("必须给 states（状态名/编号数组，或逗号分隔字符串）")?;
        let items: Vec<String> = match states {
            Value::Array(values) => {
                let mut items = Vec::with_capacity(values.len());
                for value in values {
                    let item = value
                        .as_str()
                        .ok_or("states 数组里每项都必须是字符串")?
                        .trim();
                    if !item.is_empty() {
                        items.push(item.to_string());
                    }
                }
                items
            }
            Value::String(text) => text
                .split(',')
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .map(str::to_string)
                .collect(),
            _ => return Err("states 必须是字符串数组或逗号分隔字符串".into()),
        };
        if items.is_empty() {
            return Err("states 不能为空；重置工作流请用 teamai_project_workflow_reset".into());
        }
        let mut ids = Vec::with_capacity(items.len());
        for item in &items {
            ids.push(self.resolve_state(item)?.id);
        }
        let workflow = self
            .team
            .set_project_workflow(project.id, &ids)
            .map_err(|e| e.to_string())?;
        Ok(self.workflow_value(workflow))
    }

    fn project_workflow_reset(&self, args: &Value) -> Result<Value, String> {
        let raw = args
            .get("project")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or("必须给 project（项目短码、名字或编号）")?;
        let project = self.find_project(raw)?;
        let workflow = self
            .team
            .reset_project_workflow(project.id)
            .map_err(|e| e.to_string())?;
        Ok(self.workflow_value(workflow))
    }

    fn runtime_detect(&self) -> Result<Value, String> {
        let rows: Vec<Value> = self
            .team
            .detect_local_runtime_apps()
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|a| {
                json!({
                    "runtime_id": a.runtime_id.to_string(),
                    "provider": a.provider,
                    "version": a.version,
                    "path": a.path,
                    "detected_at": a.detected_at,
                })
            })
            .collect();
        Ok(json!({ "count": rows.len(), "apps": rows }))
    }

    fn agent_json(&self, a: &Agent) -> Value {
        json!({
            "id": a.id.to_string(),
            "name": a.name,
            "provider": a.provider,
            "model": a.model,
            "thinking_level": a.thinking_level,
            "mcp_config": a.mcp_config,
            "system_prompt": a.system_prompt,
            "status": a.status.label(),
            "disabled": a.status == AgentStatus::Disabled,
            "max_concurrency": a.max_concurrency,
            "runtime_id": a.runtime_id.map(|r| r.to_string()),
        })
    }

    fn parse_agent_runtime(&self, value: &Value) -> Result<Option<teamai_core::ids::RuntimeId>, String> {
        match value {
            Value::Null => Ok(None),
            Value::String(raw) => {
                let raw = raw.trim();
                if raw.is_empty() || raw == "local" || raw == "本机" || raw == "none" {
                    return Ok(None);
                }
                raw.parse::<teamai_core::ids::RuntimeId>()
                    .map(Some)
                    .map_err(|_| format!("无法解析的运行时编号：{raw}"))
            }
            _ => Err("runtime 必须是运行时编号、local 或 null".into()),
        }
    }

    fn parse_agent_mcp_config(&self, value: &Value) -> Result<Option<Value>, String> {
        match value {
            Value::Null => Ok(None),
            Value::Object(_) => Ok(Some(value.clone())),
            Value::String(raw) if raw.trim().is_empty() => Ok(None),
            Value::String(raw) => {
                let parsed: Value = serde_json::from_str(raw)
                    .map_err(|e| format!("mcp_config 不是合法 JSON：{e}"))?;
                match parsed {
                    Value::Null => Ok(None),
                    Value::Object(_) => Ok(Some(parsed)),
                    _ => Err("mcp_config 必须是 JSON 对象或 null".into()),
                }
            }
            _ => Err("mcp_config 必须是对象、JSON 字符串或 null".into()),
        }
    }

    fn agent_create(&self, args: &Value) -> Result<Value, String> {
        let name = args
            .get("name")
            .and_then(Value::as_str)
            .ok_or("必须给 name")?;
        let provider = args
            .get("provider")
            .and_then(Value::as_str)
            .unwrap_or("mcode");
        let mut agent = Agent::new(self.team.workspace().id, name, provider);
        if let Some(model) = args.get("model").and_then(Value::as_str) {
            agent.model = if model.trim().is_empty() {
                None
            } else {
                Some(model.trim().to_string())
            };
        }
        if let Some(level) = args
            .get("thinking_level")
            .or_else(|| args.get("thinking"))
            .and_then(Value::as_str)
        {
            agent.thinking_level = if level.trim().is_empty() {
                None
            } else {
                Some(level.trim().to_string())
            };
        }
        if let Some(value) = args.get("mcp_config") {
            agent.mcp_config = self.parse_agent_mcp_config(value)?;
        }
        if let Some(prompt) = args.get("system_prompt").and_then(Value::as_str) {
            agent.system_prompt = prompt.to_string();
        }
        if let Some(n) = args.get("max_concurrency").and_then(Value::as_u64) {
            agent.max_concurrency = n.max(1) as u32;
        }
        if let Some(runtime) = args.get("runtime") {
            agent.runtime_id = self.parse_agent_runtime(runtime)?;
        }
        let agent = self
            .team
            .create_agent(agent)
            .map_err(|e| e.to_string())?;
        Ok(self.agent_json(&agent))
    }

    fn agent_update(&self, args: &Value) -> Result<Value, String> {
        let raw = args
            .get("agent")
            .and_then(Value::as_str)
            .or_else(|| args.get("id").and_then(Value::as_str))
            .ok_or("必须给 agent（名字或编号）")?;
        let mut agent = self.find_agent(raw)?;
        if let Some(name) = args.get("name").and_then(Value::as_str) {
            agent.name = name.to_string();
        }
        if let Some(provider) = args.get("provider").and_then(Value::as_str) {
            agent.provider = provider.to_string();
        }
        if let Some(value) = args.get("model") {
            agent.model = match value {
                Value::Null => None,
                Value::String(s) if s.trim().is_empty() => None,
                Value::String(s) => Some(s.trim().to_string()),
                _ => return Err("model 必须是字符串或 null".into()),
            };
        }
        if let Some(value) = args
            .get("thinking_level")
            .or_else(|| args.get("thinking"))
        {
            agent.thinking_level = match value {
                Value::Null => None,
                Value::String(s) if s.trim().is_empty() => None,
                Value::String(s) => Some(s.trim().to_string()),
                _ => return Err("thinking_level 必须是字符串或 null".into()),
            };
        }
        if let Some(value) = args.get("mcp_config") {
            agent.mcp_config = self.parse_agent_mcp_config(value)?;
        }
        if let Some(prompt) = args.get("system_prompt").and_then(Value::as_str) {
            agent.system_prompt = prompt.to_string();
        }
        if let Some(n) = args.get("max_concurrency").and_then(Value::as_u64) {
            agent.max_concurrency = n.max(1) as u32;
        }
        if let Some(enabled) = args.get("enabled").and_then(Value::as_bool) {
            agent.status = if enabled {
                if agent.status == AgentStatus::Disabled {
                    AgentStatus::Idle
                } else {
                    agent.status
                }
            } else {
                AgentStatus::Disabled
            };
        }
        if let Some(runtime) = args.get("runtime") {
            agent.runtime_id = self.parse_agent_runtime(runtime)?;
        }
        let agent = self
            .team
            .update_agent(agent)
            .map_err(|e| e.to_string())?;
        Ok(self.agent_json(&agent))
    }

    fn agent_delete(&self, args: &Value) -> Result<Value, String> {
        let raw = args
            .get("agent")
            .and_then(Value::as_str)
            .or_else(|| args.get("id").and_then(Value::as_str))
            .ok_or("必须给 agent（名字或编号）")?;
        let agent = self.find_agent(raw)?;
        self.team
            .delete_agent(agent.id)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "id": agent.id.to_string(),
            "name": agent.name,
            "deleted": true,
        }))
    }

    fn project_list(&self) -> Result<Value, String> {
        let projects = self.team.projects().map_err(|e| e.to_string())?;
        let rows: Vec<Value> = projects
            .iter()
            .map(|p| json!({ "name": p.name, "key": p.key }))
            .collect();
        Ok(json!({ "count": rows.len(), "projects": rows }))
    }

    fn workspace_info(&self) -> Result<Value, String> {
        let ws = self.team.workspace();
        let me = self.team.me();
        let usage = self.team.usage_total().map_err(|e| e.to_string())?;
        Ok(json!({
            "id": ws.id.to_string(),
            "name": ws.name,
            "slug": ws.slug,
            "me": { "id": me.id.to_string(), "name": me.name, "role": me.role.label() },
            "states": self.team.states().map_err(|e| e.to_string())?.len(),
            "members": self.team.members().map_err(|e| e.to_string())?.len(),
            "agents": self.team.agents().map_err(|e| e.to_string())?.len(),
            "usage": {
                "input_tokens": usage.input_tokens,
                "output_tokens": usage.output_tokens,
                "total_tokens": usage.total_tokens(),
                "cost_usd": usage.cost_usd(),
            },
        }))
    }

    fn workspace_update(&self, args: &Value) -> Result<Value, String> {
        let name = args.get("name").and_then(Value::as_str);
        let slug = args.get("slug").and_then(Value::as_str);
        if name.is_none() && slug.is_none() {
            return Err("至少给 name 或 slug 之一".into());
        }
        let default_selector = self.team.workspace().id.to_string();
        let selector = args
            .get("workspace")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&default_selector);
        let ws = self
            .team
            .update_workspace(selector, name, slug)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "id": ws.id.to_string(),
            "name": ws.name,
            "slug": ws.slug,
            "updated": true,
        }))
    }

    fn workspace_create(&self, args: &Value) -> Result<Value, String> {
        let name = args
            .get("name")
            .and_then(Value::as_str)
            .ok_or("必须给 name（工作区名字）")?;
        let slug = args
            .get("slug")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let switch = args.get("switch").and_then(Value::as_bool) == Some(true);
        let ws = self
            .team
            .create_workspace(name, slug)
            .map_err(|e| e.to_string())?;
        if switch {
            let switched = self
                .team
                .switch_workspace(&ws.id.to_string())
                .map_err(|e| e.to_string())?;
            return Ok(json!({
                "id": switched.id.to_string(),
                "name": switched.name,
                "slug": switched.slug,
                "switched": true,
                "current": true,
            }));
        }
        Ok(json!({
            "id": ws.id.to_string(),
            "name": ws.name,
            "slug": ws.slug,
            "switched": false,
            "current": false,
        }))
    }

    fn workspace_delete(&self, args: &Value) -> Result<Value, String> {
        let selector = args
            .get("workspace")
            .and_then(Value::as_str)
            .ok_or("必须给 workspace（slug 或编号）")?;
        let ws = self
            .team
            .delete_workspace(selector)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "id": ws.id.to_string(),
            "name": ws.name,
            "slug": ws.slug,
            "deleted": true,
        }))
    }

    fn workspace_list(&self) -> Result<Value, String> {
        let current = self.team.workspace().id;
        let rows: Vec<Value> = self
            .team
            .workspaces()
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|w| {
                json!({
                    "id": w.id.to_string(),
                    "name": w.name,
                    "slug": w.slug,
                    "current": w.id == current,
                })
            })
            .collect();
        Ok(json!({ "count": rows.len(), "workspaces": rows }))
    }

    fn workspace_switch(&self, args: &Value) -> Result<Value, String> {
        let selector = args
            .get("workspace")
            .and_then(Value::as_str)
            .ok_or("必须给 workspace（slug 或编号）")?;
        let ws = self
            .team
            .switch_workspace(selector)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "id": ws.id.to_string(),
            "name": ws.name,
            "slug": ws.slug,
            "switched": true,
        }))
    }

    fn chat_thread_from_args(&self, args: &Value) -> Result<teamai_core::automation::ChatThread, String> {
        let raw = args
            .get("thread")
            .and_then(Value::as_str)
            .or_else(|| args.get("id").and_then(Value::as_str))
            .ok_or("必须给 thread（会话编号）")?;
        let id: ChatThreadId = raw
            .trim()
            .parse()
            .map_err(|_| format!("会话编号无效：{raw}"))?;
        self.team.thread(id).map_err(|e| e.to_string())
    }

    fn chat_thread_list(&self) -> Result<Value, String> {
        let rows: Vec<Value> = self
            .team
            .threads()
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|t| {
                let count = self.team.messages(t.id, 500).map(|m| m.len()).unwrap_or(0);
                json!({
                    "id": t.id.to_string(),
                    "title": t.title,
                    "direct": t.is_direct(),
                    "owner": t.owner.map(|m| m.to_string()),
                    "agent_id": t.agent_id.map(|a| a.to_string()),
                    "participants": t.participants.iter().map(|p| p.to_string()).collect::<Vec<_>>(),
                    "message_count": count,
                    "created_at": t.created_at,
                    "updated_at": t.updated_at,
                })
            })
            .collect();
        Ok(json!({ "count": rows.len(), "threads": rows }))
    }

    fn chat_thread_create(&self, args: &Value) -> Result<Value, String> {
        let title = args.get("title").and_then(Value::as_str);
        let thread = match args
            .get("agent")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(name) => {
                let agent = self.find_agent(name)?;
                self.team
                    .create_direct_thread(agent.id, title, None)
                    .map_err(|e| e.to_string())?
            }
            None => {
                let title = title.ok_or("必须给 title（会话标题）或 agent（私聊智能体）")?;
                self.team
                    .create_thread(title)
                    .map_err(|e| e.to_string())?
            }
        };
        Ok(json!({
            "id": thread.id.to_string(),
            "title": thread.title,
            "direct": thread.is_direct(),
            "agent_id": thread.agent_id.map(|a| a.to_string()),
            "created_at": thread.created_at,
        }))
    }

    fn chat_thread_rename(&self, args: &Value) -> Result<Value, String> {
        let thread = self.chat_thread_from_args(args)?;
        let title = args
            .get("title")
            .and_then(Value::as_str)
            .ok_or("必须给 title（新标题）")?;
        let thread = self
            .team
            .rename_thread(thread.id, title)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "id": thread.id.to_string(),
            "title": thread.title,
            "renamed": true,
        }))
    }

    fn chat_thread_delete(&self, args: &Value) -> Result<Value, String> {
        let thread = self.chat_thread_from_args(args)?;
        self.team
            .delete_thread(thread.id)
            .map_err(|e| e.to_string())?;
        Ok(json!({ "id": thread.id.to_string(), "deleted": true }))
    }

    fn chat_message_list(&self, args: &Value) -> Result<Value, String> {
        let thread = self.chat_thread_from_args(args)?;
        let limit = args
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(200)
            .clamp(1, 2000) as usize;
        let members = self.team.members().map_err(|e| e.to_string())?;
        let rows: Vec<Value> = self
            .team
            .messages(thread.id, limit)
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|m| {
                let author = m
                    .author
                    .and_then(|id| members.iter().find(|x| x.id == id))
                    .map(|x| x.name.clone());
                json!({
                    "id": m.id.to_string(),
                    "thread_id": m.thread_id.to_string(),
                    "author": m.author.map(|a| a.to_string()),
                    "author_name": author,
                    "body": m.body,
                    "created_at": m.created_at,
                })
            })
            .collect();
        Ok(json!({
            "thread": thread.id.to_string(),
            "title": thread.title,
            "count": rows.len(),
            "messages": rows,
        }))
    }

    fn chat_send(&self, args: &Value) -> Result<Value, String> {
        let thread = self.chat_thread_from_args(args)?;
        let body = args
            .get("body")
            .and_then(Value::as_str)
            .ok_or("必须给 body（消息正文）")?;
        let team = Arc::clone(&self.team);
        let body = body.to_string();
        let message = self
            .rt
            .block_on(async move { team.send_message(thread.id, body) })
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "id": message.id.to_string(),
            "thread": message.thread_id.to_string(),
            "body": message.body,
            "direct": thread.is_direct(),
            "created_at": message.created_at,
        }))
    }

    fn chat_stop(&self, args: &Value) -> Result<Value, String> {
        let thread = self.chat_thread_from_args(args)?;
        let stopped = self
            .team
            .stop_thread(thread.id)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "thread": thread.id.to_string(),
            "stopped": stopped,
        }))
    }

    fn chat_dispatch(&self, args: &Value) -> Result<Value, String> {
        let thread = self.chat_thread_from_args(args)?;
        let raw_message = args
            .get("message")
            .and_then(Value::as_str)
            .or_else(|| args.get("message_id").and_then(Value::as_str))
            .ok_or("必须给 message（消息编号）")?;
        let message_id: teamai_core::ids::ChatMessageId = raw_message
            .trim()
            .parse()
            .map_err(|_| format!("消息编号无效：{raw_message}"))?;
        let messages = self
            .team
            .messages(thread.id, 500)
            .map_err(|e| e.to_string())?;
        let message = messages
            .into_iter()
            .find(|m| m.id == message_id)
            .ok_or_else(|| format!("找不到消息：{raw_message}"))?;
        let agent = match args
            .get("agent")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(name) => self.find_agent(name)?,
            None => self
                .team
                .agents()
                .map_err(|e| e.to_string())?
                .into_iter()
                .next()
                .ok_or("还没有智能体，先用 teamai_agent_create 加一个")?,
        };
        let (issue_id, run_id) = self
            .team
            .dispatch_from_chat(thread.id, message.id, agent.id)
            .map_err(|e| e.to_string())?;
        let issue = self.team.issue(issue_id).map_err(|e| e.to_string())?;
        Ok(json!({
            "issue_id": issue_id.to_string(),
            "key": self.key_of(issue.project_id, issue.number),
            "run_id": run_id.to_string(),
            "agent": agent.name,
        }))
    }

    fn search(&self, args: &Value) -> Result<Value, String> {
        let query = args
            .get("query")
            .and_then(Value::as_str)
            .or_else(|| args.get("q").and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or("必须给 query（搜索关键词）")?;
        let limit = args
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(20)
            .clamp(1, 100) as usize;
        let kind = args
            .get("kind")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let results = self
            .team
            .search_filtered(query, limit, kind)
            .map_err(|e| e.to_string())?;
        serde_json::to_value(&results).map_err(|e| e.to_string())
    }

    fn events(&self, args: &Value) -> Result<Value, String> {
        let limit = args
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(30) as usize;
        let kind = args
            .get("kind")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let events = match args
            .get("issue")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(key) => {
                let issue = self.find_issue(&json!({ "key": key }))?;
                self.team
                    .issue_events_kind(issue.id, limit, kind)
                    .map_err(|e| e.to_string())?
            }
            None => self
                .team
                .recent_events_kind(limit, kind)
                .map_err(|e| e.to_string())?,
        };
        let rows: Vec<Value> = events
            .iter()
            .map(|e| {
                json!({
                    "seq": e.seq,
                    "at": e.at,
                    "issue_id": e.issue_id.map(|i| i.to_string()),
                    "run_id": e.run_id.map(|r| r.to_string()),
                    "kind": serde_json::to_value(&e.kind).unwrap_or(Value::Null),
                    "summary": e.kind.summary(),
                })
            })
            .collect();
        Ok(json!({ "count": rows.len(), "events": rows }))
    }

    fn project_doc_list(&self, args: &Value) -> Result<Value, String> {
        let project = self.find_project(
            args.get("project")
                .and_then(Value::as_str)
                .ok_or("必须给 project（项目短码、名字或 id）")?,
        )?;
        let docs = self
            .team
            .project_docs_filtered(
                project.id,
                args.get("source")
                    .and_then(Value::as_str)
                    .map(str::trim),
            )
            .map_err(|e| e.to_string())?;
        let rows: Vec<Value> = docs
            .iter()
            .map(|d| {
                json!({
                    "id": d.id.to_string(),
                    "title": d.title,
                    "body": d.body,
                    "revision": d.revision,
                    "source": serde_json::to_value(&d.source).unwrap_or(Value::Null),
                })
            })
            .collect();
        Ok(json!({
            "project": project.key,
            "count": rows.len(),
            "docs": rows,
        }))
    }

    fn project_doc_create(&self, args: &Value) -> Result<Value, String> {
        let project = self.find_project(
            args.get("project")
                .and_then(Value::as_str)
                .ok_or("必须给 project（项目短码、名字或 id）")?,
        )?;
        let title = args
            .get("title")
            .and_then(Value::as_str)
            .ok_or("必须给 title")?;
        let body = args
            .get("body")
            .and_then(Value::as_str)
            .ok_or("必须给 body")?;
        let doc = self
            .team
            .create_project_doc(teamai_core::project::ProjectDoc::new(
                project.id, title, body,
            ))
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "project": project.key,
            "id": doc.id.to_string(),
            "title": doc.title,
            "revision": doc.revision,
        }))
    }

    fn project_doc_update(&self, args: &Value) -> Result<Value, String> {
        let id = args
            .get("id")
            .and_then(Value::as_str)
            .ok_or("必须给 id（文档编号，先用 teamai_project_doc_list 查）")?;
        let mut doc = self.find_project_doc(id)?;
        if let Some(title) = args.get("title").and_then(Value::as_str) {
            doc.title = title.to_string();
        }
        if let Some(body) = args.get("body").and_then(Value::as_str) {
            doc.body = body.to_string();
        }
        let base_revision = match args
            .get("base_revision")
            .or_else(|| args.get("expected_revision"))
        {
            None | Some(Value::Null) => None,
            Some(value) => Some(parse_positive_revision(value, "base_revision")?),
        };
        let message = args
            .get("message")
            .or_else(|| args.get("note"))
            .and_then(Value::as_str);
        let doc = self
            .team
            .update_project_doc_checked(doc, base_revision, message)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "id": doc.id.to_string(),
            "title": doc.title,
            "revision": doc.revision,
            "updated": true,
        }))
    }

    fn project_doc_history(&self, args: &Value) -> Result<Value, String> {
        let id = args
            .get("id")
            .or_else(|| args.get("doc"))
            .and_then(Value::as_str)
            .ok_or("必须给 id（文档编号）")?;
        let doc = self.find_project_doc(id)?;
        let revisions = self
            .team
            .doc_revisions(doc.project_id, doc.id)
            .map_err(|e| e.to_string())?;
        let members = self.team.members().map_err(|e| e.to_string())?;
        let rows: Vec<Value> = revisions
            .iter()
            .map(|revision| {
                json!({
                    "revision": revision.revision,
                    "title": revision.title,
                    "body": revision.body,
                    "author_id": revision.author.map(|id| id.to_string()),
                    "author_name": revision.author.and_then(|id| {
                        members.iter().find(|m| m.id == id).map(|m| m.name.clone())
                    }),
                    "note": revision.note,
                    "created_at": revision.created_at,
                })
            })
            .collect();
        Ok(json!({
            "id": doc.id.to_string(),
            "current_revision": doc.revision,
            "count": rows.len(),
            "revisions": rows,
        }))
    }

    fn project_doc_restore(&self, args: &Value) -> Result<Value, String> {
        let id = args
            .get("id")
            .or_else(|| args.get("doc"))
            .and_then(Value::as_str)
            .ok_or("必须给 id（文档编号）")?;
        let revision = args
            .get("revision")
            .ok_or("必须给 revision（版本号）")?;
        let revision = parse_positive_revision(revision, "revision")?;
        let doc = self.find_project_doc(id)?;
        let restored = self
            .team
            .restore_project_doc_revision(doc.project_id, doc.id, revision)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "id": restored.id.to_string(),
            "title": restored.title,
            "revision": restored.revision,
            "restored_from": revision,
        }))
    }

    fn project_doc_comments(&self, args: &Value) -> Result<Value, String> {
        let id = args
            .get("id")
            .or_else(|| args.get("doc"))
            .and_then(Value::as_str)
            .ok_or("必须给 id（文档编号）")?;
        let doc = self.find_project_doc(id)?;
        let comments = self
            .team
            .doc_comments(doc.project_id, doc.id)
            .map_err(|e| e.to_string())?;
        let members = self.team.members().map_err(|e| e.to_string())?;
        let rows: Vec<Value> = comments
            .iter()
            .map(|comment| {
                json!({
                    "id": comment.id.to_string(),
                    "parent_id": comment.parent_id.map(|id| id.to_string()),
                    "author_id": comment.author.map(|id| id.to_string()),
                    "author_name": comment.author.and_then(|id| {
                        members.iter().find(|m| m.id == id).map(|m| m.name.clone())
                    }),
                    "body": comment.body,
                    "quote": comment.quote,
                    "resolved": comment.resolved,
                    "created_at": comment.created_at,
                    "updated_at": comment.updated_at,
                })
            })
            .collect();
        Ok(json!({
            "id": doc.id.to_string(),
            "title": doc.title,
            "count": rows.len(),
            "comments": rows,
        }))
    }

    fn project_doc_comment_add(&self, args: &Value) -> Result<Value, String> {
        let id = args
            .get("id")
            .or_else(|| args.get("doc"))
            .and_then(Value::as_str)
            .ok_or("必须给 id（文档编号）")?;
        let body = args
            .get("body")
            .and_then(Value::as_str)
            .ok_or("必须给 body")?;
        let doc = self.find_project_doc(id)?;
        let parent = match args
            .get("parent_id")
            .or_else(|| args.get("reply_to"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
        {
            Some(raw) => Some(
                raw.parse::<teamai_core::ids::DocCommentId>()
                    .map_err(|_| format!("无法解析的评论编号：{raw}"))?,
            ),
            None => None,
        };
        let comment = self
            .team
            .add_doc_comment(
                doc.project_id,
                doc.id,
                body,
                args.get("quote").and_then(Value::as_str),
                parent,
            )
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "id": comment.id.to_string(),
            "doc_id": doc.id.to_string(),
            "parent_id": comment.parent_id.map(|id| id.to_string()),
            "resolved": comment.resolved,
        }))
    }

    fn project_doc_comment_update(&self, args: &Value) -> Result<Value, String> {
        let (doc, comment_id) = self.comment_target_doc_and_id(args)?;
        let body = args
            .get("body")
            .and_then(Value::as_str)
            .ok_or("必须给 body")?;
        let comment = self
            .team
            .update_doc_comment(doc.project_id, doc.id, comment_id, body)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "id": comment.id.to_string(),
            "doc_id": doc.id.to_string(),
            "body": comment.body,
            "updated": true,
        }))
    }

    fn project_doc_comment_delete(&self, args: &Value) -> Result<Value, String> {
        let (doc, comment_id) = self.comment_target_doc_and_id(args)?;
        self.team
            .delete_doc_comment(doc.project_id, doc.id, comment_id)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "id": comment_id.to_string(),
            "doc_id": doc.id.to_string(),
            "deleted": true,
        }))
    }

    fn project_doc_comment_resolve(&self, args: &Value) -> Result<Value, String> {
        let (doc, comment_id) = self.comment_target_doc_and_id(args)?;
        let resolved = match args.get("resolved").and_then(Value::as_bool) {
            Some(resolved) => resolved,
            None => !args
                .get("reopen")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        };
        let comment = self
            .team
            .set_doc_comment_resolved(doc.project_id, doc.id, comment_id, resolved)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "id": comment.id.to_string(),
            "doc_id": doc.id.to_string(),
            "resolved": comment.resolved,
        }))
    }

    fn project_doc_delete(&self, args: &Value) -> Result<Value, String> {
        let id = args
            .get("id")
            .and_then(Value::as_str)
            .ok_or("必须给 id（文档编号，先用 teamai_project_doc_list 查）")?;
        let doc = self.find_project_doc(id)?;
        self.team
            .delete_project_doc(doc.project_id, doc.id)
            .map_err(|e| e.to_string())?;
        Ok(json!({ "id": doc.id.to_string(), "deleted": true }))
    }

    fn project_doc_sync(&self, args: &Value) -> Result<Value, String> {
        let project = self.find_project(
            args.get("project")
                .and_then(Value::as_str)
                .ok_or("必须给 project（项目短码、名字或 id）")?,
        )?;
        let report = self
            .team
            .sync_repo_project_docs(project.id)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "project": project.key,
            "dir": report.dir,
            "created": report.created,
            "updated": report.updated,
            "unchanged": report.unchanged,
            "removed": report.removed,
            "skipped_local": report.skipped_local,
        }))
    }

    fn project_access_list(&self, args: &Value) -> Result<Value, String> {
        let project = self.find_project(
            args.get("project")
                .and_then(Value::as_str)
                .ok_or("必须给 project（项目短码、名字或 id）")?,
        )?;
        let access = self
            .team
            .project_access(project.id)
            .map_err(|e| e.to_string())?;
        let members = self.team.members().map_err(|e| e.to_string())?;
        let rows: Vec<Value> = access
            .iter()
            .map(|a| {
                json!({
                    "member_id": a.member_id.to_string(),
                    "member_name": members.iter().find(|m| m.id == a.member_id).map(|m| m.name.clone()),
                    "level": a.level.as_str(),
                    "level_label": a.level.label(),
                })
            })
            .collect();
        Ok(json!({
            "project": project.key,
            "count": rows.len(),
            "access": rows,
        }))
    }

    fn project_access_set(&self, args: &Value) -> Result<Value, String> {
        let project = self.find_project(
            args.get("project")
                .and_then(Value::as_str)
                .ok_or("必须给 project（项目短码、名字或 id）")?,
        )?;
        let member_name = args
            .get("member")
            .and_then(Value::as_str)
            .ok_or("必须给 member（成员名字或编号）")?;
        let member = self.find_member(member_name)?;
        let level: teamai_core::project::AccessLevel = args
            .get("level")
            .and_then(Value::as_str)
            .unwrap_or("read")
            .parse()?;
        let access = self
            .team
            .set_project_access(project.id, member.id, level)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "project": project.key,
            "member_id": member.id.to_string(),
            "member_name": member.name,
            "level": access.level.as_str(),
            "level_label": access.level.label(),
            "saved": true,
        }))
    }

    fn project_access_remove(&self, args: &Value) -> Result<Value, String> {
        let project = self.find_project(
            args.get("project")
                .and_then(Value::as_str)
                .ok_or("必须给 project（项目短码、名字或 id）")?,
        )?;
        let member_name = args
            .get("member")
            .and_then(Value::as_str)
            .ok_or("必须给 member（成员名字或编号）")?;
        let member = self.find_member(member_name)?;
        self.team
            .remove_project_access(project.id, member.id)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "project": project.key,
            "member_id": member.id.to_string(),
            "member_name": member.name,
            "removed": true,
        }))
    }

    fn squad_list(&self) -> Result<Value, String> {
        let squads = self.team.squads().map_err(|e| e.to_string())?;
        let members = self.team.members().map_err(|e| e.to_string())?;
        let rows: Vec<Value> = squads
            .iter()
            .map(|s| {
                let roster: Vec<String> = self
                    .team
                    .squad_members(s.id)
                    .unwrap_or_default()
                    .iter()
                    .filter_map(|id| members.iter().find(|m| &m.id == id))
                    .map(|m| {
                        if m.is_agent() {
                            format!("{}（智能体）", m.name)
                        } else {
                            m.name.clone()
                        }
                    })
                    .collect();
                json!({
                    "name": s.name,
                    "description": s.description,
                    "leader": s.leader_id
                        .and_then(|id| members.iter().find(|m| m.id == id))
                        .map(|m| m.name.clone()),
                    "members": roster,
                })
            })
            .collect();
        Ok(json!({ "count": rows.len(), "squads": rows }))
    }

    fn inbox_list(&self, args: &Value) -> Result<Value, String> {
        let unread_only = args.get("unread_only").and_then(Value::as_bool) == Some(true);
        let kind = args
            .get("kind")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let limit = args
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(50)
            .clamp(1, 500) as usize;
        let items = self
            .team
            .inbox_filtered_kinds(unread_only, kind, limit)
            .map_err(|e| e.to_string())?;
        let unread_count = self
            .team
            .unread_count_filtered(kind)
            .map_err(|e| e.to_string())?;
        let rows: Vec<Value> = items
            .iter()
            .map(|i| {
                json!({
                    "id": i.id.to_string(),
                    "kind": i.kind.label(),
                    "kind_key": i.kind.as_str(),
                    "title": i.title,
                    "unread": i.is_unread(),
                })
            })
            .collect();
        Ok(json!({
            "count": rows.len(),
            "unread_count": unread_count,
            "items": rows
        }))
    }

    fn inbox_read(&self, args: &Value) -> Result<Value, String> {
        let raw = args
            .get("id")
            .and_then(Value::as_str)
            .ok_or("必须给 id（收件箱编号）")?;
        let id: teamai_core::ids::InboxItemId = raw
            .parse()
            .map_err(|_| format!("无法解析的收件箱编号：{raw}"))?;
        self.team
            .mark_inbox_read(id)
            .map_err(|e| e.to_string())?;
        Ok(json!({ "id": id.to_string(), "read": true }))
    }

    fn inbox_read_all(&self, args: &Value) -> Result<Value, String> {
        let raw = args
            .get("kind")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let count = match raw {
            Some(raw) => {
                let mut kinds = Vec::new();
                for part in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                    let kind = teamai_core::collab::InboxKind::parse(part)
                        .ok_or_else(|| format!("未知通知类型：{part}"))?;
                    if !kinds.contains(&kind) {
                        kinds.push(kind);
                    }
                }
                self.team
                    .mark_inbox_kinds_read(&kinds)
                    .map_err(|e| e.to_string())?
            }
            None => self.team.mark_all_inbox_read().map_err(|e| e.to_string())?,
        };
        Ok(json!({ "count": count }))
    }

    fn inbox_unread(&self, args: &Value) -> Result<Value, String> {
        let raw = args
            .get("id")
            .and_then(Value::as_str)
            .ok_or("必须给 id（收件箱编号）")?;
        let id: teamai_core::ids::InboxItemId = raw
            .parse()
            .map_err(|_| format!("无法解析的收件箱编号：{raw}"))?;
        self.team
            .mark_inbox_unread(id)
            .map_err(|e| e.to_string())?;
        Ok(json!({ "id": id.to_string(), "unread": true }))
    }

    fn inbox_delete(&self, args: &Value) -> Result<Value, String> {
        let raw = args
            .get("id")
            .and_then(Value::as_str)
            .ok_or("必须给 id（收件箱编号）")?;
        let id: teamai_core::ids::InboxItemId = raw
            .parse()
            .map_err(|_| format!("无法解析的收件箱编号：{raw}"))?;
        self.team
            .delete_inbox(id)
            .map_err(|e| e.to_string())?;
        Ok(json!({ "id": id.to_string(), "deleted": true }))
    }

    fn inbox_clear_read(&self, _args: &Value) -> Result<Value, String> {
        let removed = self
            .team
            .clear_read_inbox()
            .map_err(|e| e.to_string())?;
        Ok(json!({ "removed": removed }))
    }

    fn usage(&self) -> Result<Value, String> {
        let usage = self.team.usage_total().map_err(|e| e.to_string())?;
        Ok(json!({
            "total_tokens": usage.total_tokens(),
            "context": usage.context_label(),
            "cost_usd": usage.cost_usd(),
        }))
    }

    fn usage_by_agent(&self) -> Result<Value, String> {
        let rows: Vec<Value> = self
            .team
            .usage_by_agent()
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|u| {
                json!({
                    "agent_id": u.agent_id.to_string(),
                    "name": u.name,
                    "input_tokens": u.usage.input_tokens,
                    "output_tokens": u.usage.output_tokens,
                    "total_tokens": u.usage.total_tokens(),
                    "cost_usd": u.usage.cost_usd(),
                })
            })
            .collect();
        Ok(json!({ "count": rows.len(), "agents": rows }))
    }

    fn usage_by_issue(&self, args: &Value) -> Result<Value, String> {
        let limit = args
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(10) as usize;
        let rows: Vec<Value> = self
            .team
            .usage_by_issue(limit)
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|u| {
                json!({
                    "issue_id": u.issue_id.to_string(),
                    "key": u.key,
                    "title": u.title,
                    "total_tokens": u.usage.total_tokens(),
                    "cost_usd": u.usage.cost_usd(),
                })
            })
            .collect();
        Ok(json!({ "count": rows.len(), "issues": rows }))
    }

    fn member_list(&self, args: &Value) -> Result<Value, String> {
        let role = args.get("role").and_then(Value::as_str);
        let kind = args.get("kind").and_then(Value::as_str);
        let rows: Vec<Value> = self
            .team
            .members_filtered(role, kind)
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|m| {
                json!({
                    "id": m.id.to_string(),
                    "name": m.name,
                    "role": m.role.label(),
                    "email": m.email,
                    "kind": if m.is_agent() { "agent" } else { "human" },
                })
            })
            .collect();
        Ok(json!({ "count": rows.len(), "members": rows }))
    }

    fn integration_list(&self, args: &Value) -> Result<Value, String> {
        let enabled = parse_filter_enabled(args.get("enabled"))?;
        let kind = args.get("kind").and_then(Value::as_str);
        let rows: Vec<Value> = self
            .team
            .integrations_filtered(enabled, kind)
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|i| {
                json!({
                    "id": i.id.to_string(),
                    "name": i.name,
                    "kind": i.kind.label(),
                    "base_url": i.base_url,
                    "enabled": i.enabled,
                })
            })
            .collect();
        Ok(json!({ "count": rows.len(), "integrations": rows }))
    }

    fn channel_list(&self, args: &Value) -> Result<Value, String> {
        let enabled = parse_filter_enabled(args.get("enabled"))?;
        let kind = args.get("kind").and_then(Value::as_str);
        let rows: Vec<Value> = self
            .team
            .channels_filtered(enabled, kind)
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|c| {
                json!({
                    "id": c.id.to_string(),
                    "name": c.name,
                    "kind": c.kind.label(),
                    "room": c.room,
                    "enabled": c.enabled,
                })
            })
            .collect();
        Ok(json!({ "count": rows.len(), "channels": rows }))
    }

    fn parse_integration_kind(raw: &str) -> Result<IntegrationKind, String> {
        Ok(match raw.trim().to_ascii_lowercase().as_str() {
            "github" | "git_hub" => IntegrationKind::GitHub,
            "gitlab" | "git_lab" => IntegrationKind::GitLab,
            "gitea" => IntegrationKind::Gitea,
            "forgejo" => IntegrationKind::Forgejo,
            other => return Err(format!("未知集成类型：{other}（github/gitlab/gitea/forgejo）")),
        })
    }

    fn parse_channel_kind(raw: &str) -> Result<ChannelKind, String> {
        Ok(match raw.trim().to_ascii_lowercase().as_str() {
            "slack" => ChannelKind::Slack,
            "feishu" | "lark" => ChannelKind::Feishu,
            "dingtalk" | "ding_talk" => ChannelKind::DingTalk,
            "wecom" | "we_com" => ChannelKind::WeCom,
            "telegram" => ChannelKind::Telegram,
            "wechat" | "we_chat" => ChannelKind::WeChat,
            "webhook" => ChannelKind::Webhook,
            other => {
                return Err(format!(
                    "未知渠道类型：{other}（slack/feishu/dingtalk/wecom/telegram/wechat/webhook）"
                ))
            }
        })
    }

    fn integration_json(&self, i: &Integration) -> Value {
        json!({
            "id": i.id.to_string(),
            "name": i.name,
            "kind": i.kind.label(),
            "kind_key": i.kind.as_str(),
            "base_url": i.base_url,
            "config": i.config,
            "enabled": i.enabled,
        })
    }

    fn channel_json(&self, c: &Channel) -> Value {
        json!({
            "id": c.id.to_string(),
            "name": c.name,
            "kind": c.kind.label(),
            "kind_key": c.kind.as_str(),
            "room": c.room,
            "config": c.config,
            "enabled": c.enabled,
        })
    }

    fn integration_create(&self, args: &Value) -> Result<Value, String> {
        let name = args
            .get("name")
            .and_then(Value::as_str)
            .ok_or("必须给 name")?;
        let kind = Self::parse_integration_kind(
            args.get("kind").and_then(Value::as_str).unwrap_or("github"),
        )?;
        let mut integration = Integration::new(self.team.workspace().id, kind, name);
        if let Some(url) = args.get("base_url").and_then(Value::as_str) {
            integration.base_url = Some(url.to_string());
        }
        if let Some(config) = args.get("config") {
            integration.config = config.clone();
        }
        if let Some(enabled) = args.get("enabled").and_then(Value::as_bool) {
            integration.enabled = enabled;
        }
        let integration = self
            .team
            .create_integration(integration)
            .map_err(|e| e.to_string())?;
        Ok(self.integration_json(&integration))
    }

    fn integration_update(&self, args: &Value) -> Result<Value, String> {
        let raw = args
            .get("integration")
            .and_then(Value::as_str)
            .or_else(|| args.get("id").and_then(Value::as_str))
            .ok_or("必须给 integration（编号或名字）")?;
        let mut integration = self.find_integration(raw)?;
        if let Some(name) = args.get("name").and_then(Value::as_str) {
            integration.name = name.to_string();
        }
        if let Some(kind) = args.get("kind").and_then(Value::as_str) {
            integration.kind = Self::parse_integration_kind(kind)?;
        }
        if let Some(value) = args.get("base_url") {
            integration.base_url = match value {
                Value::Null => None,
                Value::String(s) if s.trim().is_empty() => None,
                Value::String(s) => Some(s.to_string()),
                _ => return Err("base_url 必须是字符串或 null".into()),
            };
        }
        if let Some(config) = args.get("config") {
            integration.config = config.clone();
        }
        if let Some(enabled) = args.get("enabled").and_then(Value::as_bool) {
            integration.enabled = enabled;
        }
        let integration = self
            .team
            .update_integration(integration)
            .map_err(|e| e.to_string())?;
        Ok(self.integration_json(&integration))
    }

    fn integration_delete(&self, args: &Value) -> Result<Value, String> {
        let raw = args
            .get("integration")
            .and_then(Value::as_str)
            .or_else(|| args.get("id").and_then(Value::as_str))
            .ok_or("必须给 integration（编号或名字）")?;
        let integration = self.find_integration(raw)?;
        self.team
            .delete_integration(integration.id)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "id": integration.id.to_string(),
            "name": integration.name,
            "deleted": true,
        }))
    }

    fn channel_create(&self, args: &Value) -> Result<Value, String> {
        let name = args
            .get("name")
            .and_then(Value::as_str)
            .ok_or("必须给 name")?;
        let kind = Self::parse_channel_kind(
            args.get("kind").and_then(Value::as_str).unwrap_or("slack"),
        )?;
        let mut channel = Channel::new(self.team.workspace().id, kind, name);
        if let Some(room) = args.get("room").and_then(Value::as_str) {
            channel.room = Some(room.to_string());
        }
        if let Some(config) = args.get("config") {
            channel.config = config.clone();
        }
        if let Some(enabled) = args.get("enabled").and_then(Value::as_bool) {
            channel.enabled = enabled;
        }
        let channel = self
            .team
            .create_channel(channel)
            .map_err(|e| e.to_string())?;
        Ok(self.channel_json(&channel))
    }

    fn channel_update(&self, args: &Value) -> Result<Value, String> {
        let raw = args
            .get("channel")
            .and_then(Value::as_str)
            .or_else(|| args.get("id").and_then(Value::as_str))
            .ok_or("必须给 channel（编号或名字）")?;
        let mut channel = self.find_channel(raw)?;
        if let Some(name) = args.get("name").and_then(Value::as_str) {
            channel.name = name.to_string();
        }
        if let Some(kind) = args.get("kind").and_then(Value::as_str) {
            channel.kind = Self::parse_channel_kind(kind)?;
        }
        if let Some(value) = args.get("room") {
            channel.room = match value {
                Value::Null => None,
                Value::String(s) if s.trim().is_empty() => None,
                Value::String(s) => Some(s.to_string()),
                _ => return Err("room 必须是字符串或 null".into()),
            };
        }
        if let Some(config) = args.get("config") {
            channel.config = config.clone();
        }
        if let Some(enabled) = args.get("enabled").and_then(Value::as_bool) {
            channel.enabled = enabled;
        }
        let channel = self
            .team
            .update_channel(channel)
            .map_err(|e| e.to_string())?;
        Ok(self.channel_json(&channel))
    }

    fn channel_delete(&self, args: &Value) -> Result<Value, String> {
        let raw = args
            .get("channel")
            .and_then(Value::as_str)
            .or_else(|| args.get("id").and_then(Value::as_str))
            .ok_or("必须给 channel（编号或名字）")?;
        let channel = self.find_channel(raw)?;
        self.team
            .delete_channel(channel.id)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "id": channel.id.to_string(),
            "name": channel.name,
            "deleted": true,
        }))
    }

    fn channel_notify(&self, args: &Value) -> Result<Value, String> {
        let raw = args
            .get("channel")
            .and_then(Value::as_str)
            .or_else(|| args.get("id").and_then(Value::as_str))
            .ok_or("必须给 channel（编号或名字）")?;
        let channel = self.find_channel(raw)?;
        let text = args
            .get("text")
            .and_then(Value::as_str)
            .ok_or("必须给 text")?;
        self.rt
            .block_on(self.team.notify_channel(channel.id, text))
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "channel": channel.id.to_string(),
            "name": channel.name,
            "sent": true,
        }))
    }

    fn label_list(&self) -> Result<Value, String> {
        let rows: Vec<Value> = self
            .team
            .labels()
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|l| json!({ "id": l.id.to_string(), "name": l.name, "color": l.color }))
            .collect();
        Ok(json!({ "count": rows.len(), "labels": rows }))
    }

    fn label_json(&self, l: &Label) -> Value {
        json!({ "id": l.id.to_string(), "name": l.name, "color": l.color })
    }

    fn label_create(&self, args: &Value) -> Result<Value, String> {
        let name = args
            .get("name")
            .and_then(Value::as_str)
            .ok_or("必须给 name")?;
        let color = args
            .get("color")
            .and_then(Value::as_str)
            .unwrap_or("#8b8f96");
        let label = self
            .team
            .create_label(name, color)
            .map_err(|e| e.to_string())?;
        Ok(self.label_json(&label))
    }

    fn label_update(&self, args: &Value) -> Result<Value, String> {
        let raw = args
            .get("label")
            .and_then(Value::as_str)
            .or_else(|| args.get("id").and_then(Value::as_str))
            .ok_or("必须给 label（编号或名字）")?;
        let mut label = self.find_label(raw)?;
        if let Some(name) = args.get("name").and_then(Value::as_str) {
            label.name = name.to_string();
        }
        if let Some(color) = args.get("color").and_then(Value::as_str) {
            label.color = color.to_string();
        }
        let label = self
            .team
            .update_label(label)
            .map_err(|e| e.to_string())?;
        Ok(self.label_json(&label))
    }

    fn label_delete(&self, args: &Value) -> Result<Value, String> {
        let raw = args
            .get("label")
            .and_then(Value::as_str)
            .or_else(|| args.get("id").and_then(Value::as_str))
            .ok_or("必须给 label（编号或名字）")?;
        let label = self.find_label(raw)?;
        self.team
            .delete_label(label.id)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "id": label.id.to_string(),
            "name": label.name,
            "deleted": true,
        }))
    }

    // ------------------------------------------------------------ 自定义属性

    fn property_list(&self, args: &Value) -> Result<Value, String> {
        let include_archived = args
            .get("include_archived")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let rows: Vec<Value> = self
            .team
            .properties(include_archived)
            .map_err(|e| e.to_string())?
            .iter()
            .map(property_json)
            .collect();
        Ok(json!({ "count": rows.len(), "properties": rows }))
    }

    fn property_get(&self, args: &Value) -> Result<Value, String> {
        let target = property_target_arg(args, true)?;
        let prop = self
            .team
            .property_by_ref(&target)
            .map_err(|e| e.to_string())?;
        Ok(property_json(&prop))
    }

    fn property_create(&self, args: &Value) -> Result<Value, String> {
        let name = args
            .get("name")
            .and_then(Value::as_str)
            .ok_or("必须给 name")?;
        let type_raw = args
            .get("type")
            .and_then(Value::as_str)
            .ok_or("必须给 type（text/number/select/multi_select/date/checkbox/url/actor/multi_actor/multi_text/multi_url）")?;
        let ty: PropertyType = type_raw.parse()?;
        let mut prop = IssueProperty::new(self.team.workspace().id, name, ty);
        if let Some(description) = args.get("description").and_then(Value::as_str) {
            prop.description = description.to_string();
        }
        if let Some(icon) = args.get("icon").and_then(Value::as_str) {
            prop.icon = icon.to_string();
        }
        if let Some(config) = property_config_from_args(args)? {
            prop.config = config;
        }
        let prop = self
            .team
            .create_property(prop)
            .map_err(|e| e.to_string())?;
        Ok(property_json(&prop))
    }

    fn property_update(&self, args: &Value) -> Result<Value, String> {
        let target = property_target_arg(args, false)?;
        let mut prop = self
            .team
            .property_by_ref(&target)
            .map_err(|e| e.to_string())?;
        if let Some(name) = args.get("name").and_then(Value::as_str) {
            prop.name = name.to_string();
        }
        if let Some(description) = args.get("description").and_then(Value::as_str) {
            prop.description = description.to_string();
        }
        if let Some(icon) = args.get("icon").and_then(Value::as_str) {
            prop.icon = icon.to_string();
        }
        if let Some(config) = property_config_from_args(args)? {
            prop.config = config;
        }
        let mut updated = self
            .team
            .update_property(prop)
            .map_err(|e| e.to_string())?;
        if let Some(archived) = args.get("archived").and_then(Value::as_bool) {
            updated = self
                .team
                .set_property_archived(updated.id, archived)
                .map_err(|e| e.to_string())?;
        }
        Ok(property_json(&updated))
    }

    fn property_archive(&self, args: &Value) -> Result<Value, String> {
        self.property_set_archived(args, true)
    }

    fn property_unarchive(&self, args: &Value) -> Result<Value, String> {
        self.property_set_archived(args, false)
    }

    fn property_set_archived(&self, args: &Value, archived: bool) -> Result<Value, String> {
        let target = property_target_arg(args, true)?;
        let prop = self
            .team
            .property_by_ref(&target)
            .map_err(|e| e.to_string())?;
        let prop = self
            .team
            .set_property_archived(prop.id, archived)
            .map_err(|e| e.to_string())?;
        Ok(property_json(&prop))
    }

    fn issue_property_list(&self, args: &Value) -> Result<Value, String> {
        let issue = self.find_issue(args)?;
        let properties = self.team.properties(true).map_err(|e| e.to_string())?;
        let members = self.team.members().map_err(|e| e.to_string())?;
        let rows: Vec<Value> = properties
            .iter()
            .filter_map(|prop| {
                let raw = issue.properties.get(&prop.id)?;
                Some(json!({
                    "property": prop.name,
                    "property_id": prop.id.to_string(),
                    "type": prop.property_type.as_str(),
                    "archived": prop.archived,
                    "value": readable_property_value(prop, raw, &members),
                    "raw_value": raw,
                }))
            })
            .collect();
        Ok(json!({
            "key": self.key_of(issue.project_id, issue.number),
            "count": rows.len(),
            "properties": rows,
        }))
    }

    fn issue_property_set(&self, args: &Value) -> Result<Value, String> {
        let issue = self.find_issue(args)?;
        let target = property_target_arg(args, true)?;
        let prop = self
            .team
            .property_by_ref(&target)
            .map_err(|e| e.to_string())?;
        let raw = args
            .get("value")
            .cloned()
            .ok_or("必须给 value")?;
        let value = coerce_issue_property_value(&prop, raw)?;
        let updated = self
            .team
            .set_issue_property(issue.id, prop.id, value)
            .map_err(|e| e.to_string())?;
        let stored = updated
            .properties
            .get(&prop.id)
            .cloned()
            .unwrap_or(Value::Null);
        let members = self.team.members().map_err(|e| e.to_string())?;
        Ok(json!({
            "key": self.key_of(updated.project_id, updated.number),
            "property": prop.name,
            "property_id": prop.id.to_string(),
            "type": prop.property_type.as_str(),
            "value": readable_property_value(&prop, &stored, &members),
            "raw_value": stored,
        }))
    }

    fn issue_property_unset(&self, args: &Value) -> Result<Value, String> {
        let issue = self.find_issue(args)?;
        let target = property_target_arg(args, true)?;
        let prop = self
            .team
            .property_by_ref(&target)
            .map_err(|e| e.to_string())?;
        let cleared = issue.properties.contains_key(&prop.id);
        let updated = self
            .team
            .clear_issue_property(issue.id, prop.id)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "key": self.key_of(updated.project_id, updated.number),
            "property": prop.name,
            "property_id": prop.id.to_string(),
            "cleared": cleared,
        }))
    }

    fn skill_json(&self, s: &Skill) -> Value {
        json!({
            "id": s.id.to_string(),
            "name": s.name,
            "description": s.description,
            "body": s.body,
            "tags": s.tags,
            "source": serde_json::to_value(&s.source).unwrap_or(Value::Null),
            "enabled": s.enabled,
            "version": s.version,
        })
    }

    fn skill_list(&self, args: &Value) -> Result<Value, String> {
        let enabled = match args.get("enabled") {
            None | Some(Value::Null) => None,
            Some(Value::Bool(value)) => Some(*value),
            Some(Value::String(raw)) => match raw.trim().to_ascii_lowercase().as_str() {
                "true" | "1" | "yes" | "enabled" | "启用" => Some(true),
                "false" | "0" | "no" | "disabled" | "停用" => Some(false),
                other => {
                    return Err(format!("enabled 应为 true/false：{other}"));
                }
            },
            _ => return Err("enabled 必须是布尔值".into()),
        };
        let rows: Vec<Value> = self
            .team
            .skills_filtered(
                args.get("source")
                    .and_then(Value::as_str)
                    .map(str::trim),
                enabled,
            )
            .map_err(|e| e.to_string())?
            .iter()
            .map(|s| self.skill_json(s))
            .collect();
        Ok(json!({ "count": rows.len(), "skills": rows }))
    }

    fn skill_create(&self, args: &Value) -> Result<Value, String> {
        let name = args
            .get("name")
            .and_then(Value::as_str)
            .ok_or("必须给 name")?;
        let body = args
            .get("body")
            .and_then(Value::as_str)
            .ok_or("必须给 body")?;
        let mut skill = Skill::new(self.team.workspace().id, name, body);
        if let Some(desc) = args.get("description").and_then(Value::as_str) {
            skill.description = desc.to_string();
        }
        if let Some(tags) = args.get("tags").and_then(Value::as_array) {
            skill.tags = tags
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect();
        }
        if let Some(enabled) = args.get("enabled").and_then(Value::as_bool) {
            skill.enabled = enabled;
        }
        let skill = self
            .team
            .create_skill(skill)
            .map_err(|e| e.to_string())?;
        Ok(self.skill_json(&skill))
    }

    fn skill_update(&self, args: &Value) -> Result<Value, String> {
        let raw = args
            .get("skill")
            .and_then(Value::as_str)
            .or_else(|| args.get("id").and_then(Value::as_str))
            .ok_or("必须给 skill（编号或名字）")?;
        let mut skill = self.find_skill(raw)?;
        if let Some(name) = args.get("name").and_then(Value::as_str) {
            skill.name = name.to_string();
        }
        if let Some(body) = args.get("body").and_then(Value::as_str) {
            skill.body = body.to_string();
        }
        if let Some(desc) = args.get("description").and_then(Value::as_str) {
            skill.description = desc.to_string();
        }
        if let Some(tags) = args.get("tags").and_then(Value::as_array) {
            skill.tags = tags
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect();
        }
        if let Some(enabled) = args.get("enabled").and_then(Value::as_bool) {
            skill.enabled = enabled;
        }
        let skill = self
            .team
            .update_skill(skill)
            .map_err(|e| e.to_string())?;
        Ok(self.skill_json(&skill))
    }

    fn skill_delete(&self, args: &Value) -> Result<Value, String> {
        let raw = args
            .get("skill")
            .and_then(Value::as_str)
            .or_else(|| args.get("id").and_then(Value::as_str))
            .ok_or("必须给 skill（编号或名字）")?;
        let skill = self.find_skill(raw)?;
        self.team
            .delete_skill(skill.id)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "id": skill.id.to_string(),
            "name": skill.name,
            "deleted": true,
        }))
    }

    fn skill_sync(&self) -> Result<Value, String> {
        let report = self
            .team
            .sync_repo_skills()
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "dir": report.dir,
            "created": report.created,
            "updated": report.updated,
            "unchanged": report.unchanged,
            "removed": report.removed,
            "skipped_local": report.skipped_local,
        }))
    }

    fn issue_pr_list(&self, args: &Value) -> Result<Value, String> {
        let issue = self.find_issue(args)?;
        let rows: Vec<Value> = self
            .team
            .pull_requests(issue.id)
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|pr| {
                json!({
                    "id": pr.id.to_string(),
                    "provider": pr.provider,
                    "number": pr.number,
                    "url": pr.url,
                    "status": pr.status.label(),
                    "head": pr.head,
                    "base": pr.base,
                })
            })
            .collect();
        Ok(json!({
            "key": self.key_of(issue.project_id, issue.number),
            "count": rows.len(),
            "pull_requests": rows,
        }))
    }

    // ------------------------------------------------------------ 写

    fn member_create(&self, args: &Value) -> Result<Value, String> {
        let name = args
            .get("name")
            .and_then(Value::as_str)
            .ok_or("必须给 name（成员名字）")?;
        let email = args
            .get("email")
            .and_then(Value::as_str)
            .map(str::to_string);
        let role = match args.get("role").and_then(Value::as_str) {
            Some(raw) => parse_role(raw)?,
            None => Role::Member,
        };
        let member = self
            .team
            .create_member(name, email, role)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "id": member.id.to_string(),
            "name": member.name,
            "role": member.role.label(),
            "email": member.email,
        }))
    }

    fn member_update(&self, args: &Value) -> Result<Value, String> {
        let raw = args
            .get("member")
            .and_then(Value::as_str)
            .or_else(|| args.get("id").and_then(Value::as_str))
            .ok_or("必须给 member（成员名字或编号）")?;
        let mut member = self.find_member(raw)?;
        if let Some(name) = args.get("name").and_then(Value::as_str) {
            member.name = name.to_string();
        }
        if let Some(value) = args.get("email") {
            member.email = match value {
                Value::Null => None,
                Value::String(s) if s.trim().is_empty() => None,
                Value::String(s) => Some(s.trim().to_string()),
                _ => return Err("email 必须是字符串或 null".into()),
            };
        }
        if let Some(role) = args.get("role").and_then(Value::as_str) {
            member.role = parse_role(role)?;
        }
        let member = self
            .team
            .update_member(member)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "id": member.id.to_string(),
            "name": member.name,
            "role": member.role.label(),
            "email": member.email,
            "updated": true,
        }))
    }

    fn member_delete(&self, args: &Value) -> Result<Value, String> {
        let raw = args
            .get("member")
            .and_then(Value::as_str)
            .or_else(|| args.get("id").and_then(Value::as_str))
            .ok_or("必须给 member（成员名字或编号）")?;
        let member = self.find_member(raw)?;
        self.team
            .delete_member(member.id)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "id": member.id.to_string(),
            "name": member.name,
            "deleted": true,
        }))
    }

    fn invitation_list(&self) -> Result<Value, String> {
        let rows: Vec<Value> = self
            .team
            .invitations()
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|i| {
                json!({
                    "id": i.id.to_string(),
                    "email": i.email,
                    "role": i.role.label(),
                    "status": i.status.label(),
                    "created_at": i.created_at,
                })
            })
            .collect();
        Ok(json!({ "count": rows.len(), "invitations": rows }))
    }

    fn invitation_create(&self, args: &Value) -> Result<Value, String> {
        let email = args
            .get("email")
            .and_then(Value::as_str)
            .ok_or("必须给 email")?;
        let role = match args.get("role").and_then(Value::as_str) {
            Some(raw) => parse_role(raw)?,
            None => Role::Member,
        };
        let invitation = self
            .team
            .invite(email, role)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "id": invitation.id.to_string(),
            "email": invitation.email,
            "role": invitation.role.label(),
            "status": invitation.status.label(),
        }))
    }

    fn invitation_accept(&self, args: &Value) -> Result<Value, String> {
        let id = args
            .get("id")
            .and_then(Value::as_str)
            .ok_or("必须给 id（邀请编号）")?;
        let id: teamai_core::ids::InvitationId = id
            .parse()
            .map_err(|_| format!("无法解析的邀请编号：{id}"))?;
        let name = args
            .get("name")
            .and_then(Value::as_str)
            .ok_or("必须给 name（新成员名字）")?;
        let member = self
            .team
            .accept_invitation(id, name)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "member_id": member.id.to_string(),
            "name": member.name,
            "role": member.role.label(),
            "email": member.email,
        }))
    }

    fn invitation_revoke(&self, args: &Value) -> Result<Value, String> {
        let id = args
            .get("id")
            .and_then(Value::as_str)
            .ok_or("必须给 id（邀请编号）")?;
        let id: teamai_core::ids::InvitationId = id
            .parse()
            .map_err(|_| format!("无法解析的邀请编号：{id}"))?;
        let invitation = self
            .team
            .revoke_invitation(id)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "id": invitation.id.to_string(),
            "email": invitation.email,
            "status": invitation.status.label(),
        }))
    }

    fn member_agent_access_list(&self, args: &Value) -> Result<Value, String> {
        let member = self.find_member(
            args.get("member")
                .and_then(Value::as_str)
                .ok_or("必须给 member（成员名字或编号）")?,
        )?;
        let access = self
            .team
            .member_agent_access(member.id)
            .map_err(|e| e.to_string())?;
        let agents = self.team.agents().map_err(|e| e.to_string())?;
        let rows: Vec<Value> = access
            .iter()
            .map(|a| {
                json!({
                    "agent_id": a.agent_id.to_string(),
                    "agent_name": agents.iter().find(|x| x.id == a.agent_id).map(|x| x.name.clone()),
                })
            })
            .collect();
        Ok(json!({
            "member_id": member.id.to_string(),
            "member_name": member.name,
            "configured": !access.is_empty(),
            "count": rows.len(),
            "agents": rows,
        }))
    }

    fn member_agent_access_set(&self, args: &Value) -> Result<Value, String> {
        let member = self.find_member(
            args.get("member")
                .and_then(Value::as_str)
                .ok_or("必须给 member（成员名字或编号）")?,
        )?;
        let agent = self.find_agent(
            args.get("agent")
                .and_then(Value::as_str)
                .ok_or("必须给 agent（智能体名字或编号）")?,
        )?;
        let _ = self
            .team
            .set_agent_access(member.id, agent.id)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "member_id": member.id.to_string(),
            "member_name": member.name,
            "agent_id": agent.id.to_string(),
            "agent_name": agent.name,
            "allowed": true,
        }))
    }

    fn member_agent_access_remove(&self, args: &Value) -> Result<Value, String> {
        let member = self.find_member(
            args.get("member")
                .and_then(Value::as_str)
                .ok_or("必须给 member（成员名字或编号）")?,
        )?;
        let agent = self.find_agent(
            args.get("agent")
                .and_then(Value::as_str)
                .ok_or("必须给 agent（智能体名字或编号）")?,
        )?;
        self.team
            .remove_agent_access(member.id, agent.id)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "member_id": member.id.to_string(),
            "member_name": member.name,
            "agent_id": agent.id.to_string(),
            "agent_name": agent.name,
            "removed": true,
        }))
    }

    fn member_token_list(&self) -> Result<Value, String> {
        let members = self.team.members().map_err(|e| e.to_string())?;
        let tokens = self.team.member_tokens().map_err(|e| e.to_string())?;
        let rows: Vec<Value> = tokens
            .iter()
            .map(|t| {
                json!({
                    "id": t.id.to_string(),
                    "member_id": t.member_id.to_string(),
                    "member_name": members.iter().find(|m| m.id == t.member_id).map(|m| m.name.clone()),
                    "name": t.name,
                    "created_at": t.created_at,
                    "last_used_at": t.last_used_at,
                })
            })
            .collect();
        Ok(json!({ "count": rows.len(), "tokens": rows }))
    }

    fn member_token_create(&self, args: &Value) -> Result<Value, String> {
        let member = self.find_member(
            args.get("member")
                .and_then(Value::as_str)
                .ok_or("必须给 member（成员名字或编号）")?,
        )?;
        let name = args
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("MCP 令牌");
        let (info, raw) = self
            .team
            .create_member_token(member.id, name)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "id": info.id.to_string(),
            "member_id": member.id.to_string(),
            "member_name": member.name,
            "name": info.name,
            "token": raw,
            "notice": "令牌明文只返回这一次",
        }))
    }

    fn member_token_remove(&self, args: &Value) -> Result<Value, String> {
        let raw = args
            .get("id")
            .and_then(Value::as_str)
            .ok_or("必须给 id（令牌编号）")?;
        let id: teamai_core::ids::TokenId = raw
            .parse()
            .map_err(|_| format!("无法解析的令牌编号：{raw}"))?;
        self.team
            .revoke_member_token(id)
            .map_err(|e| e.to_string())?;
        Ok(json!({ "id": id.to_string(), "removed": true }))
    }

    fn autopilot_fires(&self, args: &Value) -> Result<Value, String> {
        let raw = args
            .get("autopilot")
            .and_then(Value::as_str)
            .ok_or("必须给 autopilot（Autopilot 编号或名字）")?;
        let autopilots = self.team.autopilots().map_err(|e| e.to_string())?;
        let id = raw
            .parse::<teamai_core::ids::AutopilotId>()
            .ok()
            .filter(|id| autopilots.iter().any(|a| a.id == *id))
            .or_else(|| {
                autopilots
                    .iter()
                    .find(|a| a.name == raw || a.name.eq_ignore_ascii_case(raw))
                    .map(|a| a.id)
            })
            .ok_or_else(|| format!("找不到 Autopilot「{raw}」"))?;
        let limit = args
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(20) as usize;
        let fires = self
            .team
            .autopilot_fires(id, limit)
            .map_err(|e| e.to_string())?;
        let rows: Vec<Value> = fires
            .iter()
            .map(|f| {
                json!({
                    "at": f.at,
                    "ok": f.ok,
                    "issue_id": f.issue_id.map(|i| i.to_string()),
                    "detail": f.detail,
                })
            })
            .collect();
        Ok(json!({
            "autopilot": id.to_string(),
            "count": rows.len(),
            "fires": rows,
        }))
    }

    fn autopilot_json(&self, a: &Autopilot) -> Value {
        json!({
            "id": a.id.to_string(),
            "name": a.name,
            "prompt": a.prompt,
            "trigger": a.trigger.label(),
            "cron_expr": a.cron_expr,
            "webhook_secret": a.webhook_secret,
            "project_id": a.project_id.map(|p| p.to_string()),
            "agent_id": a.agent_id.map(|x| x.to_string()),
            "squad_id": a.squad_id.map(|s| s.to_string()),
            "enabled": a.enabled,
            "last_run_at": a.last_run_at,
            "next_run_at": a.next_run_at,
        })
    }

    fn autopilot_list(&self, args: &Value) -> Result<Value, String> {
        let enabled = match args.get("enabled") {
            None | Some(Value::Null) => None,
            Some(Value::Bool(value)) => Some(*value),
            Some(Value::String(raw)) => match raw.trim().to_ascii_lowercase().as_str() {
                "true" | "1" | "yes" | "enabled" | "启用" => Some(true),
                "false" | "0" | "no" | "disabled" | "停用" => Some(false),
                other => return Err(format!("enabled 应为 true/false：{other}")),
            },
            _ => return Err("enabled 必须是布尔值".into()),
        };
        let trigger = args.get("trigger").and_then(Value::as_str);
        let autos = self
            .team
            .autopilots_filtered(enabled, trigger)
            .map_err(|e| e.to_string())?;
        let rows: Vec<Value> = autos.iter().map(|a| self.autopilot_json(a)).collect();
        Ok(json!({ "count": rows.len(), "autopilots": rows }))
    }

    fn autopilot_create(&self, args: &Value) -> Result<Value, String> {
        let name = args
            .get("name")
            .and_then(Value::as_str)
            .ok_or("必须给 name")?;
        let prompt = args
            .get("prompt")
            .and_then(Value::as_str)
            .ok_or("必须给 prompt")?;
        let mut auto = Autopilot::new(self.team.workspace().id, name.trim(), prompt.trim());
        if let Some(cron) = args.get("cron").and_then(Value::as_str) {
            if !cron.trim().is_empty() {
                auto.trigger = TriggerKind::Cron;
                auto.cron_expr = Some(cron.trim().to_string());
            }
        }
        if args.get("webhook").and_then(Value::as_bool) == Some(true) {
            auto.trigger = TriggerKind::Webhook;
        }
        if let Some(trigger) = args.get("trigger").and_then(Value::as_str) {
            auto.trigger = match trigger.trim().to_ascii_lowercase().as_str() {
                "manual" => TriggerKind::Manual,
                "cron" => TriggerKind::Cron,
                "webhook" => TriggerKind::Webhook,
                other => return Err(format!("未知 trigger：{other}（manual/cron/webhook）")),
            };
        }
        if let Some(raw) = args
            .get("project")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            auto.project_id = Some(self.find_project(raw)?.id);
        }
        if let Some(raw) = args
            .get("agent")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            auto.agent_id = Some(self.find_agent(raw)?.id);
        }
        if let Some(raw) = args
            .get("squad")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            auto.squad_id = Some(self.find_squad(raw)?.id);
        }
        if let Some(enabled) = args.get("enabled").and_then(Value::as_bool) {
            auto.enabled = enabled;
        }
        if let Some(secret) = args.get("webhook_secret").and_then(Value::as_str) {
            auto.webhook_secret = Some(secret.to_string());
        }
        let auto = self
            .team
            .create_autopilot(auto)
            .map_err(|e| e.to_string())?;
        Ok(self.autopilot_json(&auto))
    }

    fn autopilot_update(&self, args: &Value) -> Result<Value, String> {
        let raw = args
            .get("autopilot")
            .and_then(Value::as_str)
            .or_else(|| args.get("id").and_then(Value::as_str))
            .ok_or("必须给 autopilot（编号或名字）")?;
        let mut auto = self.find_autopilot(raw)?;
        if let Some(name) = args.get("name").and_then(Value::as_str) {
            auto.name = name.to_string();
        }
        if let Some(prompt) = args.get("prompt").and_then(Value::as_str) {
            auto.prompt = prompt.to_string();
        }
        if let Some(enabled) = args.get("enabled").and_then(Value::as_bool) {
            auto.enabled = enabled;
        }
        if let Some(value) = args.get("cron") {
            match value {
                Value::Null => auto.cron_expr = None,
                Value::String(s) if s.trim().is_empty() => auto.cron_expr = None,
                Value::String(s) => {
                    auto.cron_expr = Some(s.trim().to_string());
                    if args.get("trigger").is_none()
                        && args.get("webhook").and_then(Value::as_bool) != Some(true)
                    {
                        auto.trigger = TriggerKind::Cron;
                    }
                }
                _ => return Err("cron 必须是字符串或 null".into()),
            }
        }
        if let Some(trigger) = args.get("trigger").and_then(Value::as_str) {
            auto.trigger = match trigger.trim().to_ascii_lowercase().as_str() {
                "manual" => TriggerKind::Manual,
                "cron" => TriggerKind::Cron,
                "webhook" => TriggerKind::Webhook,
                other => return Err(format!("未知 trigger：{other}（manual/cron/webhook）")),
            };
        }
        if args.get("webhook").and_then(Value::as_bool) == Some(true) {
            auto.trigger = TriggerKind::Webhook;
        }
        if let Some(value) = args.get("project_id").or_else(|| args.get("project")) {
            auto.project_id = match value {
                Value::Null => None,
                Value::String(s) if s.trim().is_empty() || s.trim() == "none" => None,
                Value::String(s) => Some(self.find_project(s)?.id),
                _ => return Err("project 必须是项目短码/名字或 null".into()),
            };
        }
        if let Some(value) = args.get("agent") {
            auto.agent_id = match value {
                Value::Null => None,
                Value::String(s) if s.trim().is_empty() || s.trim() == "none" => None,
                Value::String(s) => Some(self.find_agent(s)?.id),
                _ => return Err("agent 必须是智能体名字/编号或 null".into()),
            };
        }
        if let Some(value) = args.get("squad") {
            auto.squad_id = match value {
                Value::Null => None,
                Value::String(s) if s.trim().is_empty() || s.trim() == "none" => None,
                Value::String(s) => Some(self.find_squad(s)?.id),
                _ => return Err("squad 必须是小队名字/编号或 null".into()),
            };
        }
        if let Some(secret) = args.get("webhook_secret").and_then(Value::as_str) {
            auto.webhook_secret = Some(secret.to_string());
        }
        let auto = self
            .team
            .update_autopilot(auto)
            .map_err(|e| e.to_string())?;
        Ok(self.autopilot_json(&auto))
    }

    fn autopilot_delete(&self, args: &Value) -> Result<Value, String> {
        let raw = args
            .get("autopilot")
            .and_then(Value::as_str)
            .or_else(|| args.get("id").and_then(Value::as_str))
            .ok_or("必须给 autopilot（编号或名字）")?;
        let auto = self.find_autopilot(raw)?;
        self.team
            .delete_autopilot(auto.id)
            .map_err(|e| e.to_string())?;
        Ok(json!({ "id": auto.id.to_string(), "name": auto.name, "deleted": true }))
    }

    fn autopilot_fire(&self, args: &Value) -> Result<Value, String> {
        let raw = args
            .get("autopilot")
            .and_then(Value::as_str)
            .or_else(|| args.get("id").and_then(Value::as_str))
            .ok_or("必须给 autopilot（编号或名字）")?;
        let auto = self.find_autopilot(raw)?;
        let issue = self
            .team
            .fire_autopilot(auto.id)
            .map_err(|e| e.to_string())?;
        let issue_json = match issue {
            Some(id) => {
                let issue = self.team.issue(id).map_err(|e| e.to_string())?;
                json!({
                    "id": id.to_string(),
                    "key": self.key_of(issue.project_id, issue.number),
                    "title": issue.title,
                })
            }
            None => Value::Null,
        };
        Ok(json!({
            "autopilot": auto.id.to_string(),
            "fired": true,
            "issue": issue_json,
        }))
    }

    fn autopilot_rotate_secret(&self, args: &Value) -> Result<Value, String> {
        let raw = args
            .get("autopilot")
            .and_then(Value::as_str)
            .or_else(|| args.get("id").and_then(Value::as_str))
            .ok_or("必须给 autopilot（编号或名字）")?;
        let auto = self.find_autopilot(raw)?;
        let auto = self
            .team
            .rotate_autopilot_secret(auto.id)
            .map_err(|e| e.to_string())?;
        Ok(self.autopilot_json(&auto))
    }

    fn project_create(&self, args: &Value) -> Result<Value, String> {
        let name = args
            .get("name")
            .and_then(Value::as_str)
            .ok_or("必须给 name")?;
        let key = args
            .get("key")
            .and_then(Value::as_str)
            .ok_or("必须给 key（项目短码）")?;
        let mut project = Project::new(self.team.workspace().id, name.trim(), key.trim());
        if let Some(desc) = args.get("description").and_then(Value::as_str) {
            project.description = desc.to_string();
        }
        if let Some(url) = args.get("repo_url").and_then(Value::as_str) {
            project.repo_url = if url.trim().is_empty() {
                None
            } else {
                Some(url.to_string())
            };
        }
        if let Some(branch) = args.get("default_branch").and_then(Value::as_str) {
            project.default_branch = branch.to_string();
        }
        let project = self
            .team
            .create_project(project)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "id": project.id.to_string(),
            "name": project.name,
            "key": project.key,
            "description": project.description,
            "repo_url": project.repo_url,
            "vcs": project.vcs.label(),
            "default_branch": project.default_branch,
        }))
    }

    fn project_update(&self, args: &Value) -> Result<Value, String> {
        let raw = args
            .get("project")
            .and_then(Value::as_str)
            .or_else(|| args.get("id").and_then(Value::as_str))
            .ok_or("必须给 project（短码、名字或编号）")?;
        let mut project = self.find_project(raw)?;
        if let Some(name) = args.get("name").and_then(Value::as_str) {
            project.name = name.to_string();
        }
        if let Some(key) = args.get("key").and_then(Value::as_str) {
            project.key = key.to_string();
        }
        if let Some(desc) = args.get("description").and_then(Value::as_str) {
            project.description = desc.to_string();
        }
        if let Some(value) = args.get("repo_url") {
            project.repo_url = match value {
                Value::Null => None,
                Value::String(s) if s.trim().is_empty() => None,
                Value::String(s) => Some(s.to_string()),
                _ => return Err("repo_url 必须是字符串或 null".into()),
            };
        }
        if let Some(branch) = args.get("default_branch").and_then(Value::as_str) {
            project.default_branch = branch.to_string();
        }
        let project = self
            .team
            .update_project(project)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "id": project.id.to_string(),
            "name": project.name,
            "key": project.key,
            "description": project.description,
            "repo_url": project.repo_url,
            "vcs": project.vcs.label(),
            "default_branch": project.default_branch,
            "updated": true,
        }))
    }

    fn project_delete(&self, args: &Value) -> Result<Value, String> {
        let raw = args
            .get("project")
            .and_then(Value::as_str)
            .or_else(|| args.get("id").and_then(Value::as_str))
            .ok_or("必须给 project（短码、名字或编号）")?;
        let project = self.find_project(raw)?;
        self.team
            .delete_project(project.id)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "id": project.id.to_string(),
            "key": project.key,
            "deleted": true,
        }))
    }

    fn issue_pr_add(&self, args: &Value) -> Result<Value, String> {
        let issue = self.find_issue(args)?;
        let provider = args
            .get("provider")
            .and_then(Value::as_str)
            .ok_or("必须给 provider，如 github")?;
        let number = args
            .get("number")
            .and_then(Value::as_i64)
            .ok_or("必须给 number（PR 编号）")?;
        let url = args
            .get("url")
            .and_then(Value::as_str)
            .ok_or("必须给 url（PR 链接）")?;
        let mut pr = PullRequest::new(issue.id, provider, number, url);
        if let Some(integration) = args.get("integration").and_then(Value::as_str) {
            if !integration.trim().is_empty() {
                pr.integration_id = Some(self.find_integration(integration)?.id);
            }
        }
        pr.head = args
            .get("head")
            .and_then(Value::as_str)
            .map(str::to_string);
        pr.base = args
            .get("base")
            .and_then(Value::as_str)
            .map(str::to_string);
        if let Some(status) = args.get("status").and_then(Value::as_str) {
            pr.status = parse_pr_status(status)?;
        }
        let pr = self.team.link_pull_request(pr).map_err(|e| e.to_string())?;
        Ok(json!({
            "id": pr.id.to_string(),
            "key": self.key_of(issue.project_id, issue.number),
            "provider": pr.provider,
            "number": pr.number,
            "url": pr.url,
            "status": pr.status.label(),
        }))
    }

    fn issue_pr_status(&self, args: &Value) -> Result<Value, String> {
        let issue = self.find_issue(args)?;
        let pr_id = args
            .get("pr_id")
            .and_then(Value::as_str)
            .ok_or("必须给 pr_id（先用 teamai_issue_pr_list 查）")?
            .parse::<teamai_core::ids::PullRequestId>()
            .map_err(|_| "pr_id 无效".to_string())?;
        let status = args
            .get("status")
            .and_then(Value::as_str)
            .ok_or("必须给 status：draft/open/merged/closed")?;
        let status = parse_pr_status(status)?;
        let pr = self
            .team
            .update_pull_request_status(issue.id, pr_id, status)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "id": pr.id.to_string(),
            "key": self.key_of(issue.project_id, issue.number),
            "status": pr.status.label(),
        }))
    }

    fn issue_pr_remove(&self, args: &Value) -> Result<Value, String> {
        let issue = self.find_issue(args)?;
        let key = self.key_of(issue.project_id, issue.number);
        let raw = args
            .get("pr_id")
            .and_then(Value::as_str)
            .or_else(|| args.get("id").and_then(Value::as_str))
            .ok_or("必须给 pr_id（先用 teamai_issue_pr_list 查）")?;
        let pr_id = raw
            .parse::<teamai_core::ids::PullRequestId>()
            .map_err(|_| format!("pr_id 无效：{raw}"))?;
        self.team
            .unlink_pull_request(issue.id, pr_id)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "key": key,
            "pr_id": pr_id.to_string(),
            "removed": true,
        }))
    }

    fn run_cancel(&self, args: &Value) -> Result<Value, String> {
        let issue = self.find_issue(args)?;
        let key = self.key_of(issue.project_id, issue.number);
        let run = self
            .team
            .runs(issue.id, 20)
            .map_err(|e| e.to_string())?
            .into_iter()
            .find(|r| !r.status.is_terminal())
            .ok_or("这个任务没有在跑的运行")?;
        let canceled = self.team.cancel_run(run.id);
        Ok(json!({
            "key": key,
            "run": run.id.to_string(),
            "canceled": canceled,
        }))
    }

    fn run_retry(&self, args: &Value) -> Result<Value, String> {
        let issue = self.find_issue(args)?;
        let key = self.key_of(issue.project_id, issue.number);
        let run = match args
            .get("run")
            .or_else(|| args.get("run_id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(raw) => {
                let run_id = raw
                    .parse::<teamai_core::ids::RunId>()
                    .map_err(|_| format!("无法解析的运行编号：{raw}"))?;
                self.team
                    .runs(issue.id, 500)
                    .map_err(|e| e.to_string())?
                    .into_iter()
                    .find(|r| r.id == run_id)
                    .ok_or_else(|| format!("这个任务没有这次运行：{raw}"))?
            }
            None => self
                .team
                .runs(issue.id, 50)
                .map_err(|e| e.to_string())?
                .into_iter()
                .find(|r| {
                    matches!(
                        r.status,
                        teamai_core::exec::RunStatus::Failed
                            | teamai_core::exec::RunStatus::Cancelled
                    )
                })
                .ok_or("这个任务没有失败或已取消的运行可以重试")?,
        };
        let new_run = self
            .rt
            .block_on(async { self.team.retry_run(run.id) })
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "key": key,
            "retried": run.id.to_string(),
            "run": new_run.to_string(),
        }))
    }

    fn issue_relation_list(&self, args: &Value) -> Result<Value, String> {
        let issue = self.find_issue(args)?;
        let mut rows = Vec::new();
        for rel in self.team.issue_relations(issue.id).map_err(|e| e.to_string())? {
            if let Ok(target) = self.team.issue(rel.to) {
                rows.push(json!({
                    "to_key": self.key_of(target.project_id, target.number),
                    "to_title": target.title,
                    "kind": rel.kind.label(),
                }));
            }
        }
        Ok(json!({
            "key": self.key_of(issue.project_id, issue.number),
            "count": rows.len(),
            "relations": rows,
        }))
    }

    fn issue_relation_add(&self, args: &Value) -> Result<Value, String> {
        let from = self.find_issue(args)?;
        let to = self.find_issue(
            &json!({"key": args.get("to").and_then(Value::as_str).ok_or("必须给 to（目标任务 KEY）")?}),
        )?;
        let kind: RelationKind = args
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("relates")
            .parse()?;
        let rel = self
            .team
            .add_issue_relation(from.id, to.id, kind)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "from": self.key_of(from.project_id, from.number),
            "to": self.key_of(to.project_id, to.number),
            "kind": rel.kind.label(),
        }))
    }

    fn issue_relation_remove(&self, args: &Value) -> Result<Value, String> {
        let from = self.find_issue(args)?;
        let to = self.find_issue(
            &json!({"key": args.get("to").and_then(Value::as_str).ok_or("必须给 to（目标任务 KEY）")?}),
        )?;
        let kind: RelationKind = args
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("relates")
            .parse()?;
        self.team
            .remove_issue_relation(from.id, to.id, kind)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "from": self.key_of(from.project_id, from.number),
            "to": self.key_of(to.project_id, to.number),
            "removed": true,
        }))
    }

    fn issue_blockers(&self, args: &Value) -> Result<Value, String> {
        let issue = self.find_issue(args)?;
        let mut blockers = Vec::new();
        for id in self.team.open_blockers(issue.id).map_err(|e| e.to_string())? {
            if let Ok(item) = self.team.issue(id) {
                blockers.push(json!({
                    "key": self.key_of(item.project_id, item.number),
                    "title": item.title,
                }));
            }
        }
        Ok(json!({
            "key": self.key_of(issue.project_id, issue.number),
            "count": blockers.len(),
            "blockers": blockers,
        }))
    }

    fn issue_label_add(&self, args: &Value) -> Result<Value, String> {
        let issue = self.find_issue(args)?;
        let raw = args
            .get("label")
            .and_then(Value::as_str)
            .ok_or("必须给 label（标签名字或编号）")?;
        let label = self.find_label(raw)?;
        let updated = self
            .team
            .add_label(issue.id, label.id)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "key": self.key_of(updated.project_id, updated.number),
            "labels": self.label_names(&updated),
        }))
    }

    fn issue_label_remove(&self, args: &Value) -> Result<Value, String> {
        let issue = self.find_issue(args)?;
        let raw = args
            .get("label")
            .and_then(Value::as_str)
            .ok_or("必须给 label（标签名字或编号）")?;
        let label = self.find_label(raw)?;
        let updated = self
            .team
            .remove_label(issue.id, label.id)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "key": self.key_of(updated.project_id, updated.number),
            "labels": self.label_names(&updated),
        }))
    }

    fn issue_set_parent(&self, args: &Value) -> Result<Value, String> {
        let issue = self.find_issue(args)?;
        let parent = match args.get("parent") {
            None | Some(Value::Null) => None,
            Some(Value::String(raw)) => {
                let raw = raw.trim();
                if raw.is_empty() || raw == "none" || raw == "-" {
                    None
                } else {
                    Some(self.find_issue(&json!({"key": raw}))?)
                }
            }
            Some(_) => return Err("parent 必须是任务 KEY、null 或 none".into()),
        };
        let updated = self
            .team
            .set_parent(issue.id, parent.as_ref().map(|p| p.id))
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "key": self.key_of(updated.project_id, updated.number),
            "parent": parent.as_ref().map(|p| self.key_of(p.project_id, p.number)),
        }))
    }

    fn issue_subtasks(&self, args: &Value) -> Result<Value, String> {
        let issue = self.find_issue(args)?;
        let states = self.team.states().map_err(|e| e.to_string())?;
        let children = self
            .team
            .issue_children(issue.id)
            .map_err(|e| e.to_string())?;
        let rows: Vec<Value> = children
            .iter()
            .map(|i| {
                let state = states.iter().find(|s| s.id == i.state_id);
                json!({
                    "key": self.key_of(i.project_id, i.number),
                    "title": i.title,
                    "stage": i.stage,
                    "state": state.map(|s| s.name.clone()),
                    "category": state.map(|s| enum_name(s.category)),
                })
            })
            .collect();
        Ok(json!({
            "key": self.key_of(issue.project_id, issue.number),
            "count": rows.len(),
            "subtasks": rows,
        }))
    }

    fn issue_create(&self, args: &Value) -> Result<Value, String> {
        let title = args
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("");
        let mut new = NewIssue::new(title);
        if let Some(body) = args.get("body").and_then(Value::as_str) {
            new.body = body.to_string();
        }
        if let Some(p) = args.get("priority").and_then(Value::as_str) {
            new.priority = parse_priority(p)?;
        }
        if let Some(name) = args
            .get("assignee")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if matches!(name, "none" | "-" | "unassigned") {
                new.assignee = None;
            } else {
                new.assignee = Some(self.find_member(name)?.id);
            }
        }
        if let Some(parent) = args
            .get("parent")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            new.parent = Some(self.find_issue(&json!({ "key": parent }))?.id);
        }
        if let Some(value) = args.get("stage") {
            new.stage = parse_stage_arg(value)?;
        }
        if let Some(value) = args.get("due_at") {
            new.due_at = match value {
                Value::Null => None,
                Value::Number(n) => Some(n.as_i64().ok_or("due_at 数字必须是整数毫秒")?),
                Value::String(s) => {
                    let s = s.trim();
                    if s.is_empty() || s == "none" || s == "-" {
                        None
                    } else {
                        Some(
                            teamai_core::time::parse_date_ms(s)
                                .ok_or_else(|| format!("due_at 日期格式应为 YYYY-MM-DD：{s}"))?,
                        )
                    }
                }
                _ => return Err("due_at 必须是毫秒时间戳、YYYY-MM-DD 或 null".into()),
            };
        }
        if let Some(value) = args.get("estimate") {
            new.estimate = match value {
                Value::Null => None,
                Value::Number(n) => Some(n.as_i64().ok_or("estimate 必须是整数")? as i32),
                Value::String(s) => {
                    let s = s.trim();
                    if s.is_empty() || s == "none" || s == "-" {
                        None
                    } else {
                        Some(s.parse::<i32>().map_err(|_| format!("estimate 必须是整数：{s}"))?)
                    }
                }
                _ => return Err("estimate 必须是整数或 null".into()),
            };
        }
        if let Some(labels) = args.get("labels").and_then(Value::as_array) {
            for label in labels.iter().filter_map(Value::as_str) {
                let label = label.trim();
                if !label.is_empty() {
                    new.labels.push(self.find_label(label)?.id);
                }
            }
        } else if let Some(label) = args
            .get("label")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            new.labels.push(self.find_label(label)?.id);
        }
        if let Some(name) = args.get("squad").and_then(Value::as_str) {
            new.squad_id = Some(self.find_squad(name)?.id);
        }
        if let Some(project) = args.get("project").and_then(Value::as_str) {
            let found = self.find_project(project)?;
            new.project_id = Some(found.id);
        } else if let Some(first) = self
            .team
            .projects()
            .map_err(|e| e.to_string())?
            .into_iter()
            .next()
        {
            new.project_id = Some(first.id);
        }
        if let Some(state) = args
            .get("state")
            .or_else(|| args.get("state_id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            new.state_id = Some(self.resolve_state(state)?.id);
        }

        if let Some(raw) = args.get("properties") {
            let object = json_object_arg(raw, "properties")?;
            for (name, value) in object {
                let prop = self
                    .team
                    .property_by_ref(&name)
                    .map_err(|e| e.to_string())?;
                new.properties.insert(prop.id, value);
            }
        }
        let issue = self.team.create_issue(new).map_err(|e| e.to_string())?;
        let key = self.key_of(issue.project_id, issue.number);
        let members = self.team.members().map_err(|e| e.to_string())?;
        let assignee = issue
            .assignee
            .and_then(|id| members.iter().find(|m| m.id == id))
            .map(|m| m.name.clone());
        let squad = match issue.squad_id {
            Some(id) => self.team.squad(id).ok().map(|s| s.name),
            None => None,
        };
        Ok(json!({
            "created": key,
            "title": issue.title,
            "assignee": assignee,
            "squad": squad,
            "due_date": issue.due_at.map(teamai_core::time::format_date),
            "estimate": issue.estimate,
            "parent": issue.parent.map(|p| p.to_string()),
            "stage": issue.stage,
            "label_count": issue.labels.len(),
            "property_count": issue.properties.len(),
        }))
    }

    fn issue_move(&self, args: &Value) -> Result<Value, String> {
        let issue = self.find_issue(args)?;
        let target = args
            .get("to")
            .and_then(Value::as_str)
            .ok_or("必须给 to（状态列名或类别）")?;
        let state = self.resolve_state(target)?;
        let moved = self
            .team
            .move_issue(issue.id, state.id)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "key": self.key_of(moved.project_id, moved.number),
            "state": state.name,
        }))
    }

    fn issue_clone(&self, args: &Value) -> Result<Value, String> {
        let issue = self.find_issue(args)?;
        let title = args
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let clone = self
            .team
            .clone_issue(issue.id, title)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "id": clone.id.to_string(),
            "key": self.key_of(clone.project_id, clone.number),
            "title": clone.title,
            "source_key": self.key_of(issue.project_id, issue.number),
        }))
    }

    fn issue_assign(&self, args: &Value) -> Result<Value, String> {
        let issue = self.find_issue(args)?;
        let who = args
            .get("assignee")
            .and_then(Value::as_str)
            .ok_or("必须给 assignee（成员名字或 none）")?;
        let who = who.trim();
        let assignee = if who.is_empty() || who == "none" || who == "-" || who == "unassigned" {
            None
        } else {
            Some(self.find_member(who)?.id)
        };
        self.team
            .assign(issue.id, assignee)
            .map_err(|e| e.to_string())?;
        let name = assignee
            .and_then(|id| self.team.member(id).ok())
            .map(|m| m.name);
        Ok(json!({
            "key": self.key_of(issue.project_id, issue.number),
            "assignee": name,
        }))
    }

    fn issue_set_project(&self, args: &Value) -> Result<Value, String> {
        let issue = self.find_issue(args)?;
        let raw = args
            .get("project")
            .and_then(Value::as_str)
            .ok_or("必须给 project（项目短码/名字/编号或 none）")?;
        let raw = raw.trim();
        let (project_id, project_key) =
            if raw.is_empty() || raw == "none" || raw == "-" || raw == "0" {
                (None, None)
            } else {
                let project = self.find_project(raw)?;
                (Some(project.id), Some(project.key))
            };
        let updated = self
            .team
            .set_project(issue.id, project_id)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "key": self.key_of(updated.project_id, updated.number),
            "project": project_key,
            "number": updated.number,
        }))
    }

    fn issue_comment(&self, args: &Value) -> Result<Value, String> {
        let issue = self.find_issue(args)?;
        let body = args
            .get("body")
            .and_then(Value::as_str)
            .ok_or("必须给 body")?;
        let files: Vec<NewAttachment> = match args.get("attachments").or_else(|| args.get("files")) {
            Some(raw) => string_list_arg(raw, "attachments")?
                .into_iter()
                .map(|path| NewAttachment::from_path(path).map_err(|e| e.to_string()))
                .collect::<Result<Vec<_>, _>>()?,
            None => Vec::new(),
        };
        let attachment_count = files.len();
        let comment = if files.is_empty() {
            self.team
                .comment(issue.id, body)
                .map_err(|e| e.to_string())?
        } else {
            self.team
                .comment_with_attachments(issue.id, body, files)
                .map_err(|e| e.to_string())?
        };
        let comment_id = comment.id.to_string();
        let team = Arc::clone(&self.team);
        let report = self
            .rt
            .block_on(async move { team.relay_mentions_report(issue.id, &comment) })
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "comment_id": comment_id,
            "commented": self.key_of(issue.project_id, issue.number),
            "relayed_to": report.dispatched,
            "queued_to": report.queued,
            "attachment_count": attachment_count,
        }))
    }

    fn issue_attachments(&self, args: &Value) -> Result<Value, String> {
        let issue = self.find_issue(args)?;
        let attachments = self
            .team
            .attachments(issue.id)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "key": self.key_of(issue.project_id, issue.number),
            "count": attachments.len(),
            "attachments": attachments,
        }))
    }

    fn issue_deliverables(&self, args: &Value) -> Result<Value, String> {
        let issue = self.find_issue(args)?;
        let deliverables = self
            .team
            .deliverables(issue.id)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "key": self.key_of(issue.project_id, issue.number),
            "count": deliverables.len(),
            "deliverables": deliverables,
        }))
    }

    fn attachment_upload(&self, args: &Value) -> Result<Value, String> {
        let issue = self.find_issue(args)?;
        let path = args
            .get("path")
            .or_else(|| args.get("file"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .ok_or("必须给 path（本地文件路径）")?;
        let mut file = NewAttachment::from_path(path).map_err(|e| e.to_string())?;
        if let Some(name) = args
            .get("filename")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
        {
            file.filename = name.to_string();
        }
        if let Some(content_type) = args
            .get("content_type")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            file.content_type = content_type.to_string();
        }
        let comment_id = match args
            .get("comment_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
        {
            Some(raw) => Some(
                raw.parse::<teamai_core::ids::CommentId>()
                    .map_err(|_| format!("无法解析的评论编号：{raw}"))?,
            ),
            None => None,
        };
        let attachment = self
            .team
            .upload_attachment(issue.id, comment_id, file)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "uploaded": true,
            "key": self.key_of(issue.project_id, issue.number),
            "attachment": attachment,
        }))
    }

    fn attachment_delete(&self, args: &Value) -> Result<Value, String> {
        let id = attachment_target_arg(args)?;
        let attachment = self
            .team
            .delete_attachment(id)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "deleted": true,
            "attachment": attachment,
        }))
    }

    fn comment_delete(&self, args: &Value) -> Result<Value, String> {
        let issue = self.find_issue(args)?;
        let raw = args
            .get("comment_id")
            .and_then(Value::as_str)
            .or_else(|| args.get("id").and_then(Value::as_str))
            .ok_or("必须给 comment_id（评论编号）")?;
        let id: teamai_core::ids::CommentId = raw
            .parse()
            .map_err(|_| format!("无法解析的评论编号：{raw}"))?;
        self.team
            .delete_comment(issue.id, id)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "key": self.key_of(issue.project_id, issue.number),
            "comment_id": id.to_string(),
            "deleted": true,
        }))
    }

    fn comment_update(&self, args: &Value) -> Result<Value, String> {
        let issue = self.find_issue(args)?;
        let raw = args
            .get("comment_id")
            .and_then(Value::as_str)
            .or_else(|| args.get("id").and_then(Value::as_str))
            .ok_or("必须给 comment_id（评论编号）")?;
        let id: teamai_core::ids::CommentId = raw
            .parse()
            .map_err(|_| format!("无法解析的评论编号：{raw}"))?;
        let body = args
            .get("body")
            .and_then(Value::as_str)
            .ok_or("必须给 body（新正文）")?;
        let updated = self
            .team
            .update_comment(issue.id, id, body)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "key": self.key_of(issue.project_id, issue.number),
            "comment_id": updated.id.to_string(),
            "body": updated.body,
            "updated_at": updated.updated_at,
            "updated": true,
        }))
    }

    fn issue_update(&self, args: &Value) -> Result<Value, String> {
        let issue = self.find_issue(args)?;
        let mut changed = false;
        if let Some(title) = args.get("title").and_then(Value::as_str) {
            self.team
                .set_title(issue.id, title)
                .map_err(|e| e.to_string())?;
            changed = true;
        }
        if let Some(body) = args.get("body").and_then(Value::as_str) {
            self.team
                .set_body(issue.id, body)
                .map_err(|e| e.to_string())?;
            changed = true;
        }
        if let Some(priority) = args.get("priority").and_then(Value::as_str) {
            let priority: IssuePriority = priority.parse()?;
            self.team
                .set_priority(issue.id, priority)
                .map_err(|e| e.to_string())?;
            changed = true;
        }
        if let Some(value) = args.get("due_at") {
            let due = match value {
                Value::Null => None,
                Value::Number(n) => Some(n.as_i64().ok_or("due_at 数字必须是整数毫秒")?),
                Value::String(s) => {
                    let s = s.trim();
                    if s.is_empty() || s == "none" || s == "-" {
                        None
                    } else {
                        Some(
                            teamai_core::time::parse_date_ms(s)
                                .ok_or_else(|| format!("due_at 日期格式应为 YYYY-MM-DD：{s}"))?,
                        )
                    }
                }
                _ => return Err("due_at 必须是毫秒时间戳、YYYY-MM-DD 或 null".into()),
            };
            self.team
                .set_due(issue.id, due)
                .map_err(|e| e.to_string())?;
            changed = true;
        }
        if let Some(value) = args.get("estimate") {
            let estimate = match value {
                Value::Null => None,
                Value::Number(n) => Some(n.as_i64().ok_or("estimate 必须是整数")? as i32),
                Value::String(s) => {
                    let s = s.trim();
                    if s.is_empty() || s == "none" || s == "-" {
                        None
                    } else {
                        Some(s.parse::<i32>().map_err(|_| format!("estimate 必须是整数：{s}"))?)
                    }
                }
                _ => return Err("estimate 必须是整数或 null".into()),
            };
            self.team
                .set_estimate(issue.id, estimate)
                .map_err(|e| e.to_string())?;
            changed = true;
        }
        if let Some(value) = args.get("stage") {
            self.team
                .set_stage(issue.id, parse_stage_arg(value)?)
                .map_err(|e| e.to_string())?;
            changed = true;
        }
        if !changed {
            return Err("至少给 title / body / priority / due_at / estimate / stage 之一".into());
        }
        let updated = self.team.issue(issue.id).map_err(|e| e.to_string())?;
        Ok(json!({
            "key": self.key_of(updated.project_id, updated.number),
            "title": updated.title,
            "body": updated.body,
            "priority": updated.priority.label(),
            "stage": updated.stage,
            "due_at": updated.due_at,
            "due_date": updated.due_at.map(teamai_core::time::format_date),
            "estimate": updated.estimate,
            "updated": true,
        }))
    }

    fn issue_batch_update(&self, args: &Value) -> Result<Value, String> {
        let raw_keys = args
            .get("keys")
            .or_else(|| args.get("issue_ids"))
            .ok_or("必须给 keys（任务 KEY/编号数组）")?;
        let keys = string_list_arg(raw_keys, "keys")?;
        if keys.is_empty() {
            return Err("keys 不能为空".into());
        }
        let mut ids = Vec::with_capacity(keys.len());
        for key in &keys {
            let issue = self
                .team
                .issue_by_key(key)
                .map_err(|e| e.to_string())?
                .ok_or_else(|| format!("找不到任务 {key}"))?;
            ids.push(issue.id);
        }

        let mut patch = BatchIssuePatch::default();
        if let Some(raw) = args.get("state").and_then(Value::as_str) {
            patch.state_id = Some(self.resolve_state(raw)?.id);
        }
        if let Some(raw) = args.get("priority").and_then(Value::as_str) {
            patch.priority = Some(parse_priority(raw)?);
        }
        if let Some(value) = args.get("assignee") {
            patch.assignee = Some(match value {
                Value::Null => None,
                Value::String(raw) => {
                    let raw = raw.trim();
                    if raw.is_empty()
                        || matches!(raw, "none" | "-" | "unassigned")
                    {
                        None
                    } else if raw == "我" || raw.eq_ignore_ascii_case("me") {
                        Some(self.team.me().id)
                    } else {
                        Some(self.find_member(raw)?.id)
                    }
                }
                _ => return Err("assignee 必须是成员名字/编号、我、none 或 null".into()),
            });
        }
        if let Some(value) = args.get("project") {
            patch.project_id = Some(match value {
                Value::Null => None,
                Value::String(raw) => {
                    let raw = raw.trim();
                    if raw.is_empty() || matches!(raw, "none" | "-" | "0") {
                        None
                    } else {
                        Some(self.find_project(raw)?.id)
                    }
                }
                _ => return Err("project 必须是项目短码/名字/编号、none 或 null".into()),
            });
        }
        if let Some(value) = args.get("squad") {
            patch.squad_id = Some(match value {
                Value::Null => None,
                Value::String(raw) => {
                    let raw = raw.trim();
                    if raw.is_empty() || matches!(raw, "none" | "-" | "0") {
                        None
                    } else {
                        Some(self.find_squad(raw)?.id)
                    }
                }
                _ => return Err("squad 必须是小队名、none 或 null".into()),
            });
        }
        if let Some(value) = args.get("stage") {
            patch.stage = Some(parse_stage_arg(value)?);
        }
        if let Some(value) = args.get("add_labels") {
            for raw in string_list_arg(value, "add_labels")? {
                patch.add_labels.push(self.find_label(&raw)?.id);
            }
        }
        if let Some(value) = args.get("remove_labels") {
            for raw in string_list_arg(value, "remove_labels")? {
                patch.remove_labels.push(self.find_label(&raw)?.id);
            }
        }
        if patch.is_empty() {
            return Err(
                "至少给 state / priority / assignee / project / squad / stage / add_labels / remove_labels 之一"
                    .into(),
            );
        }
        let batch = self
            .team
            .batch_update_issues(&self.team.me(), &ids, &patch)
            .map_err(|e| e.to_string())?;
        serde_json::to_value(&batch).map_err(|e| e.to_string())
    }

    fn issue_batch_undo(&self, args: &Value) -> Result<Value, String> {
        let id = match args
            .get("batch_id")
            .or_else(|| args.get("id"))
            .or_else(|| args.get("batch"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|raw| !raw.is_empty())
        {
            Some(raw) => raw
                .parse::<teamai_core::ids::BatchId>()
                .map_err(|_| format!("无法解析的批次编号：{raw}"))?,
            None => self
                .team
                .latest_issue_batch(&self.team.me())
                .map_err(|e| e.to_string())?
                .ok_or("没有可撤销的批量编辑")?
                .id,
        };
        let batch = self
            .team
            .undo_issue_batch(&self.team.me(), id)
            .map_err(|e| e.to_string())?;
        serde_json::to_value(&batch).map_err(|e| e.to_string())
    }

    fn issue_batch_list(&self, args: &Value) -> Result<Value, String> {
        let limit = args
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(20) as usize;
        let batches = self
            .team
            .issue_batches(&self.team.me(), limit)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "count": batches.len(),
            "batches": batches,
        }))
    }

    fn subscription_value(&self, issue: &Issue) -> Result<Value, String> {
        let subscribed = self
            .team
            .is_issue_subscribed(&self.team.me(), issue.id)
            .map_err(|e| e.to_string())?;
        let names: Vec<String> = self
            .team
            .issue_subscribers(issue.id)
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|member| member.name)
            .collect();
        Ok(json!({
            "key": self.key_of(issue.project_id, issue.number),
            "subscribed": subscribed,
            "subscriber_count": names.len(),
            "subscribers": names,
        }))
    }

    fn issue_subscribe(&self, args: &Value) -> Result<Value, String> {
        let issue = self.find_issue(args)?;
        self.team
            .subscribe_issue(&self.team.me(), issue.id)
            .map_err(|e| e.to_string())?;
        self.subscription_value(&issue)
    }

    fn issue_unsubscribe(&self, args: &Value) -> Result<Value, String> {
        let issue = self.find_issue(args)?;
        self.team
            .unsubscribe_issue(&self.team.me(), issue.id)
            .map_err(|e| e.to_string())?;
        self.subscription_value(&issue)
    }

    fn issue_subscribers(&self, args: &Value) -> Result<Value, String> {
        let issue = self.find_issue(args)?;
        self.subscription_value(&issue)
    }

    fn issue_delete(&self, args: &Value) -> Result<Value, String> {
        let issue = self.find_issue(args)?;
        let key = self.key_of(issue.project_id, issue.number);
        self.team
            .delete_issue(issue.id)
            .map_err(|e| e.to_string())?;
        Ok(json!({ "key": key, "deleted": true }))
    }

    fn issue_review(&self, args: &Value) -> Result<Value, String> {
        let issue = self.find_issue(args)?;
        let verdict = match args.get("verdict").and_then(Value::as_str) {
            Some("approve") | Some("approved") | Some("通过") => {
                teamai_core::exec::ReviewVerdict::Approved
            }
            Some("changes") | Some("changes_requested") | Some("要求修改") => {
                teamai_core::exec::ReviewVerdict::ChangesRequested
            }
            Some("comment") | Some("意见") => teamai_core::exec::ReviewVerdict::Commented,
            other => {
                return Err(format!(
                    "verdict 只能是 approve / changes / comment，收到 {:?}",
                    other
                ));
            }
        };
        let body = args.get("body").and_then(Value::as_str).unwrap_or("");
        self.team
            .submit_review(issue.id, verdict, body)
            .map_err(|e| e.to_string())?;
        Ok(json!({ "reviewed": self.key_of(issue.project_id, issue.number), "verdict": verdict.label() }))
    }

    fn issue_dispatch(&self, args: &Value) -> Result<Value, String> {
        let issue = self.find_issue(args)?;
        let agent = match args.get("agent").and_then(Value::as_str) {
            Some(name) => self
                .team
                .agents()
                .map_err(|e| e.to_string())?
                .into_iter()
                .find(|a| a.name == name)
                .ok_or_else(|| format!("找不到智能体 {name}"))?,
            None => self
                .team
                .agents()
                .map_err(|e| e.to_string())?
                .into_iter()
                .next()
                .ok_or("还没有智能体，先用 teamai_agent_list 确认")?,
        };
        let team = Arc::clone(&self.team);
        let run = self
            .rt
            .block_on(async move { team.dispatch(issue.id, agent.id) })
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "key": self.key_of(issue.project_id, issue.number),
            "agent": agent.name,
            "run": run.to_string(),
            "note": "已开始跑；用 teamai_run_logs 看进展，跑完会进待评审",
        }))
    }

    // ------------------------------------------------------------ 小队写操作

    fn squad_create(&self, args: &Value) -> Result<Value, String> {
        let name = args
            .get("name")
            .and_then(Value::as_str)
            .ok_or("必须给 name（小队名字）")?;
        let mut squad = teamai_core::org::Squad::new(self.team.workspace().id, name.trim());
        if let Some(desc) = args.get("description").and_then(Value::as_str) {
            squad.description = desc.to_string();
        }
        if let Some(leader) = args.get("leader").and_then(Value::as_str) {
            let leader = leader.trim();
            if !leader.is_empty() {
                squad.leader_id = Some(self.find_member(leader)?.id);
            }
        }
        let squad = self.team.create_squad(squad).map_err(|e| e.to_string())?;
        self.squad_json(&squad)
    }

    fn squad_update(&self, args: &Value) -> Result<Value, String> {
        let which = args
            .get("squad")
            .and_then(Value::as_str)
            .ok_or("必须给 squad（小队名）")?;
        let mut squad = self.find_squad(which)?;
        if let Some(name) = args.get("name").and_then(Value::as_str) {
            squad.name = name.trim().to_string();
        }
        if let Some(desc) = args.get("description").and_then(Value::as_str) {
            squad.description = desc.to_string();
        }
        if let Some(leader) = args.get("leader") {
            squad.leader_id = match leader.as_str().map(str::trim) {
                Some(text) if !text.is_empty() => Some(self.find_member(text)?.id),
                _ => None,
            };
        }
        let squad = self.team.update_squad(squad).map_err(|e| e.to_string())?;
        self.squad_json(&squad)
    }

    fn squad_add_member(&self, args: &Value) -> Result<Value, String> {
        let which = args
            .get("squad")
            .and_then(Value::as_str)
            .ok_or("必须给 squad（小队名）")?;
        let member_name = args
            .get("member")
            .and_then(Value::as_str)
            .ok_or("必须给 member（成员或智能体名字）")?;
        let squad = self.find_squad(which)?;
        let member = self.find_member(member_name)?;
        self.team
            .add_squad_member(squad.id, member.id)
            .map_err(|e| e.to_string())?;
        self.squad_json(&self.team.squad(squad.id).map_err(|e| e.to_string())?)
    }

    fn squad_remove_member(&self, args: &Value) -> Result<Value, String> {
        let which = args
            .get("squad")
            .and_then(Value::as_str)
            .ok_or("必须给 squad（小队名）")?;
        let member_name = args
            .get("member")
            .and_then(Value::as_str)
            .ok_or("必须给 member（成员或智能体名字）")?;
        let squad = self.find_squad(which)?;
        let member = self.find_member(member_name)?;
        let was_leader = squad.leader_id == Some(member.id);
        self.team
            .remove_squad_member(squad.id, member.id)
            .map_err(|e| e.to_string())?;
        let updated = self.team.squad(squad.id).map_err(|e| e.to_string())?;
        let mut out = self.squad_json(&updated)?;
        if was_leader {
            out["note"] = json!("移除的是队长，队长已一并清空");
        }
        Ok(out)
    }

    fn issue_assign_squad(&self, args: &Value) -> Result<Value, String> {
        let issue = self.find_issue(args)?;
        let raw = args
            .get("squad")
            .and_then(Value::as_str)
            .ok_or("必须给 squad（小队名；传空字符串表示移出小队）")?;
        let squad_id = if raw.trim().is_empty() {
            None
        } else {
            Some(self.find_squad(raw)?.id)
        };
        let updated = self
            .team
            .assign_squad(issue.id, squad_id)
            .map_err(|e| e.to_string())?;
        let squad = match updated.squad_id {
            Some(id) => self.team.squad(id).ok().map(|s| s.name),
            None => None,
        };
        let members = self.team.members().map_err(|e| e.to_string())?;
        let assignee = updated
            .assignee
            .and_then(|id| members.iter().find(|m| m.id == id))
            .map(|m| m.name.clone());
        let dispatched = squad_id.is_some() && self.team.claim_issue(updated.id);
        Ok(json!({
            "key": self.key_of(updated.project_id, updated.number),
            "squad": squad,
            "assignee": assignee,
            "dispatched": dispatched,
        }))
    }

    // ------------------------------------------------------------ 小工具

    fn squad_json(&self, squad: &teamai_core::org::Squad) -> Result<Value, String> {
        let members = self.team.members().map_err(|e| e.to_string())?;
        let roster: Vec<String> = self
            .team
            .squad_members(squad.id)
            .unwrap_or_default()
            .iter()
            .filter_map(|id| members.iter().find(|m| &m.id == id))
            .map(|m| {
                if m.is_agent() {
                    format!("{}（智能体）", m.name)
                } else {
                    m.name.clone()
                }
            })
            .collect();
        Ok(json!({
            "name": squad.name,
            "description": squad.description,
            "leader": squad.leader_id
                .and_then(|id| members.iter().find(|m| m.id == id))
                .map(|m| m.name.clone()),
            "members": roster,
        }))
    }

    fn find_member(&self, text: &str) -> Result<teamai_core::org::Member, String> {
        let members = self.team.members().map_err(|e| e.to_string())?;
        if let Ok(id) = text.parse::<teamai_core::ids::MemberId>()
            && let Some(m) = members.iter().find(|m| m.id == id)
        {
            return Ok(m.clone());
        }
        let names: Vec<String> = members.iter().map(|m| m.name.clone()).collect();
        members
            .into_iter()
            .find(|m| m.name == text || m.name.eq_ignore_ascii_case(text))
            .ok_or_else(|| format!("找不到成员「{text}」，现有：{}", names.join(" / ")))
    }

    fn find_agent(&self, text: &str) -> Result<teamai_core::agent::Agent, String> {
        let agents = self.team.agents().map_err(|e| e.to_string())?;
        if let Ok(id) = text.parse::<teamai_core::ids::AgentId>()
            && let Some(a) = agents.iter().find(|a| a.id == id)
        {
            return Ok(a.clone());
        }
        let names: Vec<String> = agents.iter().map(|a| a.name.clone()).collect();
        agents
            .into_iter()
            .find(|a| a.name == text || a.name.eq_ignore_ascii_case(text))
            .ok_or_else(|| format!("找不到智能体「{text}」，现有：{}", names.join(" / ")))
    }

    fn find_autopilot(&self, text: &str) -> Result<Autopilot, String> {
        let autos = self.team.autopilots().map_err(|e| e.to_string())?;
        if let Ok(id) = text.parse::<teamai_core::ids::AutopilotId>()
            && let Some(a) = autos.iter().find(|a| a.id == id)
        {
            return Ok(a.clone());
        }
        let names: Vec<String> = autos.iter().map(|a| a.name.clone()).collect();
        autos
            .into_iter()
            .find(|a| a.name == text || a.name.eq_ignore_ascii_case(text))
            .ok_or_else(|| format!("找不到 Autopilot「{text}」，现有：{}", names.join(" / ")))
    }

    fn find_squad(&self, text: &str) -> Result<teamai_core::org::Squad, String> {
        let squads = self.team.squads().map_err(|e| e.to_string())?;
        if let Ok(id) = text.parse::<teamai_core::ids::SquadId>()
            && let Some(s) = squads.iter().find(|s| s.id == id)
        {
            return Ok(s.clone());
        }
        let names: Vec<String> = squads.iter().map(|s| s.name.clone()).collect();
        squads
            .into_iter()
            .find(|s| s.name == text || s.name.eq_ignore_ascii_case(text))
            .ok_or_else(|| format!("找不到小队「{text}」，现有：{}", names.join(" / ")))
    }

    fn find_project(&self, text: &str) -> Result<teamai_core::project::Project, String> {
        let projects = self.team.projects().map_err(|e| e.to_string())?;
        if let Ok(id) = text.parse::<teamai_core::ids::ProjectId>()
            && let Some(p) = projects.iter().find(|p| p.id == id)
        {
            return Ok(p.clone());
        }
        let names: Vec<String> = projects
            .iter()
            .map(|p| format!("{}（{}）", p.name, p.key))
            .collect();
        projects
            .into_iter()
            .find(|p| {
                p.key.eq_ignore_ascii_case(text) || p.name.eq_ignore_ascii_case(text) || p.name == text
            })
            .ok_or_else(|| format!("找不到项目「{text}」，现有：{}", names.join(" / ")))
    }

    fn find_project_doc(&self, text: &str) -> Result<teamai_core::project::ProjectDoc, String> {
        let id = text
            .parse::<teamai_core::ids::DocId>()
            .map_err(|_| format!("无法解析的文档编号：{text}"))?;
        let projects = self.team.projects().map_err(|e| e.to_string())?;
        for p in projects {
            for doc in self.team.project_docs(p.id).unwrap_or_default() {
                if doc.id == id {
                    return Ok(doc);
                }
            }
        }
        Err(format!("找不到文档 {text}"))
    }

    fn comment_target_doc_and_id(
        &self,
        args: &Value,
    ) -> Result<
        (
            teamai_core::project::ProjectDoc,
            teamai_core::ids::DocCommentId,
        ),
        String,
    > {
        let raw = args
            .get("comment_id")
            .or_else(|| args.get("comment"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|raw| !raw.is_empty())
            .ok_or("必须给 comment_id（文档评论编号）")?;
        let comment_id: teamai_core::ids::DocCommentId = raw
            .parse()
            .map_err(|_| format!("无法解析的文档评论编号：{raw}"))?;
        if let Some(doc_text) = args
            .get("id")
            .or_else(|| args.get("doc"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
        {
            return Ok((self.find_project_doc(doc_text)?, comment_id));
        }
        let projects = self.team.projects().map_err(|e| e.to_string())?;
        for project in projects {
            for doc in self
                .team
                .project_docs(project.id)
                .map_err(|e| e.to_string())?
            {
                if self
                    .team
                    .doc_comments(doc.project_id, doc.id)
                    .unwrap_or_default()
                    .iter()
                    .any(|comment| comment.id == comment_id)
                {
                    return Ok((doc, comment_id));
                }
            }
        }
        Err(format!("找不到文档评论 {comment_id}"))
    }

    fn find_integration(
        &self,
        text: &str,
    ) -> Result<teamai_core::integration::Integration, String> {
        let integrations = self.team.integrations().map_err(|e| e.to_string())?;
        if let Ok(id) = text.parse::<teamai_core::ids::IntegrationId>()
            && let Some(i) = integrations.iter().find(|i| i.id == id)
        {
            return Ok(i.clone());
        }
        let names: Vec<String> = integrations.iter().map(|i| i.name.clone()).collect();
        integrations
            .into_iter()
            .find(|i| i.name.eq_ignore_ascii_case(text))
            .ok_or_else(|| format!("找不到集成「{text}」，现有：{}", names.join(" / ")))
    }

    fn find_channel(&self, text: &str) -> Result<Channel, String> {
        let channels = self.team.channels().map_err(|e| e.to_string())?;
        if let Ok(id) = text.parse::<teamai_core::ids::ChannelId>()
            && let Some(c) = channels.iter().find(|c| c.id == id)
        {
            return Ok(c.clone());
        }
        let names: Vec<String> = channels.iter().map(|c| c.name.clone()).collect();
        channels
            .into_iter()
            .find(|c| c.name == text || c.name.eq_ignore_ascii_case(text))
            .ok_or_else(|| format!("找不到渠道「{text}」，现有：{}", names.join(" / ")))
    }

    fn find_skill(&self, text: &str) -> Result<Skill, String> {
        let skills = self.team.skills().map_err(|e| e.to_string())?;
        if let Ok(id) = text.parse::<teamai_core::ids::SkillId>()
            && let Some(s) = skills.iter().find(|s| s.id == id)
        {
            return Ok(s.clone());
        }
        let names: Vec<String> = skills.iter().map(|s| s.name.clone()).collect();
        skills
            .into_iter()
            .find(|s| s.name == text || s.name.eq_ignore_ascii_case(text))
            .ok_or_else(|| format!("找不到技能「{text}」，现有：{}", names.join(" / ")))
    }

    fn find_issue(&self, args: &Value) -> Result<teamai_core::issue::Issue, String> {
        let key = args
            .get("key")
            .and_then(Value::as_str)
            .ok_or("必须给 key，例如 MAIN-1")?;
        self.team
            .issue_by_key(key)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("找不到任务 {key}"))
    }

    fn find_label(&self, text: &str) -> Result<teamai_core::issue::Label, String> {
        let labels = self.team.labels().map_err(|e| e.to_string())?;
        if let Ok(id) = text.parse::<teamai_core::ids::LabelId>()
            && let Some(label) = labels.iter().find(|l| l.id == id)
        {
            return Ok(label.clone());
        }
        let names: Vec<String> = labels.iter().map(|l| l.name.clone()).collect();
        labels
            .into_iter()
            .find(|l| l.name.eq_ignore_ascii_case(text))
            .ok_or_else(|| format!("找不到标签「{text}」，现有：{}", names.join(" / ")))
    }

    fn label_names(&self, issue: &teamai_core::issue::Issue) -> Vec<String> {
        let labels = self.team.labels().unwrap_or_default();
        issue
            .labels
            .iter()
            .filter_map(|id| labels.iter().find(|l| l.id == *id))
            .map(|l| l.name.clone())
            .collect()
    }

    fn key_of(&self, project_id: Option<teamai_core::ids::ProjectId>, number: i64) -> String {
        self.team
            .projects()
            .ok()
            .and_then(|ps| {
                ps.into_iter()
                    .find(|p| Some(p.id) == project_id)
                    .map(|p| p.issue_key(number))
            })
            .unwrap_or_else(|| format!("#{number}"))
    }

    /// 把「人写的状态」翻成具体列：先认类别（含中文），再认列名。
    fn resolve_state(
        &self,
        want: &str,
    ) -> Result<teamai_core::workflow::WorkflowState, String> {
        let states = self.team.states().map_err(|e| e.to_string())?;
        if let Ok(id) = want.trim().parse::<teamai_core::ids::StateId>()
            && let Some(s) = states.iter().find(|s| s.id == id)
        {
            return Ok(s.clone());
        }
        if let Some(category) = parse_category(want) {
            if let Some(s) = states.iter().find(|s| s.category == category) {
                return Ok(s.clone());
            }
        }
        states
            .iter()
            .find(|s| s.name == want)
            .cloned()
            .ok_or_else(|| {
                let names: Vec<String> = states.iter().map(|s| s.name.clone()).collect();
                format!("找不到状态列「{want}」，现有：{}", names.join(" / "))
            })
    }
}

fn enum_name(category: StateCategory) -> &'static str {
    match category {
        StateCategory::Backlog => "backlog",
        StateCategory::Todo => "todo",
        StateCategory::InProgress => "in_progress",
        StateCategory::InReview => "in_review",
        StateCategory::Done => "done",
        StateCategory::Cancelled => "cancelled",
    }
}

fn parse_filter_enabled(value: Option<&Value>) -> Result<Option<bool>, String> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(value)) => Ok(Some(*value)),
        Some(Value::String(raw)) => match raw.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" | "enabled" | "启用" => Ok(Some(true)),
            "false" | "0" | "no" | "disabled" | "停用" => Ok(Some(false)),
            other => Err(format!("enabled 应为 true/false：{other}")),
        },
        _ => Err("enabled 必须是布尔值".into()),
    }
}

fn parse_due_bound_arg(args: &Value, key: &str) -> Result<Option<i64>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => Ok(Some(
            n.as_i64().ok_or_else(|| format!("{key} 必须是整数毫秒时间戳"))?,
        )),
        Some(Value::String(raw)) => {
            let raw = raw.trim();
            if raw.is_empty() {
                return Ok(None);
            }
            if let Ok(ms) = raw.parse::<i64>() {
                return Ok(Some(ms));
            }
            teamai_core::time::parse_date_ms(raw).map(Some).ok_or_else(|| {
                format!("{key} 日期格式应为 YYYY-MM-DD：{raw}")
            })
        }
        _ => Err(format!("{key} 必须是 YYYY-MM-DD、毫秒时间戳或 null")),
    }
}

/// 解析任务阶段参数：正整数或数字字符串；null / none / 空 / 0 表示清除。
fn string_list_arg(value: &Value, field: &str) -> Result<Vec<String>, String> {
    match value {
        Value::String(raw) => Ok(raw
            .split(',')
            .map(str::trim)
            .filter(|item| !item.is_empty())
            .map(str::to_string)
            .collect()),
        Value::Array(items) => items
            .iter()
            .map(|item| {
                item.as_str()
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                    .map(str::to_string)
                    .ok_or_else(|| format!("{field} 的每一项都必须是非空字符串"))
            })
            .collect(),
        _ => Err(format!("{field} 必须是字符串数组或逗号分隔字符串")),
    }
}

fn parse_stage_arg(value: &Value) -> Result<Option<i32>, String> {
    let raw = match value {
        Value::Null => return Ok(None),
        Value::Number(n) => n
            .as_i64()
            .ok_or_else(|| "stage 必须是正整数".to_string())?,
        Value::String(s) => {
            let s = s.trim();
            if s.is_empty() || s == "none" || s == "-" || s == "null" || s == "0" {
                return Ok(None);
            }
            s.parse::<i64>()
                .map_err(|_| format!("stage 必须是正整数或 none：{s}"))?
        }
        _ => return Err("stage 必须是正整数、null 或 none".into()),
    };
    if !(1..=i32::MAX as i64).contains(&raw) {
        return Err("stage 必须是 1..2147483647 的整数".into());
    }
    Ok(Some(raw as i32))
}

fn parse_positive_revision(value: &Value, field: &str) -> Result<i64, String> {
    let revision = match value {
        Value::Number(number) => number
            .as_i64()
            .ok_or_else(|| format!("{field} 必须是正整数"))?,
        Value::String(raw) => raw
            .trim()
            .parse::<i64>()
            .map_err(|_| format!("{field} 必须是正整数：{raw}"))?,
        _ => return Err(format!("{field} 必须是正整数")),
    };
    if revision < 1 {
        return Err(format!("{field} 必须从 1 开始"));
    }
    Ok(revision)
}

fn parse_category(text: &str) -> Option<StateCategory> {
    StateCategory::parse(text)
}

fn parse_priority(text: &str) -> Result<IssuePriority, String> {
    Ok(match text.trim().to_ascii_lowercase().as_str() {
        "urgent" | "紧急" => IssuePriority::Urgent,
        "high" | "高" => IssuePriority::High,
        "medium" | "med" | "中" => IssuePriority::Medium,
        "low" | "低" => IssuePriority::Low,
        "none" | "无" => IssuePriority::None,
        other => return Err(format!("不认识的优先级：{other}")),
    })
}

fn parse_role(text: &str) -> Result<Role, String> {
    Ok(match text.trim().to_ascii_lowercase().as_str() {
        "owner" | "所有者" => Role::Owner,
        "admin" | "管理员" => Role::Admin,
        "member" | "成员" => Role::Member,
        "viewer" | "只读" => Role::Viewer,
        other => return Err(format!("不认识的角色：{other}（owner/admin/member/viewer）")),
    })
}

fn parse_pr_status(text: &str) -> Result<PullRequestStatus, String> {
    Ok(match text.trim().to_ascii_lowercase().as_str() {
        "draft" | "草稿" => PullRequestStatus::Draft,
        "open" | "待合并" => PullRequestStatus::Open,
        "merged" | "已合并" => PullRequestStatus::Merged,
        "closed" | "已关闭" => PullRequestStatus::Closed,
        other => return Err(format!("不认识的 PR 状态：{other}（draft/open/merged/closed）")),
    })
}

fn property_json(prop: &IssueProperty) -> Value {
    serde_json::to_value(prop).unwrap_or(Value::Null)
}

fn property_target_arg(args: &Value, allow_name: bool) -> Result<String, String> {
    let keys: &[&str] = if allow_name {
        &["property", "property_id", "id", "name"]
    } else {
        &["property", "property_id", "id"]
    };
    for key in keys {
        if let Some(value) = args
            .get(*key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Ok(value.to_string());
        }
    }
    Err("必须给 property（属性编号或名字）".into())
}

fn attachment_target_arg(args: &Value) -> Result<teamai_core::ids::AttachmentId, String> {
    for key in ["id", "attachment", "attachment_id"] {
        if let Some(raw) = args
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|raw| !raw.is_empty())
        {
            return raw
                .parse()
                .map_err(|_| format!("无法解析的附件编号：{raw}"));
        }
    }
    Err("必须给 id（附件编号）".into())
}

fn json_object_arg(raw: &Value, field: &str) -> Result<serde_json::Map<String, Value>, String> {
    match raw {
        Value::Object(map) => Ok(map.clone()),
        Value::String(text) => {
            let value: Value = serde_json::from_str(text)
                .map_err(|e| format!("{field} 必须是 JSON 对象：{e}"))?;
            value
                .as_object()
                .cloned()
                .ok_or_else(|| format!("{field} 必须是 JSON 对象 {{属性: [值...]}}"))
        }
        _ => Err(format!("{field} 必须是 JSON 对象 {{属性: [值...]}}")),
    }
}

fn view_ref_arg(args: &Value) -> Result<String, String> {
    args.get("id")
        .or_else(|| args.get("name"))
        .or_else(|| args.get("view"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .ok_or_else(|| "缺少视图 id/name".to_string())
}

fn view_object_arg(args: &Value, field: &str) -> Result<Value, String> {
    let raw = args
        .get(field)
        .ok_or_else(|| format!("缺少 {field}"))?;
    Ok(Value::Object(json_object_arg(raw, field)?))
}

fn view_variant_arg(raw: &str) -> Result<Option<IssueViewScopeVariant>, String> {
    let raw = raw.trim();
    if raw.is_empty() || matches!(raw.to_ascii_lowercase().as_str(), "none" | "null") {
        return Ok(None);
    }
    raw.parse::<IssueViewScopeVariant>()
        .map(Some)
        .map_err(|e: String| e)
}

fn view_json(view: &IssueView) -> Value {
    serde_json::to_value(view).unwrap_or(Value::Null)
}

fn builtin_view_json(view: &BuiltinIssueView) -> Value {
    json!({
        "id": view.id,
        "name": view.name,
        "description": view.description,
        "scope_type": "workspace",
        "scope_id": null,
        "scope_variant": null,
        "visibility": "private",
        "definition_version": 1,
        "query": view.query,
        "display": view.display,
        "builtin": true,
    })
}

fn property_option_from_value(item: &Value) -> Result<PropertyOption, String> {
    match item {
        Value::String(name) => {
            let name = name.trim();
            if name.is_empty() {
                return Err("选项名不能为空".into());
            }
            Ok(PropertyOption {
                id: String::new(),
                name: name.to_string(),
                color: DEFAULT_OPTION_COLOR.to_string(),
            })
        }
        Value::Object(map) => {
            let name = map
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or("选项对象必须给 name")?;
            Ok(PropertyOption {
                id: map
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                name: name.to_string(),
                color: map
                    .get("color")
                    .and_then(Value::as_str)
                    .unwrap_or(DEFAULT_OPTION_COLOR)
                    .to_string(),
            })
        }
        _ => Err("options 的每一项必须是字符串或 {name, color, id} 对象".into()),
    }
}

fn property_config_from_args(args: &Value) -> Result<Option<PropertyConfig>, String> {
    if let Some(raw) = args.get("options").filter(|value| !value.is_null()) {
        let items = raw
            .as_array()
            .ok_or("options 必须是数组")?;
        let mut options = Vec::with_capacity(items.len());
        for item in items {
            options.push(property_option_from_value(item)?);
        }
        return Ok(Some(PropertyConfig { options }));
    }
    if let Some(raw) = args.get("config").filter(|value| !value.is_null()) {
        let config: PropertyConfig =
            serde_json::from_value(raw.clone()).map_err(|e| format!("config 格式无效：{e}"))?;
        return Ok(Some(config));
    }
    Ok(None)
}

fn readable_option_name(prop: &IssueProperty, raw: &str) -> String {
    prop.config
        .option(raw)
        .map(|option| option.name.clone())
        .unwrap_or_else(|| raw.to_string())
}

fn readable_member_name(members: &[teamai_core::org::Member], raw: &str) -> String {
    let raw = raw.strip_prefix("member:").unwrap_or(raw);
    if let Ok(id) = raw.parse::<teamai_core::ids::MemberId>()
        && let Some(member) = members.iter().find(|m| m.id == id)
    {
        return member.name.clone();
    }
    raw.to_string()
}

fn readable_property_value(
    prop: &IssueProperty,
    value: &Value,
    members: &[teamai_core::org::Member],
) -> Value {
    match prop.property_type {
        PropertyType::Select => value
            .as_str()
            .map(|raw| Value::String(readable_option_name(prop, raw)))
            .unwrap_or_else(|| value.clone()),
        PropertyType::MultiSelect => value
            .as_array()
            .map(|items| {
                Value::Array(
                    items
                        .iter()
                        .map(|item| match item.as_str() {
                            Some(raw) => Value::String(readable_option_name(prop, raw)),
                            None => item.clone(),
                        })
                        .collect(),
                )
            })
            .unwrap_or_else(|| value.clone()),
        PropertyType::Actor => value
            .as_str()
            .map(|raw| Value::String(readable_member_name(members, raw)))
            .unwrap_or_else(|| value.clone()),
        PropertyType::MultiActor => value
            .as_array()
            .map(|items| {
                Value::Array(
                    items
                        .iter()
                        .map(|item| match item.as_str() {
                            Some(raw) => Value::String(readable_member_name(members, raw)),
                            None => item.clone(),
                        })
                        .collect(),
                )
            })
            .unwrap_or_else(|| value.clone()),
        _ => value.clone(),
    }
}

fn property_values_map(
    issue: &Issue,
    properties: &[IssueProperty],
    members: &[teamai_core::org::Member],
) -> Value {
    let mut map = serde_json::Map::new();
    for prop in properties {
        if let Some(value) = issue.properties.get(&prop.id) {
            map.insert(
                prop.name.clone(),
                readable_property_value(prop, value, members),
            );
        }
    }
    Value::Object(map)
}

fn coerce_issue_property_value(prop: &IssueProperty, value: Value) -> Result<Value, String> {
    let Value::String(text) = value else {
        return Ok(value);
    };
    match prop.property_type {
        PropertyType::Number => {
            let number: f64 = text
                .trim()
                .parse()
                .map_err(|_| format!("属性「{}」需要数字：{text}", prop.name))?;
            if !number.is_finite() {
                return Err(format!("属性「{}」需要有限数字：{text}", prop.name));
            }
            Ok(json!(number))
        }
        PropertyType::Checkbox => {
            let value = match text.trim().to_ascii_lowercase().as_str() {
                "true" | "1" | "yes" | "on" | "是" => true,
                "false" | "0" | "no" | "off" | "否" => false,
                _ => {
                    return Err(format!(
                        "属性「{}」需要 true 或 false：{text}",
                        prop.name
                    ));
                }
            };
            Ok(Value::Bool(value))
        }
        PropertyType::MultiSelect
        | PropertyType::MultiActor
        | PropertyType::MultiText
        | PropertyType::MultiUrl => {
            let text = text.trim();
            if text.starts_with('[') {
                let value: Value = serde_json::from_str(text)
                    .map_err(|e| format!("属性「{}」的数组格式无效：{e}", prop.name))?;
                Ok(value)
            } else {
                Ok(Value::Array(
                    text.split(',')
                        .map(str::trim)
                        .filter(|part| !part.is_empty())
                        .map(|part| Value::String(part.to_string()))
                        .collect(),
                ))
            }
        }
        _ => Ok(Value::String(text)),
    }
}

/// 工具清单。描述写给人（其实也写给模型）看：什么时候该用。
fn tool_list() -> Value {
    json!([
        {
            "name": "teamai_issue_list",
            "description": "列出这个工作台里的任务。想知道有哪些活、某列堆了什么、按关键词找任务时用。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": {"type": "string", "description": "项目短码、名字或编号；none 只看未归属项目的任务"},
                    "state": {"type": "string", "description": "只看某一列：backlog/todo/in_progress/in_review/done/cancelled，或直接写列名（如「待评审」）；可逗号分隔多列"},
                    "assignee": {"type": "string", "description": "按负责人过滤；none 表示只看未指派"},
                    "creator": {"type": "string", "description": "按创建人过滤：成员名字/编号，或「我」"},
                    "parent": {"type": "string", "description": "只看某个父任务下的子任务（父任务 KEY）；none 只看顶层任务"},
                    "priority": {"type": "string", "description": "none/low/medium/high/urgent"},
                    "label": {"type": "string", "description": "标签名字或编号；逗号分隔多个时需全部命中"},
                    "search": {"type": "string", "description": "按标题/正文关键词过滤"},
                    "view": {"type": "string", "description": "套用保存视图或内置视图（id 或名字，如 my_work/overdue）；可再叠加其他筛选参数"},
                    "open_only": {"type": "boolean", "description": "只看没关闭的任务"},
                    "overdue": {"type": "boolean", "description": "只看已过截止日期且未关闭的任务"},
                    "unlabeled": {"type": "boolean", "description": "只看没有任何标签的任务"},
                    "blocked": {"type": "boolean", "description": "只看存在未完成阻塞任务的被阻塞任务（含同一父任务下更低阶段的未完成子任务）"},
                    "no_due": {"type": "boolean", "description": "只看没有截止日期的任务"},
                    "no_estimate": {"type": "boolean", "description": "只看没有预估点数的任务"},
                    "due_after": {"type": "string", "description": "截止日期不早于该日期（YYYY-MM-DD）或毫秒时间戳"},
                    "due_before": {"type": "string", "description": "截止日期不晚于该日期（YYYY-MM-DD）或毫秒时间戳"},
                    "created_after": {"type": "string", "description": "创建时间不早于该日期（YYYY-MM-DD）或毫秒时间戳"},
                    "created_before": {"type": "string", "description": "创建时间不晚于该日期（YYYY-MM-DD）或毫秒时间戳"},
                    "updated_after": {"type": "string", "description": "更新时间不早于该日期（YYYY-MM-DD）或毫秒时间戳"},
                    "updated_before": {"type": "string", "description": "更新时间不晚于该日期（YYYY-MM-DD）或毫秒时间戳"},
                    "sort": {"type": "string", "description": "排序：board（默认）/priority/due/created/updated，或 property:<属性名或编号>"},
                    "properties": {"type": ["object", "string"], "description": "自定义属性筛选：JSON 对象 {属性名或编号: [值或 {op,value}]}，同属性内 OR、不同属性 AND；支持 __none__ 表示未设置"},
                    "offset": {"type": "integer", "description": "跳过前多少条（配合 limit 翻页）"},
                    "squad": {"type": "string", "description": "只看某个小队的任务（填小队名）；none 只看未挂小队"},
                    "limit": {"type": "integer", "description": "最多返回多少条，默认 50"}
                }
            }
        },
        {
            "name": "teamai_view_list",
            "description": "列出当前成员可见的保存视图（自己的私有 + 工作区共享）以及内置视图。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "scope_type": {"type": "string", "description": "workspace/my/project/all"},
                    "scope_id": {"type": "string", "description": "scope_type=project 时的项目短码/名字/编号"},
                    "include_builtins": {"type": "boolean", "description": "是否返回内置视图，默认 true"}
                }
            }
        },
        {
            "name": "teamai_view_get",
            "description": "查看一个保存视图或内置视图的 query/display 定义与权限信息。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": {"type": "string", "description": "视图 id 或名字；内置视图也可用 id"}
                },
                "required": ["id"]
            }
        },
        {
            "name": "teamai_view_create",
            "description": "保存一个新视图。query 是筛选 JSON（statusFilters/priorityFilters/assigneeFilters/overdue/blocked/propertyFilters 等），display 是布局 JSON（viewMode 支持 list/board/table/gantt/swimlane）。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": {"type": "string", "description": "视图名（1-80 字）"},
                    "scope_type": {"type": "string", "description": "workspace/my/project，默认 workspace"},
                    "scope_id": {"type": "string", "description": "项目视图的项目短码/名字/编号"},
                    "scope_variant": {"type": "string", "description": "my: assigned/created/involved/any；workspace/project: members/agents"},
                    "visibility": {"type": "string", "description": "private（默认）或 workspace（共享）"},
                    "definition_version": {"type": "integer", "description": "定义版本，当前固定 1"},
                    "query": {"type": ["object", "string"], "description": "筛选 JSON 对象"},
                    "display": {"type": ["object", "string"], "description": "展示 JSON 对象"}
                },
                "required": ["name"]
            }
        },
        {
            "name": "teamai_view_update",
            "description": "修改保存视图（需要乐观锁：可传 expected_revision，否则按当前 revision 更新）。scope_type/scope_id 不可改。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": {"type": "string", "description": "视图 id 或名字"},
                    "name": {"type": "string"},
                    "scope_variant": {"type": ["string", "null"], "description": "改范围变体；null 或 none 清空"},
                    "visibility": {"type": "string", "description": "private / workspace"},
                    "definition_version": {"type": "integer"},
                    "query": {"type": ["object", "string"]},
                    "display": {"type": ["object", "string"]},
                    "expected_revision": {"type": "integer"}
                },
                "required": ["id"]
            }
        },
        {
            "name": "teamai_view_delete",
            "description": "删除保存视图（内置视图不可删除）。",
            "inputSchema": {
                "type": "object",
                "properties": {"id": {"type": "string", "description": "视图 id 或名字"}},
                "required": ["id"]
            }
        },
        {
            "name": "teamai_issue_get",
            "description": "看一个任务的完整信息：正文、状态、负责人、评论、附件、交付物版本、最近几次运行。动手之前先看它。",
            "inputSchema": {
                "type": "object",
                "properties": {"key": {"type": "string", "description": "任务编号，如 MAIN-1"}},
                "required": ["key"]
            }
        },
        {
            "name": "teamai_issue_create",
            "description": "新建任务。会把活记到看板上；指定 squad 且不指定 assignee 时负责人默认归队长，队长是智能体则会被自动派活。标题可省略，由描述自动生成。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "title": {"type": "string", "description": "一句话说清要做什么；省略时从 body 自动生成"},
                    "body": {"type": "string", "description": "背景、验收标准；单行短文本可作为标题"},
                    "priority": {"type": "string", "description": "urgent/high/medium/low/none"},
                    "project": {"type": "string", "description": "项目短码，不填就用默认项目"},
                    "state": {"type": "string", "description": "状态列名字、类别或编号；受项目工作流约束，不填落到 Todo"},
                    "squad": {"type": "string", "description": "小队名，不填就不挂小队"},
                    "assignee": {"type": "string", "description": "负责人名字（成员或智能体），不填就按小队队长规则"},
                    "parent": {"type": "string", "description": "父任务 KEY，可选"},
                    "stage": {"type": ["integer", "string", "null"], "description": "子任务阶段（从 1 开始）；省略或 none 为未分组，同父任务下低阶段是高阶段的隐式前置"},
                    "due_at": {"type": ["string", "integer", "null"], "description": "截止日期 YYYY-MM-DD、毫秒时间戳或 null"},
                    "estimate": {"type": ["integer", "string", "null"], "description": "预估点数"},
                    "labels": {"type": "array", "items": {"type": "string"}, "description": "标签名字或编号列表"},
                    "label": {"type": "string", "description": "单个标签名字或编号（也可用 labels）"},
                    "properties": {"type": ["object", "string"], "description": "创建时顺便设置的自定义属性：{属性名或编号: 值}；成员/选项可用名字"}
                }
            }
        },
        {
            "name": "teamai_issue_clone",
            "description": "复制一个任务：正文、项目、优先级、负责人、父任务、小队、标签、截止日期与预估照抄，新任务回到排队列。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": {"type": "string", "description": "要复制的任务 KEY"},
                    "title": {"type": "string", "description": "新任务标题，不填为原标题加「（副本）」"}
                },
                "required": ["key"]
            }
        },
        {
            "name": "teamai_issue_move",
            "description": "把任务移到另一列。会校验状态机：非法迁移会被拒绝并说明原因。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": {"type": "string"},
                    "to": {"type": "string", "description": "目标列：类别名或列名"}
                },
                "required": ["key", "to"]
            }
        },
        {
            "name": "teamai_issue_assign",
            "description": "指派或清空任务负责人（传成员名字或 none）。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": {"type": "string"},
                    "assignee": {"type": "string", "description": "成员名字；none 表示清空负责人"}
                },
                "required": ["key", "assignee"]
            }
        },
        {
            "name": "teamai_issue_set_project",
            "description": "把任务移到另一个项目（按目标项目重新编号，KEY 会变化）或 none 移出项目。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": {"type": "string"},
                    "project": {"type": "string", "description": "项目短码、名字或编号；none 移出项目"}
                },
                "required": ["key", "project"]
            }
        },
        {
            "name": "teamai_issue_comment",
            "description": "在任务下留一条评论。写 @智能体名字 会让它立刻接手这条任务（评论即协议），并带上这条评论作为交接上下文；@普通人 只进收件箱。可带本地文件作为评论附件（交付物），同名同类型再次上传自动成为新版本。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": {"type": "string"},
                    "body": {"type": "string"},
                    "attachments": {
                        "type": ["array", "string"],
                        "items": {"type": "string"},
                        "description": "本地文件路径数组（或逗号分隔字符串）；作为这条评论的交付物上传"
                    }
                },
                "required": ["key", "body"]
            }
        },
        {
            "name": "teamai_issue_attachments",
            "description": "列出一个任务的全部附件（任务描述附件 + 评论附件），含文件名、大小、下载路径与所属评论。",
            "inputSchema": {
                "type": "object",
                "properties": {"key": {"type": "string"}},
                "required": ["key"]
            }
        },
        {
            "name": "teamai_issue_deliverables",
            "description": "列出一个任务的交付物：只统计评论附件，同名同内容类型的上传归并为版本，最新的排在前面。",
            "inputSchema": {
                "type": "object",
                "properties": {"key": {"type": "string"}},
                "required": ["key"]
            }
        },
        {
            "name": "teamai_attachment_upload",
            "description": "把本地文件上传为任务附件。不传 comment_id 时挂在任务描述上（输入文件）；传 comment_id 时作为该评论的交付物。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": {"type": "string"},
                    "path": {"type": "string", "description": "本地文件路径（也接受 file 别名）"},
                    "comment_id": {"type": "string", "description": "评论编号；传了就是该评论的交付物"},
                    "filename": {"type": "string", "description": "覆盖文件名，可选"},
                    "content_type": {"type": "string", "description": "覆盖内容类型，可选；默认按扩展名推断"}
                },
                "required": ["key", "path"]
            }
        },
        {
            "name": "teamai_attachment_delete",
            "description": "删除一个附件（上传者本人或管理员）。删除评论附件会减少对应交付物的版本。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": {"type": "string", "description": "附件编号"}
                },
                "required": ["id"]
            }
        },
        {
            "name": "teamai_comment_delete",
            "description": "删除一条评论（作者本人或管理员）。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": {"type": "string"},
                    "comment_id": {"type": "string", "description": "评论编号（teamai_issue_get 的 comments[].id）"}
                },
                "required": ["key", "comment_id"]
            }
        },
        {
            "name": "teamai_comment_update",
            "description": "修改一条评论正文（作者本人或管理员）。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": {"type": "string"},
                    "comment_id": {"type": "string", "description": "评论编号（teamai_issue_get 的 comments[].id）"},
                    "body": {"type": "string", "description": "新的评论正文"}
                },
                "required": ["key", "comment_id", "body"]
            }
        },
        {
            "name": "teamai_issue_update",
            "description": "修改任务标题/描述/优先级/截止日期/预估点数/子任务阶段；due_at、stage 可传 null 或 none 清除。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": {"type": "string"},
                    "title": {"type": "string"},
                    "body": {"type": "string"},
                    "priority": {"type": "string", "description": "none/low/medium/high/urgent"},
                    "due_at": {"type": ["string", "integer", "null"], "description": "YYYY-MM-DD、毫秒时间戳或 null"},
                    "estimate": {"type": ["integer", "string", "null"]},
                    "stage": {"type": ["integer", "string", "null"], "description": "子任务阶段（从 1 开始）；null/none 清除"}
                },
                "required": ["key"]
            }
        },
        {
            "name": "teamai_issue_batch_update",
            "description": "批量编辑多个任务：状态/优先级/负责人/项目/小队/阶段/标签。字段缺省不动；assignee、project、squad、stage 传 null 或 none 清空。返回批量记录与批次编号，可用于撤销。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "keys": {"type": ["array", "string"], "items": {"type": "string"}, "description": "任务 KEY/编号数组（最多 100 个），也接受逗号分隔字符串"},
                    "state": {"type": "string", "description": "状态列名、类别或编号"},
                    "priority": {"type": "string", "description": "none/low/medium/high/urgent"},
                    "assignee": {"type": ["string", "null"], "description": "成员名字/编号/我；null 或 none 清空"},
                    "project": {"type": ["string", "null"], "description": "项目短码/名字/编号；null 或 none 清空"},
                    "squad": {"type": ["string", "null"], "description": "小队名；null 或 none 清空"},
                    "stage": {"type": ["integer", "string", "null"], "description": "子任务阶段（从 1 开始）；null/none 清空"},
                    "add_labels": {"type": ["array", "string"], "items": {"type": "string"}, "description": "要加上的标签名/编号（数组或逗号分隔）"},
                    "remove_labels": {"type": ["array", "string"], "items": {"type": "string"}, "description": "要移除的标签名/编号（数组或逗号分隔）"}
                },
                "required": ["keys"]
            }
        },
        {
            "name": "teamai_issue_batch_undo",
            "description": "撤销一次批量编辑。给 batch_id 撤销指定批次；省略则撤销最近一次尚未撤销的批量编辑。任务被后续修改冲突时会拒绝。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "batch_id": {"type": "string", "description": "批次编号（也接受 id/batch 别名）；省略撤销最近一批"}
                }
            }
        },
        {
            "name": "teamai_issue_batch_list",
            "description": "列出当前成员最近的批量编辑记录（含已撤销）。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "limit": {"type": "integer", "description": "最多返回多少条，默认 20，最大 200"}
                }
            }
        },
        {
            "name": "teamai_issue_subscribe",
            "description": "订阅一条任务：之后该任务的评论、状态和字段变化会给当前成员发收件箱通知。创建者、负责人、评论者和评审者会自动订阅。",
            "inputSchema": {
                "type": "object",
                "properties": {"key": {"type": "string", "description": "任务 KEY/编号，如 MAIN-1"}},
                "required": ["key"]
            }
        },
        {
            "name": "teamai_issue_unsubscribe",
            "description": "取消订阅一条任务，之后不再收到该任务的评论与字段更新通知。",
            "inputSchema": {
                "type": "object",
                "properties": {"key": {"type": "string", "description": "任务 KEY/编号，如 MAIN-1"}},
                "required": ["key"]
            }
        },
        {
            "name": "teamai_issue_subscribers",
            "description": "查看一条任务的订阅状态与全部订阅者。",
            "inputSchema": {
                "type": "object",
                "properties": {"key": {"type": "string", "description": "任务 KEY/编号，如 MAIN-1"}},
                "required": ["key"]
            }
        },
        {
            "name": "teamai_issue_delete",
            "description": "删除一个任务（连同评论、标签关系、评审等关联记录）。",
            "inputSchema": {
                "type": "object",
                "properties": {"key": {"type": "string"}},
                "required": ["key"]
            }
        },
        {
            "name": "teamai_issue_dispatch",
            "description": "把任务派给某个智能体去跑。它会自己接手、在你自己的机器上执行，跑完进待评审。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": {"type": "string"},
                    "agent": {"type": "string", "description": "智能体名字，不填就用第一个"}
                },
                "required": ["key"]
            }
        },
        {
            "name": "teamai_issue_review",
            "description": "提交评审结论：通过就进已完成，要求修改就回执行中。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": {"type": "string"},
                    "verdict": {"type": "string", "description": "approve / changes / comment"},
                    "body": {"type": "string", "description": "评审意见"}
                },
                "required": ["key", "verdict"]
            }
        },
        {
            "name": "teamai_agent_list",
            "description": "列出工作台里的智能体：名字、提供方、当前状态、并发上限。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "enabled": {"type": "boolean", "description": "可选启用状态过滤：true 只看启用，false 只看停用"}
                }
            }
        },
        {
            "name": "teamai_provider_list",
            "description": "列出 31 个内置 Provider CLI 预设与通过环境变量接入的自定义 provider：展示名、协议、启动命令、探测可执行文件、覆盖环境变量与静态模型/thinking 目录。",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "teamai_provider_models",
            "description": "查看某个 provider 的模型目录与每个模型支持的 thinking 级别；没有内置目录时可用环境变量 TEAMAI_MODELS_<NAME> 补充。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "provider": {"type": "string", "description": "provider 名字，如 claude/codex/grok"}
                },
                "required": ["provider"]
            }
        },
        {
            "name": "teamai_runtime_list",
            "description": "列出工作区运行时（本机 / 远程 daemon）：名称、类型、主机、在线状态。",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "teamai_runtime_detect",
            "description": "重新探测本机 PATH 上的 provider CLI，返回可用的运行时应用列表。",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "teamai_state_list",
            "description": "列出工作流状态列：编号、名称、类别、颜色与顺序。",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "teamai_state_update",
            "description": "修改状态列名称或颜色，或用 direction=up/down 调整状态列顺序；类别与状态机迁移规则不变。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "state": {"type": "string", "description": "状态列名字、类别或编号"},
                    "name": {"type": "string", "description": "新列名（可选）"},
                    "color": {"type": "string", "description": "新颜色 #RGB 或 #RRGGBB（可选）"},
                    "direction": {"type": "string", "enum": ["up", "down"], "description": "上下移动状态列（不能与 name/color 同时使用）"}
                },
                "required": ["state"]
            }
        },
        {
            "name": "teamai_state_create",
            "description": "新建工作流状态列；类别决定状态机语义，名称在工作区内不区分大小写唯一。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": {"type": "string", "description": "状态列名称"},
                    "category": {"type": "string", "description": "backlog/todo/in_progress/in_review/done/cancelled，或中文类别名"},
                    "color": {"type": "string", "description": "颜色 #RGB 或 #RRGGBB（可选，默认用类别颜色）"}
                },
                "required": ["name", "category"]
            }
        },
        {
            "name": "teamai_state_delete",
            "description": "删除一个状态列；每个类别至少保留一个状态，且不能仍被任务或项目工作流引用。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "state": {"type": "string", "description": "状态列名字、类别或编号"}
                },
                "required": ["state"]
            }
        },
        {
            "name": "teamai_project_workflow_get",
            "description": "查看项目工作流：custom=true 表示项目自定义状态列顺序，否则沿用工作区默认。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": {"type": "string", "description": "项目短码、名字或编号"}
                },
                "required": ["project"]
            }
        },
        {
            "name": "teamai_project_workflow_set",
            "description": "设置项目工作流状态列及顺序；必须覆盖六个类别（backlog/todo/in_progress/in_review/done/cancelled）。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": {"type": "string", "description": "项目短码、名字或编号"},
                    "states": {
                        "oneOf": [
                            {"type": "array", "items": {"type": "string"}},
                            {"type": "string"}
                        ],
                        "description": "状态列名字/编号数组，或逗号分隔字符串"
                    }
                },
                "required": ["project", "states"]
            }
        },
        {
            "name": "teamai_project_workflow_reset",
            "description": "重置项目工作流，恢复使用工作区全部状态列。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": {"type": "string", "description": "项目短码、名字或编号"}
                },
                "required": ["project"]
            }
        },
        {
            "name": "teamai_agent_create",
            "description": "新建智能体；可指定 provider/model/thinking_level/system_prompt/并发/绑定 runtime。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": {"type": "string"},
                    "provider": {"type": "string", "description": "默认 mcode"},
                    "model": {"type": "string"},
                    "thinking_level": {"type": "string", "description": "思考/推理级别，如 low/medium/high；留空用 provider 默认"},
                    "mcp_config": {"type": ["object", "string"], "description": "Agent 级 MCP 配置，如 {\"mcpServers\":{\"local\":{\"command\":\"npx\",\"args\":[\"demo-mcp\"]}}}；也接受 JSON 字符串"},
                    "system_prompt": {"type": "string"},
                    "max_concurrency": {"type": "integer"},
                    "runtime": {"type": "string", "description": "运行时编号或 local"}
                },
                "required": ["name"]
            }
        },
        {
            "name": "teamai_agent_update",
            "description": "修改智能体：名字/provider/模型/thinking_level/提示词/并发/启停/绑定 runtime。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "agent": {"type": "string", "description": "智能体名字或编号"},
                    "name": {"type": "string"},
                    "provider": {"type": "string"},
                    "model": {"type": ["string", "null"]},
                    "thinking_level": {"type": ["string", "null"]},
                    "mcp_config": {"type": ["object", "string", "null"], "description": "Agent 级 MCP 配置；传 null 或空串清空"},
                    "system_prompt": {"type": "string"},
                    "max_concurrency": {"type": "integer"},
                    "enabled": {"type": "boolean"},
                    "runtime": {"type": ["string", "null"]}
                },
                "required": ["agent"]
            }
        },
        {
            "name": "teamai_agent_delete",
            "description": "删除智能体及其对应的成员记录。",
            "inputSchema": {
                "type": "object",
                "properties": {"agent": {"type": "string"}},
                "required": ["agent"]
            }
        },
        {
            "name": "teamai_project_list",
            "description": "列出项目及其短码。建任务时如果不知道短码，先看这里。",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "teamai_project_create",
            "description": "新建项目：名字、短码，可选描述/仓库地址/默认分支（自动推断 VCS）。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": {"type": "string"},
                    "key": {"type": "string", "description": "项目短码，如 TEAM"},
                    "description": {"type": "string"},
                    "repo_url": {"type": "string"},
                    "default_branch": {"type": "string"}
                },
                "required": ["name", "key"]
            }
        },
        {
            "name": "teamai_project_update",
            "description": "修改项目；repo_url 传 null 或空串可清空，并按仓库地址重新推断 VCS。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": {"type": "string", "description": "项目短码、名字或编号"},
                    "name": {"type": "string"},
                    "key": {"type": "string"},
                    "description": {"type": "string"},
                    "repo_url": {"type": ["string", "null"]},
                    "default_branch": {"type": "string"}
                },
                "required": ["project"]
            }
        },
        {
            "name": "teamai_project_delete",
            "description": "删除项目（项目下任务退回无项目，不会连带删除任务）。",
            "inputSchema": {
                "type": "object",
                "properties": {"project": {"type": "string"}},
                "required": ["project"]
            }
        },
        {
            "name": "teamai_project_doc_list",
            "description": "列出项目的上下文文档。派发任务时这些文档会自动拼进 Agent 提示词。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": {"type": "string", "description": "项目短码、名字或 id"},
                    "source": {"type": "string", "description": "可选来源过滤：local/repo/all"}
                },
                "required": ["project"]
            }
        },
        {
            "name": "teamai_project_doc_create",
            "description": "给项目新增一篇上下文文档（架构说明、约定、术语表），之后派活会自动带上。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": {"type": "string", "description": "项目短码、名字或 id"},
                    "title": {"type": "string"},
                    "body": {"type": "string"}
                },
                "required": ["project", "title", "body"]
            }
        },
        {
            "name": "teamai_project_doc_update",
            "description": "修改一篇项目文档并生成新版本；先 teamai_project_doc_list 拿 id。传 base_revision 可做乐观锁，版本已变化会被拒绝。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": {"type": "string", "description": "文档编号"},
                    "title": {"type": "string"},
                    "body": {"type": "string"},
                    "base_revision": {"type": ["integer", "string"], "description": "保存前基于的版本号；可省略"},
                    "message": {"type": "string", "description": "写入历史的版本说明，如「补充验收标准」"}
                },
                "required": ["id"]
            }
        },
        {
            "name": "teamai_project_doc_history",
            "description": "查看项目文档的版本历史（最新在前），含作者、时间、版本说明与正文快照。",
            "inputSchema": {
                "type": "object",
                "properties": {"id": {"type": "string", "description": "文档编号"}},
                "required": ["id"]
            }
        },
        {
            "name": "teamai_project_doc_restore",
            "description": "把项目文档恢复到指定历史版本；恢复会生成一个新版本，不删除旧历史。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": {"type": "string", "description": "文档编号"},
                    "revision": {"type": ["integer", "string"], "description": "要恢复到的版本号"}
                },
                "required": ["id", "revision"]
            }
        },
        {
            "name": "teamai_project_doc_comments",
            "description": "列出项目文档上的讨论与回复。",
            "inputSchema": {
                "type": "object",
                "properties": {"id": {"type": "string", "description": "文档编号"}},
                "required": ["id"]
            }
        },
        {
            "name": "teamai_project_doc_comment_add",
            "description": "在项目文档上发起讨论或回复某个讨论。正文里 @成员名 会向成员收件箱发提及通知；回复只挂在根帖下。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": {"type": "string", "description": "文档编号"},
                    "body": {"type": "string", "description": "讨论正文"},
                    "quote": {"type": "string", "description": "可选：引用文档片段（根帖有效）"},
                    "parent_id": {"type": "string", "description": "可选：要回复的讨论根帖编号"}
                },
                "required": ["id", "body"]
            }
        },
        {
            "name": "teamai_project_doc_comment_update",
            "description": "修改自己的文档评论正文（管理员也可修改）。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": {"type": "string", "description": "可选：文档编号；省略时自动按评论查找文档"},
                    "comment_id": {"type": "string", "description": "文档评论编号"},
                    "body": {"type": "string"}
                },
                "required": ["comment_id", "body"]
            }
        },
        {
            "name": "teamai_project_doc_comment_delete",
            "description": "删除自己的文档评论（管理员也可删除）；删除讨论根帖会一并删除回复。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": {"type": "string", "description": "可选：文档编号"},
                    "comment_id": {"type": "string", "description": "文档评论编号"}
                },
                "required": ["comment_id"]
            }
        },
        {
            "name": "teamai_project_doc_comment_resolve",
            "description": "解决或重新打开一个文档讨论根帖（回复不能单独解决）。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": {"type": "string", "description": "可选：文档编号"},
                    "comment_id": {"type": "string", "description": "文档讨论根帖编号"},
                    "resolved": {"type": "boolean", "description": "true 解决，false 重新打开；省略时默认解决"},
                    "reopen": {"type": "boolean", "description": "为 true 时重新打开（resolved 未传时生效）"}
                },
                "required": ["comment_id"]
            }
        },
        {
            "name": "teamai_project_doc_delete",
            "description": "删除一篇项目文档；先 teamai_project_doc_list 拿 id。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": {"type": "string", "description": "文档编号"}
                },
                "required": ["id"]
            }
        },
        {
            "name": "teamai_project_doc_sync",
            "description": "从服务端仓库的 `.teamai/docs/*.md` 导入/更新/清理项目文档；不覆盖同名本地文档。",
            "inputSchema": {
                "type": "object",
                "properties": {"project": {"type": "string", "description": "项目短码、名字或编号"}},
                "required": ["project"]
            }
        },
        {
            "name": "teamai_project_access_list",
            "description": "列出项目访问白名单；没有记录时按工作区角色兜底。",
            "inputSchema": {
                "type": "object",
                "properties": {"project": {"type": "string", "description": "项目短码、名字或编号"}},
                "required": ["project"]
            }
        },
        {
            "name": "teamai_project_access_set",
            "description": "设置成员对项目的访问级别：read / write / admin。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": {"type": "string"},
                    "member": {"type": "string", "description": "人类成员名字或编号"},
                    "level": {"type": "string", "description": "read/write/admin，默认 read"}
                },
                "required": ["project", "member"]
            }
        },
        {
            "name": "teamai_project_access_remove",
            "description": "移除成员的某项目访问白名单记录。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": {"type": "string"},
                    "member": {"type": "string"}
                },
                "required": ["project", "member"]
            }
        },
        {
            "name": "teamai_squad_list",
            "description": "列出小队：名字、说明、队长、成员。建任务要挂小队时先看这里。",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "teamai_squad_create",
            "description": "新建小队。队长自动算成员；名字重复会被拒绝。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": {"type": "string", "description": "小队名字"},
                    "description": {"type": "string", "description": "小队说明"},
                    "leader": {"type": "string", "description": "队长名字（成员或智能体），可不填"}
                },
                "required": ["name"]
            }
        },
        {
            "name": "teamai_squad_update",
            "description": "改小队：名字、说明、队长。换队长会自动把新队长加入成员、旧队长移出成员；leader 传空字符串表示清空队长。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "squad": {"type": "string", "description": "当前小队名"},
                    "name": {"type": "string", "description": "新名字"},
                    "description": {"type": "string", "description": "新说明"},
                    "leader": {"type": "string", "description": "新队长名字，空字符串清空"}
                },
                "required": ["squad"]
            }
        },
        {
            "name": "teamai_squad_add_member",
            "description": "把成员或智能体加进小队。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "squad": {"type": "string", "description": "小队名"},
                    "member": {"type": "string", "description": "成员或智能体名字"}
                },
                "required": ["squad", "member"]
            }
        },
        {
            "name": "teamai_squad_remove_member",
            "description": "把成员或智能体移出小队。移出的是队长时会同时清空队长。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "squad": {"type": "string", "description": "小队名"},
                    "member": {"type": "string", "description": "成员或智能体名字"}
                },
                "required": ["squad", "member"]
            }
        },
        {
            "name": "teamai_issue_assign_squad",
            "description": "把任务改挂到某个小队，或传空字符串移出小队。任务还没负责人时默认归新队长；队长是智能体会立刻派活。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": {"type": "string", "description": "任务编号，如 MAIN-1"},
                    "squad": {"type": "string", "description": "小队名；空字符串表示移出小队"}
                },
                "required": ["key", "squad"]
            }
        },
        {
            "name": "teamai_inbox_list",
            "description": "看收件箱：谁在等你拍板、哪些运行结束了。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "unread_only": {"type": "boolean"},
                    "kind": {"type": "string", "description": "通知类型：assigned/mentioned/review_requested/run_finished/permission_needed/autopilot_fired/overdue/children_done/subscribed；可逗号分隔多个"},
                    "limit": {"type": "integer", "description": "默认 50，上限 500"}
                }
            }
        },
        {
            "name": "teamai_inbox_read",
            "description": "把一条收件箱条目标记为已读。",
            "inputSchema": {
                "type": "object",
                "properties": {"id": {"type": "string", "description": "收件箱编号"}},
                "required": ["id"]
            }
        },
        {
            "name": "teamai_inbox_read_all",
            "description": "把当前成员的全部（或指定类型的）收件箱条目标记为已读，返回标记数量。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "kind": {"type": "string", "description": "只标记这些通知类型，如 overdue/assigned/mentioned；可逗号分隔多个"}
                }
            }
        },
        {
            "name": "teamai_inbox_unread",
            "description": "把一条自己的收件箱通知重新标记为未读。",
            "inputSchema": {
                "type": "object",
                "properties": {"id": {"type": "string", "description": "收件箱编号"}},
                "required": ["id"]
            }
        },
        {
            "name": "teamai_inbox_delete",
            "description": "删除（归档）一条自己的收件箱通知。",
            "inputSchema": {
                "type": "object",
                "properties": {"id": {"type": "string", "description": "收件箱编号"}},
                "required": ["id"]
            }
        },
        {
            "name": "teamai_inbox_clear_read",
            "description": "清理当前成员所有已读的收件箱通知，返回删除数量。",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "teamai_run_logs",
            "description": "看某个任务最近一次或指定运行的日志：工具调用、命令输出、报错。排查卡住时用。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": {"type": "string"},
                    "run": {"type": "string", "description": "可选运行编号（teamai_issue_get 的 runs[].run）；不传时查看最近一次运行"},
                    "limit": {"type": "integer", "description": "最多几条，默认 80"},
                    "kind": {"type": "string", "description": "可选日志类型过滤（逗号多选）：text/thought/tool/permission/usage/system/error"}
                },
                "required": ["key"]
            }
        },
        {
            "name": "teamai_run_cancel",
            "description": "取消任务当前正在运行的运行（没有活跃运行时报错）。",
            "inputSchema": {
                "type": "object",
                "properties": {"key": {"type": "string"}},
                "required": ["key"]
            }
        },
        {
            "name": "teamai_run_retry",
            "description": "手动重试任务最近一次失败或已取消的运行（超时的运行不会自动重试，可用这个显式重来）。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": {"type": "string"},
                    "run": {"type": "string", "description": "可选运行编号；不传时重试最近一次失败或已取消的运行"}
                },
                "required": ["key"]
            }
        },
        {
            "name": "teamai_usage_by_agent",
            "description": "按智能体看累计用量：token 数、输入/输出与成本。",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "teamai_usage_by_issue",
            "description": "按任务看累计用量，按 token 总量从高到低。",
            "inputSchema": {
                "type": "object",
                "properties": {"limit": {"type": "integer", "description": "最多几条，默认 10"}}
            }
        },
        {
            "name": "teamai_member_list",
            "description": "列出工作区成员（人类与智能体）及其角色、邮箱。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "role": {"type": "string", "description": "可选角色过滤：owner/admin/member/viewer/all"},
                    "kind": {"type": "string", "description": "可选类型过滤：human/agent/all"}
                }
            }
        },
        {
            "name": "teamai_member_create",
            "description": "直接添加一个人类成员到工作区。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": {"type": "string"},
                    "email": {"type": "string"},
                    "role": {"type": "string", "description": "owner/admin/member/viewer，默认 member"}
                },
                "required": ["name"]
            }
        },
        {
            "name": "teamai_member_update",
            "description": "修改人类成员名字/邮箱/角色；email 传 null 或空串可清空。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "member": {"type": "string", "description": "成员名字或编号"},
                    "name": {"type": "string"},
                    "email": {"type": ["string", "null"]},
                    "role": {"type": "string", "description": "owner/admin/member/viewer"}
                },
                "required": ["member"]
            }
        },
        {
            "name": "teamai_member_delete",
            "description": "移除人类成员（不能删除自己或最后一个 owner）。",
            "inputSchema": {
                "type": "object",
                "properties": {"member": {"type": "string"}},
                "required": ["member"]
            }
        },
        {
            "name": "teamai_invitation_list",
            "description": "列出成员邀请（邮箱、角色、状态）。",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "teamai_invitation_create",
            "description": "发一条成员邀请。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "email": {"type": "string"},
                    "role": {"type": "string", "description": "owner/admin/member/viewer，默认 member"}
                },
                "required": ["email"]
            }
        },
        {
            "name": "teamai_invitation_accept",
            "description": "接受待处理邀请并创建成员。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": {"type": "string", "description": "邀请编号"},
                    "name": {"type": "string", "description": "新成员名字"}
                },
                "required": ["id", "name"]
            }
        },
        {
            "name": "teamai_invitation_revoke",
            "description": "撤销一条待接受的邀请。",
            "inputSchema": {
                "type": "object",
                "properties": {"id": {"type": "string", "description": "邀请编号"}},
                "required": ["id"]
            }
        },
        {
            "name": "teamai_member_agent_access_list",
            "description": "查看成员可运行的智能体访问范围；未配置时按角色兜底可运行所有智能体。",
            "inputSchema": {
                "type": "object",
                "properties": {"member": {"type": "string", "description": "成员名字或编号"}},
                "required": ["member"]
            }
        },
        {
            "name": "teamai_member_agent_access_set",
            "description": "允许成员运行某个智能体（配置后成员只能运行白名单里的智能体）。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "member": {"type": "string"},
                    "agent": {"type": "string"}
                },
                "required": ["member", "agent"]
            }
        },
        {
            "name": "teamai_member_agent_access_remove",
            "description": "移除成员的某个可运行智能体授权。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "member": {"type": "string"},
                    "agent": {"type": "string"}
                },
                "required": ["member", "agent"]
            }
        },
        {
            "name": "teamai_member_token_list",
            "description": "列出人类成员的个人访问令牌元数据（不含哈希与明文）。",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "teamai_member_token_create",
            "description": "为人类成员签发个人访问令牌；明文只返回这一次。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "member": {"type": "string", "description": "成员名字或编号"},
                    "name": {"type": "string", "description": "令牌说明，默认 MCP 令牌"}
                },
                "required": ["member"]
            }
        },
        {
            "name": "teamai_member_token_remove",
            "description": "撤销一个成员访问令牌。",
            "inputSchema": {
                "type": "object",
                "properties": {"id": {"type": "string"}},
                "required": ["id"]
            }
        },
        {
            "name": "teamai_autopilot_fires",
            "description": "查看 Autopilot 最近的触发历史（成功/失败、生成任务、详情）。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "autopilot": {"type": "string", "description": "Autopilot 编号或名字"},
                    "limit": {"type": "integer", "description": "最多返回条数，默认 20"}
                },
                "required": ["autopilot"]
            }
        },
        {
            "name": "teamai_autopilot_list",
            "description": "列出工作区全部 Autopilot（触发方式、cron、启用状态、下次/上次运行）。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "enabled": {"type": "boolean", "description": "可选启用状态过滤：true 只看启用，false 只看停用"},
                    "trigger": {"type": "string", "description": "可选触发方式过滤：manual/cron/webhook/all"}
                }
            }
        },
        {
            "name": "teamai_autopilot_create",
            "description": "新建 Autopilot：cron 定时、webhook 触发或手动触发。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": {"type": "string"},
                    "prompt": {"type": "string"},
                    "cron": {"type": "string", "description": "5 段 cron，如 0 9 * * *"},
                    "webhook": {"type": "boolean"},
                    "trigger": {"type": "string", "description": "manual/cron/webhook，可选"},
                    "project": {"type": "string", "description": "项目短码/名字，可选"},
                    "agent": {"type": "string", "description": "派给哪个智能体，可选"},
                    "squad": {"type": "string", "description": "挂给哪个小队，可选"},
                    "enabled": {"type": "boolean"},
                    "webhook_secret": {"type": "string", "description": "留空自动生成"}
                },
                "required": ["name", "prompt"]
            }
        },
        {
            "name": "teamai_autopilot_update",
            "description": "修改 Autopilot 的名字、提示词、触发方式、项目/智能体/小队、启用状态；传 null 清除可选字段。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "autopilot": {"type": "string", "description": "Autopilot 编号或名字"},
                    "name": {"type": "string"},
                    "prompt": {"type": "string"},
                    "cron": {"type": ["string", "null"]},
                    "trigger": {"type": "string"},
                    "webhook": {"type": "boolean"},
                    "project": {"type": ["string", "null"]},
                    "agent": {"type": ["string", "null"]},
                    "squad": {"type": ["string", "null"]},
                    "enabled": {"type": "boolean"},
                    "webhook_secret": {"type": "string"}
                },
                "required": ["autopilot"]
            }
        },
        {
            "name": "teamai_autopilot_delete",
            "description": "删除一个 Autopilot。",
            "inputSchema": {
                "type": "object",
                "properties": {"autopilot": {"type": "string"}},
                "required": ["autopilot"]
            }
        },
        {
            "name": "teamai_autopilot_fire",
            "description": "立刻触发一次 Autopilot，创建任务并派发。",
            "inputSchema": {
                "type": "object",
                "properties": {"autopilot": {"type": "string"}},
                "required": ["autopilot"]
            }
        },
        {
            "name": "teamai_autopilot_rotate_secret",
            "description": "为 webhook 触发的 Autopilot 轮换 webhook 密钥，返回新密钥。",
            "inputSchema": {
                "type": "object",
                "properties": {"autopilot": {"type": "string", "description": "Autopilot 编号或名字"}},
                "required": ["autopilot"]
            }
        },
        {
            "name": "teamai_workspace_info",
            "description": "查看当前工作区信息、成员/状态列/智能体数量与累计用量。",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "teamai_workspace_update",
            "description": "修改工作区名字或短名（至少给一个）；不传 workspace 时修改当前工作区。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace": {"type": "string", "description": "slug 或编号，可选"},
                    "name": {"type": "string"},
                    "slug": {"type": "string"}
                }
            }
        },
        {
            "name": "teamai_workspace_list",
            "description": "列出数据库内的全部工作区并标记当前工作区。",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "teamai_workspace_create",
            "description": "新建一个独立工作区；switch=true 时立即切换过去。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": {"type": "string"},
                    "slug": {"type": "string", "description": "短名，可选"},
                    "switch": {"type": "boolean", "description": "创建后是否切换（默认 false）"}
                },
                "required": ["name"]
            }
        },
        {
            "name": "teamai_workspace_delete",
            "description": "删除一个非当前工作区（至少保留一个）；当前工作区需先切换。",
            "inputSchema": {
                "type": "object",
                "properties": {"workspace": {"type": "string", "description": "slug 或编号"}},
                "required": ["workspace"]
            }
        },
        {
            "name": "teamai_workspace_switch",
            "description": "切换 MCP 进程当前使用的工作区（slug 或编号）。",
            "inputSchema": {
                "type": "object",
                "properties": {"workspace": {"type": "string"}},
                "required": ["workspace"]
            }
        },
        {
            "name": "teamai_chat_thread_list",
            "description": "列出工作区的聊天会话（标题、参与人、消息数、最近活跃）。",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "teamai_chat_thread_create",
            "description": "新建聊天会话：给 agent 时创建仅自己可见的 1:1 私聊（标题可省略，消息会直接触发智能体回复）；否则创建共享聊天会话。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "title": {"type": "string", "description": "会话标题（私聊可省略）"},
                    "agent": {"type": "string", "description": "可选：私聊智能体编号或名字"}
                }
            }
        },
        {
            "name": "teamai_chat_thread_rename",
            "description": "修改聊天会话标题。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "thread": {"type": "string", "description": "会话编号"},
                    "title": {"type": "string"}
                },
                "required": ["thread", "title"]
            }
        },
        {
            "name": "teamai_chat_thread_delete",
            "description": "删除聊天会话及其消息。",
            "inputSchema": {
                "type": "object",
                "properties": {"thread": {"type": "string", "description": "会话编号"}},
                "required": ["thread"]
            }
        },
        {
            "name": "teamai_chat_message_list",
            "description": "读取会话里的聊天消息（按时间正序）。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "thread": {"type": "string", "description": "会话编号"},
                    "limit": {"type": "integer", "description": "最多返回条数，默认 200"}
                },
                "required": ["thread"]
            }
        },
        {
            "name": "teamai_chat_send",
            "description": "向聊天会话发消息；共享会话里 @成员 会进对方收件箱；1:1 私聊会自动触发智能体回复。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "thread": {"type": "string", "description": "会话编号"},
                    "body": {"type": "string", "description": "消息正文"}
                },
                "required": ["thread", "body"]
            }
        },
        {
            "name": "teamai_chat_dispatch",
            "description": "把一条聊天消息变成任务并派给智能体；不填 agent 时取第一个智能体。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "thread": {"type": "string", "description": "会话编号"},
                    "message": {"type": "string", "description": "消息编号"},
                    "agent": {"type": "string", "description": "智能体编号或名字，可选"}
                },
                "required": ["thread", "message"]
            }
        },
        {
            "name": "teamai_chat_stop",
            "description": "停止 1:1 私聊当前正在进行的智能体回复。",
            "inputSchema": {
                "type": "object",
                "properties": {"thread": {"type": "string", "description": "私聊会话编号"}},
                "required": ["thread"]
            }
        },
        {
            "name": "teamai_search",
            "description": "全局搜索：任务标题/正文、项目文档、聊天消息。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": {"type": "string", "description": "搜索关键词"},
                    "kind": {"type": "string", "description": "可选结果类型过滤：issues/docs/chat/comments/projects/agents/skills（可逗号分隔）"},
                    "limit": {"type": "integer", "description": "每类最多返回条数，默认 20，上限 100"}
                },
                "required": ["query"]
            }
        },
        {
            "name": "teamai_events",
            "description": "查询工作区最近审计事件；传 issue 时只看该任务的事件流。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "limit": {"type": "integer", "description": "默认 30"},
                    "issue": {"type": "string", "description": "任务 KEY，可选"},
                    "kind": {"type": "string", "description": "按事件类型过滤，如 issue_created / comment_added / run_finished；可逗号分隔多个"}
                }
            }
        },
        {
            "name": "teamai_integration_list",
            "description": "列出已配置的代码托管集成（名称、类型、地址、启用状态）。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "enabled": {"type": "boolean", "description": "可选启用状态过滤：true 只看启用，false 只看停用"},
                    "kind": {"type": "string", "description": "可选类型过滤：github/gitlab/gitea/forgejo/all"}
                }
            }
        },
        {
            "name": "teamai_integration_create",
            "description": "新建代码托管集成；config 只放非敏感参数（JSON 对象）。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": {"type": "string"},
                    "kind": {"type": "string", "description": "github/gitlab/gitea/forgejo"},
                    "base_url": {"type": "string"},
                    "config": {"type": "object"},
                    "enabled": {"type": "boolean"}
                },
                "required": ["name"]
            }
        },
        {
            "name": "teamai_integration_update",
            "description": "修改集成名字/类型/地址/config/启用状态；base_url 传 null 清空。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "integration": {"type": "string", "description": "编号或名字"},
                    "name": {"type": "string"},
                    "kind": {"type": "string"},
                    "base_url": {"type": ["string", "null"]},
                    "config": {"type": "object"},
                    "enabled": {"type": "boolean"}
                },
                "required": ["integration"]
            }
        },
        {
            "name": "teamai_integration_delete",
            "description": "删除一个代码托管集成。",
            "inputSchema": {
                "type": "object",
                "properties": {"integration": {"type": "string"}},
                "required": ["integration"]
            }
        },
        {
            "name": "teamai_channel_list",
            "description": "列出已配置的聊天渠道。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "enabled": {"type": "boolean", "description": "可选启用状态过滤：true 只看启用，false 只看停用"},
                    "kind": {"type": "string", "description": "可选类型过滤：slack/feishu/dingtalk/wecom/telegram/wechat/webhook/all"}
                }
            }
        },
        {
            "name": "teamai_channel_create",
            "description": "新建聊天渠道（room 为群/频道标识，config 为 JSON 对象）。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": {"type": "string"},
                    "kind": {"type": "string", "description": "slack/feishu/dingtalk/wecom/telegram/wechat"},
                    "room": {"type": "string"},
                    "config": {"type": "object"},
                    "enabled": {"type": "boolean"}
                },
                "required": ["name"]
            }
        },
        {
            "name": "teamai_channel_update",
            "description": "修改渠道名字/类型/room/config/启用状态；room 传 null 清空。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "channel": {"type": "string", "description": "编号或名字"},
                    "name": {"type": "string"},
                    "kind": {"type": "string"},
                    "room": {"type": ["string", "null"]},
                    "config": {"type": "object"},
                    "enabled": {"type": "boolean"}
                },
                "required": ["channel"]
            }
        },
        {
            "name": "teamai_channel_delete",
            "description": "删除一个聊天渠道。",
            "inputSchema": {
                "type": "object",
                "properties": {"channel": {"type": "string"}},
                "required": ["channel"]
            }
        },
        {
            "name": "teamai_channel_notify",
            "description": "向渠道推送文本：Webhook/Slack/飞书/钉钉/企微用 room 存 http(s):// Webhook 地址；Webhook 的 config.secret 作为 X-Teamai-Secret 头，飞书/钉钉的 config.secret 用于平台加签；Telegram 用 room 存 chat_id、config.token 存 Bot Token，config.api_base 可覆盖 API 地址。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "channel": {"type": "string", "description": "渠道编号或名字"},
                    "text": {"type": "string"}
                },
                "required": ["channel", "text"]
            }
        },
        {
            "name": "teamai_issue_pr_list",
            "description": "列出某个任务关联的 PR 回链。",
            "inputSchema": {
                "type": "object",
                "properties": {"key": {"type": "string", "description": "任务编号，如 MAIN-1"}},
                "required": ["key"]
            }
        },
        {
            "name": "teamai_issue_pr_add",
            "description": "把外部 PR 关联到任务，供人在任务详情里看到交付状态。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": {"type": "string"},
                    "provider": {"type": "string", "description": "如 github / gitlab"},
                    "number": {"type": "integer"},
                    "url": {"type": "string"},
                    "integration": {"type": "string", "description": "集成名称或 id，可选"},
                    "head": {"type": "string"},
                    "base": {"type": "string"},
                    "status": {"type": "string", "description": "draft/open/merged/closed，默认 open"}
                },
                "required": ["key", "provider", "number", "url"]
            }
        },
        {
            "name": "teamai_issue_pr_status",
            "description": "更新任务关联 PR 的状态。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": {"type": "string"},
                    "pr_id": {"type": "string", "description": "先用 teamai_issue_pr_list 查"},
                    "status": {"type": "string", "description": "draft/open/merged/closed"}
                },
                "required": ["key", "pr_id", "status"]
            }
        },
        {
            "name": "teamai_issue_pr_remove",
            "description": "解除任务与某个 PR 的关联回链。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": {"type": "string"},
                    "pr_id": {"type": "string", "description": "先用 teamai_issue_pr_list 查"}
                },
                "required": ["key", "pr_id"]
            }
        },
        {
            "name": "teamai_issue_relation_list",
            "description": "列出任务关联关系：阻塞、被阻塞、相关、重复。",
            "inputSchema": {
                "type": "object",
                "properties": {"key": {"type": "string"}},
                "required": ["key"]
            }
        },
        {
            "name": "teamai_issue_relation_add",
            "description": "给任务建立关系（如 blocks 表示阻塞另一个任务）。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": {"type": "string"},
                    "to": {"type": "string", "description": "目标任务 KEY"},
                    "kind": {"type": "string", "description": "blocks/blocked_by/relates/duplicates，默认 relates"}
                },
                "required": ["key", "to"]
            }
        },
        {
            "name": "teamai_issue_relation_remove",
            "description": "移除任务关系。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": {"type": "string"},
                    "to": {"type": "string"},
                    "kind": {"type": "string", "description": "blocks/blocked_by/relates/duplicates，默认 relates"}
                },
                "required": ["key", "to"]
            }
        },
        {
            "name": "teamai_issue_blockers",
            "description": "看任务当前被哪些未完成任务阻塞。",
            "inputSchema": {
                "type": "object",
                "properties": {"key": {"type": "string"}},
                "required": ["key"]
            }
        },
        {
            "name": "teamai_issue_label_add",
            "description": "给任务加标签（按标签名字或编号）。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": {"type": "string"},
                    "label": {"type": "string", "description": "标签名字或编号"}
                },
                "required": ["key", "label"]
            }
        },
        {
            "name": "teamai_issue_label_remove",
            "description": "移除任务上的标签。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": {"type": "string"},
                    "label": {"type": "string", "description": "标签名字或编号"}
                },
                "required": ["key", "label"]
            }
        },
        {
            "name": "teamai_label_list",
            "description": "列出工作区全部标签。",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "teamai_label_create",
            "description": "新建标签（名字 + 颜色，默认 #8b8f96）。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": {"type": "string"},
                    "color": {"type": "string"}
                },
                "required": ["name"]
            }
        },
        {
            "name": "teamai_label_update",
            "description": "修改标签名字或颜色。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "label": {"type": "string", "description": "标签编号或名字"},
                    "name": {"type": "string"},
                    "color": {"type": "string"}
                },
                "required": ["label"]
            }
        },
        {
            "name": "teamai_label_delete",
            "description": "删除一个标签。",
            "inputSchema": {
                "type": "object",
                "properties": {"label": {"type": "string"}},
                "required": ["label"]
            }
        },
        {
            "name": "teamai_property_list",
            "description": "列出工作区任务自定义属性定义（11 种类型、选项与归档状态）。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "include_archived": {"type": "boolean", "description": "是否包含已归档属性，默认 false"}
                }
            }
        },
        {
            "name": "teamai_property_get",
            "description": "查看一个自定义属性定义：类型、说明、选项配置和归档状态。",
            "inputSchema": {
                "type": "object",
                "properties": {"property": {"type": "string", "description": "属性编号或名字"}},
                "required": ["property"]
            }
        },
        {
            "name": "teamai_property_create",
            "description": "新建自定义属性。类型支持 text/number/select/multi_select/date/checkbox/url/actor/multi_actor/multi_text/multi_url；单选与多选必须提供选项。每个工作区最多 20 个启用属性。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": {"type": "string", "description": "属性名，最多 32 字，不能与内置字段重名"},
                    "type": {"type": "string", "description": "text/number/select/multi_select/date/checkbox/url/actor/multi_actor/multi_text/multi_url"},
                    "description": {"type": "string", "description": "属性说明，可选"},
                    "icon": {"type": "string", "description": "图标标识，可选"},
                    "options": {
                        "type": "array",
                        "description": "单选/多选的选项列表",
                        "items": {
                            "anyOf": [
                                {"type": "string"},
                                {
                                    "type": "object",
                                    "properties": {
                                        "id": {"type": "string"},
                                        "name": {"type": "string"},
                                        "color": {"type": "string", "description": "颜色 #RGB 或 #RRGGBB"}
                                    },
                                    "required": ["name"]
                                }
                            ]
                        }
                    },
                    "config": {"type": "object", "description": "完整配置对象（options 数组）；也可用 options"}
                },
                "required": ["name", "type"]
            }
        },
        {
            "name": "teamai_property_update",
            "description": "修改自定义属性定义：名字、说明、图标、选项配置或归档状态。类型不可修改；仍被任务使用的选项不能移除。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "property": {"type": "string", "description": "属性编号或名字"},
                    "name": {"type": "string", "description": "新名字"},
                    "description": {"type": "string"},
                    "icon": {"type": "string"},
                    "options": {"type": "array", "description": "替换选项列表（按名字保留原选项编号）", "items": {"type": ["string", "object"]}},
                    "config": {"type": "object", "description": "替换完整配置对象"},
                    "archived": {"type": "boolean", "description": "归档或取消归档"}
                },
                "required": ["property"]
            }
        },
        {
            "name": "teamai_property_archive",
            "description": "归档一个自定义属性；已有任务值保留，归档后不能再写入新值。",
            "inputSchema": {
                "type": "object",
                "properties": {"property": {"type": "string", "description": "属性编号或名字"}},
                "required": ["property"]
            }
        },
        {
            "name": "teamai_property_unarchive",
            "description": "取消归档一个自定义属性（仍受每个工作区 20 个启用属性上限约束）。",
            "inputSchema": {
                "type": "object",
                "properties": {"property": {"type": "string", "description": "属性编号或名字"}},
                "required": ["property"]
            }
        },
        {
            "name": "teamai_issue_property_list",
            "description": "查看一个任务已设置的自定义属性值；选项和成员会同时返回可读名称与原始值。",
            "inputSchema": {
                "type": "object",
                "properties": {"key": {"type": "string", "description": "任务 KEY，如 MAIN-1"}},
                "required": ["key"]
            }
        },
        {
            "name": "teamai_issue_property_set",
            "description": "设置任务的自定义属性值。选项和成员可用名字；数字/复选框可用 JSON 数字/布尔值，多值类型可用数组或逗号分隔字符串。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": {"type": "string", "description": "任务 KEY，如 MAIN-1"},
                    "property": {"type": "string", "description": "属性编号或名字"},
                    "value": {"description": "属性值：字符串、数字、布尔、数组或 JSON 字符串；日期 YYYY-MM-DD"}
                },
                "required": ["key", "property", "value"]
            }
        },
        {
            "name": "teamai_issue_property_unset",
            "description": "清除任务的一个自定义属性值。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": {"type": "string", "description": "任务 KEY，如 MAIN-1"},
                    "property": {"type": "string", "description": "属性编号或名字"}
                },
                "required": ["key", "property"]
            }
        },
        {
            "name": "teamai_skill_list",
            "description": "列出工作区技能（正文、标签、启用状态、版本）。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "source": {"type": "string", "description": "可选来源过滤：local/repo/all"},
                    "enabled": {"type": "boolean", "description": "可选启用状态过滤：true 只看启用，false 只看停用"}
                }
            }
        },
        {
            "name": "teamai_skill_create",
            "description": "新建技能；正文会拼进启用状态的 Agent 提示词。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": {"type": "string"},
                    "body": {"type": "string"},
                    "description": {"type": "string"},
                    "tags": {"type": "array", "items": {"type": "string"}},
                    "enabled": {"type": "boolean"}
                },
                "required": ["name", "body"]
            }
        },
        {
            "name": "teamai_skill_update",
            "description": "修改技能名字/正文/说明/标签/启用状态。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "skill": {"type": "string", "description": "技能编号或名字"},
                    "name": {"type": "string"},
                    "body": {"type": "string"},
                    "description": {"type": "string"},
                    "tags": {"type": "array", "items": {"type": "string"}},
                    "enabled": {"type": "boolean"}
                },
                "required": ["skill"]
            }
        },
        {
            "name": "teamai_skill_delete",
            "description": "删除一个技能。",
            "inputSchema": {
                "type": "object",
                "properties": {"skill": {"type": "string"}},
                "required": ["skill"]
            }
        },
        {
            "name": "teamai_skill_sync",
            "description": "从服务端仓库的 `.teamai/skills/*.md` 导入/更新/清理技能；不覆盖同名本地技能。",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "teamai_issue_set_parent",
            "description": "设置或清除任务的父任务；传 null / none 清除，不能成环。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": {"type": "string"},
                    "parent": {"type": ["string", "null"], "description": "父任务 KEY，或 null / none"}
                },
                "required": ["key"]
            }
        },
        {
            "name": "teamai_issue_subtasks",
            "description": "列出任务下的直接子任务。",
            "inputSchema": {
                "type": "object",
                "properties": {"key": {"type": "string"}},
                "required": ["key"]
            }
        },
        {
            "name": "teamai_usage",
            "description": "工作区累计用量：token 与花费。",
            "inputSchema": {"type": "object", "properties": {}}
        }
    ])
}

/// 从 stdin 读、往 stdout 写，直到对端关掉管道。
pub fn serve_stdio(server: &McpServer) -> std::io::Result<()> {
    let stdin = std::io::stdin();
    let mut input = stdin.lock();
    let stdout = std::io::stdout();
    let mut output = stdout.lock();
    let mut line = String::new();

    loop {
        line.clear();
        let read = input.read_line(&mut line)?;
        if read == 0 {
            break;
        }
        let text = line.trim();
        if text.is_empty() {
            continue;
        }

        let msg: Value = match serde_json::from_str(text) {
            Ok(v) => v,
            Err(e) => {
                let resp = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": code::PARSE, "message": format!("JSON 解析失败：{e}") },
                });
                writeln!(output, "{resp}")?;
                output.flush()?;
                continue;
            }
        };

        if let Some(resp) = server.handle(&msg) {
            writeln!(output, "{resp}")?;
            output.flush()?;
        }
    }
    Ok(())
}
