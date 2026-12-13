//! teamai 的 MCP 服务端。
//!
//! 目的只有一个：让正在干活的 agent（mcode、codex、cursor……）能直接读写这个
//! 工作台——查任务、建任务、评论、派活——不用人再切到终端敲 CLI。
//!
//! 传输用 MCP 的 stdio 约定：一行一条 JSON-RPC 消息。协议实现是手写的，
//! 只依赖 `serde_json`：MCP 在这条链路上要的东西很少，引一个 SDK 反而更难对齐版本。

use serde_json::{json, Value};
use std::io::{BufRead, Write};
use std::sync::Arc;
use teamai_core::issue::IssuePriority;
use teamai_core::workflow::StateCategory;
use teamai_service::{NewIssue, Team};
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
            "teamai_issue_get" => self.issue_get(args),
            "teamai_issue_create" => self.issue_create(args),
            "teamai_issue_move" => self.issue_move(args),
            "teamai_issue_comment" => self.issue_comment(args),
            "teamai_issue_dispatch" => self.issue_dispatch(args),
            "teamai_issue_review" => self.issue_review(args),
            "teamai_agent_list" => self.agent_list(),
            "teamai_project_list" => self.project_list(),
            "teamai_inbox_list" => self.inbox_list(args),
            "teamai_run_logs" => self.run_logs(args),
            "teamai_usage" => self.usage(),
            other => Err(format!("没有这个工具：{other}（先调 tools/list 看清单）")),
        }
    }

    // ------------------------------------------------------------ 读

    fn issue_list(&self, args: &Value) -> Result<Value, String> {
        let mut filter = IssueFilter {
            limit: Some(
                args.get("limit")
                    .and_then(Value::as_u64)
                    .unwrap_or(50) as usize,
            ),
            ..Default::default()
        };
        if let Some(text) = args.get("search").and_then(Value::as_str) {
            filter.search = Some(text.to_string());
        }
        if args.get("open_only").and_then(Value::as_bool) == Some(true) {
            filter.open_only = true;
        }
        if let Some(want) = args.get("state").and_then(Value::as_str) {
            let state = self.resolve_state(want)?;
            filter.state_ids = vec![state.id];
        }

        let issues = self.team.issues(&filter).map_err(|e| e.to_string())?;
        let states = self.team.states().map_err(|e| e.to_string())?;
        let projects = self.team.projects().map_err(|e| e.to_string())?;
        let members = self.team.members().map_err(|e| e.to_string())?;

        let rows: Vec<Value> = issues
            .iter()
            .map(|i| {
                let key = i
                    .project_id
                    .and_then(|p| projects.iter().find(|x| x.id == p))
                    .map(|p| p.issue_key(i.number))
                    .unwrap_or_else(|| format!("#{}", i.number));
                json!({
                    "key": key,
                    "title": i.title,
                    "state": states.iter().find(|s| s.id == i.state_id).map(|s| s.name.clone()),
                    "category": states.iter().find(|s| s.id == i.state_id).map(|s| enum_name(s.category)),
                    "priority": i.priority.label(),
                    "assignee": i.assignee
                        .and_then(|m| members.iter().find(|x| x.id == m))
                        .map(|m| m.name.clone()),
                })
            })
            .collect();
        Ok(json!({ "count": rows.len(), "issues": rows }))
    }

    fn issue_get(&self, args: &Value) -> Result<Value, String> {
        let issue = self.find_issue(args)?;
        let states = self.team.states().map_err(|e| e.to_string())?;
        let projects = self.team.projects().map_err(|e| e.to_string())?;
        let members = self.team.members().map_err(|e| e.to_string())?;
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
                    "author": c.author.and_then(|a| members.iter().find(|m| m.id == a))
                        .map(|m| m.name.clone()),
                    "body": c.body,
                    "at": c.created_at,
                })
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
            "assignee": issue.assignee
                .and_then(|m| members.iter().find(|x| x.id == m))
                .map(|m| m.name.clone()),
            "comments": comments,
            "runs": runs,
        }))
    }

    fn run_logs(&self, args: &Value) -> Result<Value, String> {
        let issue = self.find_issue(args)?;
        let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(80) as usize;
        let Some(run) = self
            .team
            .runs(issue.id, 1)
            .map_err(|e| e.to_string())?
            .into_iter()
            .next()
        else {
            return Ok(json!({ "run": null, "logs": [], "note": "这个任务还没跑过" }));
        };
        let logs: Vec<Value> = self
            .team
            .run_logs(run.id, 0, limit)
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

    fn agent_list(&self) -> Result<Value, String> {
        let agents = self.team.agents().map_err(|e| e.to_string())?;
        let rows: Vec<Value> = agents
            .iter()
            .map(|a| {
                json!({
                    "name": a.name,
                    "provider": a.provider,
                    "status": a.status.label(),
                    "max_concurrency": a.max_concurrency,
                })
            })
            .collect();
        Ok(json!({ "count": rows.len(), "agents": rows }))
    }

    fn project_list(&self) -> Result<Value, String> {
        let projects = self.team.projects().map_err(|e| e.to_string())?;
        let rows: Vec<Value> = projects
            .iter()
            .map(|p| json!({ "name": p.name, "key": p.key }))
            .collect();
        Ok(json!({ "count": rows.len(), "projects": rows }))
    }

    fn inbox_list(&self, args: &Value) -> Result<Value, String> {
        let unread_only = args.get("unread_only").and_then(Value::as_bool) == Some(true);
        let items = self
            .team
            .inbox(unread_only, 50)
            .map_err(|e| e.to_string())?;
        let rows: Vec<Value> = items
            .iter()
            .map(|i| {
                json!({
                    "kind": i.kind.label(),
                    "title": i.title,
                    "unread": i.is_unread(),
                })
            })
            .collect();
        Ok(json!({ "count": rows.len(), "items": rows }))
    }

    fn usage(&self) -> Result<Value, String> {
        let usage = self.team.usage_total().map_err(|e| e.to_string())?;
        Ok(json!({
            "total_tokens": usage.total_tokens(),
            "context": usage.context_label(),
            "cost_usd": usage.cost_usd(),
        }))
    }

    // ------------------------------------------------------------ 写

    fn issue_create(&self, args: &Value) -> Result<Value, String> {
        let title = args
            .get("title")
            .and_then(Value::as_str)
            .ok_or("必须给 title")?;
        let mut new = NewIssue::new(title);
        if let Some(body) = args.get("body").and_then(Value::as_str) {
            new.body = body.to_string();
        }
        if let Some(p) = args.get("priority").and_then(Value::as_str) {
            new.priority = parse_priority(p)?;
        }
        if let Some(project) = args.get("project").and_then(Value::as_str) {
            let projects = self.team.projects().map_err(|e| e.to_string())?;
            let found = projects
                .iter()
                .find(|p| p.key.eq_ignore_ascii_case(project) || p.name == project)
                .ok_or_else(|| format!("找不到项目 {project}"))?;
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

        let issue = self.team.create_issue(new).map_err(|e| e.to_string())?;
        let key = self.key_of(issue.project_id, issue.number);
        Ok(json!({ "created": key, "title": issue.title }))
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

    fn issue_comment(&self, args: &Value) -> Result<Value, String> {
        let issue = self.find_issue(args)?;
        let body = args
            .get("body")
            .and_then(Value::as_str)
            .ok_or("必须给 body")?;
        let comment = self.team
            .comment(issue.id, body)
            .map_err(|e| e.to_string())?;
        let team = Arc::clone(&self.team);
        let relayed = self
            .rt
            .block_on(async move { team.relay_mentions(issue.id, &comment) })
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "commented": self.key_of(issue.project_id, issue.number),
            "relayed_to": relayed,
        }))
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

    // ------------------------------------------------------------ 小工具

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

fn parse_category(text: &str) -> Option<StateCategory> {
    let t = text.trim().to_ascii_lowercase();
    Some(match t.as_str() {
        "backlog" | "待办" => StateCategory::Backlog,
        "todo" | "queue" | "排队" | "待做" => StateCategory::Todo,
        "in_progress" | "inprogress" | "doing" | "执行中" | "进行中" => {
            StateCategory::InProgress
        }
        "in_review" | "review" | "待评审" | "审核中" => StateCategory::InReview,
        "done" | "已完成" | "完成" => StateCategory::Done,
        "cancelled" | "canceled" | "已取消" => StateCategory::Cancelled,
        _ => return None,
    })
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

/// 工具清单。描述写给人（其实也写给模型）看：什么时候该用。
fn tool_list() -> Value {
    json!([
        {
            "name": "teamai_issue_list",
            "description": "列出这个工作台里的任务。想知道有哪些活、某列堆了什么、按关键词找任务时用。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "state": {"type": "string", "description": "只看某一列：backlog/todo/in_progress/in_review/done/cancelled，或直接写列名（如「待评审」）"},
                    "search": {"type": "string", "description": "按标题/正文关键词过滤"},
                    "open_only": {"type": "boolean", "description": "只看没关闭的任务"},
                    "limit": {"type": "integer", "description": "最多返回多少条，默认 50"}
                }
            }
        },
        {
            "name": "teamai_issue_get",
            "description": "看一个任务的完整信息：正文、状态、负责人、评论、最近几次运行。动手之前先看它。",
            "inputSchema": {
                "type": "object",
                "properties": {"key": {"type": "string", "description": "任务编号，如 MAIN-1"}},
                "required": ["key"]
            }
        },
        {
            "name": "teamai_issue_create",
            "description": "新建任务。会把活记到看板上，不会自动派给谁。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "title": {"type": "string", "description": "一句话说清要做什么"},
                    "body": {"type": "string", "description": "背景、验收标准"},
                    "priority": {"type": "string", "description": "urgent/high/medium/low/none"},
                    "project": {"type": "string", "description": "项目短码，不填就用默认项目"}
                },
                "required": ["title"]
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
            "name": "teamai_issue_comment",
            "description": "在任务下留一条评论。写 @智能体名字 会让它立刻接手这条任务（评论即协议），并带上这条评论作为交接上下文；@普通人 只进收件箱。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": {"type": "string"},
                    "body": {"type": "string"}
                },
                "required": ["key", "body"]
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
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "teamai_project_list",
            "description": "列出项目及其短码。建任务时如果不知道短码，先看这里。",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "teamai_inbox_list",
            "description": "看收件箱：谁在等你拍板、哪些运行结束了。",
            "inputSchema": {
                "type": "object",
                "properties": {"unread_only": {"type": "boolean"}}
            }
        },
        {
            "name": "teamai_run_logs",
            "description": "看某个任务最近一次运行的日志：工具调用、命令输出、报错。排查卡住时用。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": {"type": "string"},
                    "limit": {"type": "integer", "description": "最多几条，默认 80"}
                },
                "required": ["key"]
            }
        },
        {
            "name": "teamai_usage",
            "description": "累计用量：token 与花费。",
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
