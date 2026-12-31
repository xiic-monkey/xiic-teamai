//! MCP 协议层测试：不看进程，直接喂 JSON-RPC 消息。

use serde_json::{json, Value};
use std::sync::Arc;
use std::sync::OnceLock;
use teamai_mcp::McpServer;
use teamai_service::{NewIssue, Team, TeamConfig};

fn register_chat_provider() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        let script = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../teamai-acp/tests/fixtures/fake_chat_agent.py"
        );
        // SAFETY: 只设置一个测试专用的 provider 名，值为固定脚本路径。
        unsafe {
            std::env::set_var("TEAMAI_PROVIDER_MCPCHATFAKE", format!("python3 '{script}'"));
        }
    });
}

fn fixture(name: &str) -> (Arc<Team>, McpServer) {
    let dir = std::env::temp_dir().join(format!(
        "teamai-mcp-{name}-{}-{}",
        std::process::id(),
        teamai_core::time::now_ms()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let team = Team::bootstrap(
        dir.join("t.db"),
        TeamConfig {
            repo: dir.clone(),
            worktree_root: dir.join("worktrees"),
            ..Default::default()
        },
    )
    .unwrap();
    // runtime 必须活得比 server 久：派活的后台任务挂在它上面
    let rt = Box::leak(Box::new(tokio::runtime::Runtime::new().unwrap()));
    let server = McpServer::new(Arc::clone(&team), rt.handle().clone());
    (team, server)
}

fn call(server: &McpServer, tool: &str, args: Value) -> Value {
    let resp = server
        .handle(&json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": { "name": tool, "arguments": args }
        }))
        .expect("工具调用必须有响应");
    resp["result"].clone()
}

fn text_of(result: &Value) -> String {
    result["content"][0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

#[test]
fn initialize_声明工具能力与协议版本() {
    let (_team, server) = fixture("init");
    let resp = server
        .handle(&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}))
        .unwrap();
    assert_eq!(resp["result"]["protocolVersion"], "2024-11-05");
    assert_eq!(resp["result"]["serverInfo"]["name"], "teamai");
    assert!(
        resp["result"]["capabilities"]["tools"].is_object(),
        "要声明 tools 能力，否则客户端不会来调"
    );
}

#[test]
fn 通知不该有响应() {
    let (_team, server) = fixture("notify");
    // 没有 id 的是通知：回了就是协议违规
    assert!(
        server
            .handle(&json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
            .is_none()
    );
}

#[test]
fn 未知方法回_method_not_found() {
    let (_team, server) = fixture("unknown");
    let resp = server
        .handle(&json!({"jsonrpc":"2.0","id":3,"method":"nope/nope"}))
        .unwrap();
    assert_eq!(resp["error"]["code"], -32601);
    assert!(resp["error"]["message"].as_str().unwrap().contains("nope/nope"));
}

#[test]
fn 工具清单覆盖读写与排障() {
    let (_team, server) = fixture("list");
    let resp = server
        .handle(&json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}))
        .unwrap();
    let tools = resp["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    for want in [
        "teamai_issue_list",
        "teamai_issue_get",
        "teamai_issue_create",
        "teamai_issue_clone",
        "teamai_issue_move",
        "teamai_issue_comment",
        "teamai_issue_attachments",
        "teamai_issue_deliverables",
        "teamai_attachment_upload",
        "teamai_attachment_delete",
        "teamai_issue_dispatch",
        "teamai_issue_review",
        "teamai_squad_create",
        "teamai_squad_update",
        "teamai_squad_add_member",
        "teamai_squad_remove_member",
        "teamai_issue_assign_squad",
        "teamai_project_doc_list",
        "teamai_project_doc_create",
        "teamai_project_doc_update",
        "teamai_project_doc_history",
        "teamai_project_doc_restore",
        "teamai_project_doc_comments",
        "teamai_project_doc_comment_add",
        "teamai_project_doc_comment_update",
        "teamai_project_doc_comment_delete",
        "teamai_project_doc_comment_resolve",
        "teamai_project_doc_delete",
        "teamai_project_doc_sync",
        "teamai_run_logs",
        "teamai_usage_by_agent",
        "teamai_usage_by_issue",
        "teamai_member_list",
        "teamai_member_create",
        "teamai_integration_list",
        "teamai_channel_list",
        "teamai_issue_pr_list",
        "teamai_issue_pr_add",
        "teamai_issue_pr_status",
        "teamai_issue_relation_list",
        "teamai_issue_relation_add",
        "teamai_issue_relation_remove",
        "teamai_issue_blockers",
        "teamai_issue_label_add",
        "teamai_issue_label_remove",
        "teamai_issue_set_parent",
        "teamai_issue_subtasks",
        "teamai_project_access_list",
        "teamai_project_access_set",
        "teamai_project_access_remove",
        "teamai_member_agent_access_list",
        "teamai_member_agent_access_set",
        "teamai_member_agent_access_remove",
        "teamai_autopilot_fires",
        "teamai_member_token_list",
        "teamai_member_token_create",
        "teamai_member_token_remove",
        "teamai_workspace_info",
        "teamai_workspace_update",
        "teamai_workspace_list",
        "teamai_workspace_switch",
        "teamai_workspace_create",
        "teamai_workspace_delete",
        "teamai_chat_thread_list",
        "teamai_chat_thread_create",
        "teamai_chat_thread_rename",
        "teamai_chat_thread_delete",
        "teamai_chat_message_list",
        "teamai_chat_send",
        "teamai_chat_dispatch",
        "teamai_chat_stop",
        "teamai_search",
        "teamai_events",
        "teamai_autopilot_list",
        "teamai_autopilot_create",
        "teamai_autopilot_update",
        "teamai_autopilot_delete",
        "teamai_autopilot_fire",
        "teamai_autopilot_rotate_secret",
        "teamai_project_create",
        "teamai_project_update",
        "teamai_project_delete",
        "teamai_state_create",
        "teamai_state_delete",
        "teamai_project_workflow_get",
        "teamai_project_workflow_set",
        "teamai_project_workflow_reset",
        "teamai_agent_create",
        "teamai_agent_update",
        "teamai_agent_delete",
        "teamai_provider_list",
        "teamai_provider_models",
        "teamai_member_update",
        "teamai_member_delete",
        "teamai_invitation_list",
        "teamai_invitation_create",
        "teamai_invitation_accept",
        "teamai_invitation_revoke",
        "teamai_integration_create",
        "teamai_integration_update",
        "teamai_integration_delete",
        "teamai_channel_create",
        "teamai_channel_update",
        "teamai_channel_delete",
        "teamai_label_list",
        "teamai_label_create",
        "teamai_label_update",
        "teamai_label_delete",
        "teamai_property_list",
        "teamai_property_get",
        "teamai_property_create",
        "teamai_property_update",
        "teamai_property_archive",
        "teamai_property_unarchive",
        "teamai_issue_property_list",
        "teamai_issue_property_set",
        "teamai_issue_property_unset",
        "teamai_skill_list",
        "teamai_skill_create",
        "teamai_skill_update",
        "teamai_skill_delete",
        "teamai_skill_sync",
        "teamai_issue_update",
        "teamai_issue_batch_update",
        "teamai_issue_batch_undo",
        "teamai_issue_batch_list",
        "teamai_issue_subscribe",
        "teamai_issue_unsubscribe",
        "teamai_issue_subscribers",
        "teamai_channel_notify",
        "teamai_issue_delete",
        "teamai_inbox_read",
        "teamai_inbox_read_all",
        "teamai_inbox_unread",
        "teamai_inbox_delete",
        "teamai_inbox_clear_read",
        "teamai_issue_pr_remove",
        "teamai_run_cancel",
        "teamai_run_retry",
        "teamai_comment_delete",
        "teamai_comment_update",
        "teamai_runtime_list",
        "teamai_runtime_detect",
        "teamai_issue_assign",
        "teamai_issue_set_project",
    ] {
        assert!(names.contains(&want), "缺少工具 {want}，实际 {names:?}");
    }
    // 每个工具都要有 schema，否则客户端不知道传什么
    for t in tools {
        assert_eq!(t["inputSchema"]["type"], "object", "{:?}", t["name"]);
    }
}

#[test]
fn 建任务真的落库() {
    let (team, server) = fixture("create");
    let result = call(
        &server,
        "teamai_issue_create",
        json!({"title": "来自 MCP", "body": "工具建的", "priority": "high"}),
    );
    assert_eq!(result["isError"], false, "{}", text_of(&result));
    assert!(text_of(&result).contains("MAIN-1"));

    let issues = team.issues(&Default::default()).unwrap();
    let created = issues
        .iter()
        .find(|i| i.title == "来自 MCP")
        .expect("任务应当真的落库");
    assert_eq!(created.priority.label(), "高");
}

#[test]
fn 改列名走状态机_非法目标说清原因() {
    let (team, server) = fixture("move");
    // 用工具建，保证和真实调用同一条路（会挂默认项目，才有 MAIN-1 这种 key）
    let created = call(&server, "teamai_issue_create", json!({"title": "拖一下"}));
    assert_eq!(created["isError"], false, "{}", text_of(&created));
    let issue = team
        .issues(&Default::default())
        .unwrap()
        .into_iter()
        .find(|i| i.title == "拖一下")
        .unwrap();

    // 中文列名也要认
    let result = call(
        &server,
        "teamai_issue_move",
        json!({"key": "MAIN-1", "to": "执行中"}),
    );
    assert_eq!(result["isError"], false, "{}", text_of(&result));
    assert_eq!(
        team.issue(issue.id).unwrap().state_id,
        team.state_of_category(teamai_core::workflow::StateCategory::InProgress)
            .unwrap()
    );

    // 不存在的列：错误信息要列出可用列名，别让人猜
    let bad = call(
        &server,
        "teamai_issue_move",
        json!({"key": "MAIN-1", "to": "玄学列"}),
    );
    assert_eq!(bad["isError"], true);
    let msg = text_of(&bad);
    assert!(msg.contains("玄学列"), "{msg}");
    assert!(msg.contains("待办") || msg.contains("排队"), "要给出可选列：{msg}");
}

#[test]
fn 小队能列出且建任务挂小队默认归队长() {
    let (team, server) = fixture("squad");
    let me = team.me();
    let mut squad = teamai_core::org::Squad::new(team.workspace().id, "后端组");
    squad.description = "管服务端".into();
    squad.leader_id = Some(me.id);
    let squad_id = squad.id;
    team.create_squad(squad).unwrap();

    let listed = call(&server, "teamai_squad_list", json!({}));
    assert_eq!(listed["isError"], false, "{}", text_of(&listed));
    let body: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(body["squads"][0]["name"], "后端组");
    assert_eq!(body["squads"][0]["leader"], me.name);

    let created = call(
        &server,
        "teamai_issue_create",
        json!({"title": "挂小队", "squad": "后端组"}),
    );
    assert_eq!(created["isError"], false, "{}", text_of(&created));
    let parsed: Value = serde_json::from_str(&text_of(&created)).unwrap();
    assert_eq!(parsed["squad"], "后端组");
    assert_eq!(parsed["assignee"], me.name);
    let issue = team
        .issues(&Default::default())
        .unwrap()
        .into_iter()
        .find(|i| i.title == "挂小队")
        .expect("任务应当真的落库");
    assert_eq!(issue.squad_id, Some(squad_id));
    assert_eq!(issue.assignee, Some(me.id));

    // 按小队过滤列表、详情带小队名
    let filtered = call(&server, "teamai_issue_list", json!({"squad": "后端组"}));
    let listed: Value = serde_json::from_str(&text_of(&filtered)).unwrap();
    assert_eq!(listed["count"], 1);
    assert_eq!(listed["issues"][0]["squad"], "后端组");
    let detail = call(&server, "teamai_issue_get", json!({"key": "MAIN-1"}));
    let detail: Value = serde_json::from_str(&text_of(&detail)).unwrap();
    assert_eq!(detail["squad"]["name"], "后端组");
    assert_eq!(detail["squad"]["leader"], me.name);

    // 不认识的小队给出可读错误
    let bad = call(
        &server,
        "teamai_issue_create",
        json!({"title": "错小队", "squad": "不存在"}),
    );
    assert_eq!(bad["isError"], true);
    assert!(text_of(&bad).contains("后端组"), "要列出可选小队：{}", text_of(&bad));
}

#[test]
fn 小队写工具_建改加成员与任务改挂() {
    let (team, server) = fixture("squad_write");
    let me = team.me();
    let agent = team
        .create_agent(teamai_core::agent::Agent::new(team.workspace().id, "小码", "mcode"))
        .unwrap();

    // 建小队：队长自动算成员
    let created = call(
        &server,
        "teamai_squad_create",
        json!({"name": "前端组", "description": "管页面", "leader": me.name}),
    );
    assert_eq!(created["isError"], false, "{}", text_of(&created));
    let parsed: Value = serde_json::from_str(&text_of(&created)).unwrap();
    assert_eq!(parsed["name"], "前端组");
    assert_eq!(parsed["leader"], me.name);
    assert_eq!(parsed["members"], json!([me.name]));

    // 重名被拒
    let dup = call(&server, "teamai_squad_create", json!({"name": "前端组"}));
    assert_eq!(dup["isError"], true);
    assert!(text_of(&dup).contains("占用"), "{}", text_of(&dup));

    // 加智能体成员
    let added = call(
        &server,
        "teamai_squad_add_member",
        json!({"squad": "前端组", "member": "小码"}),
    );
    assert_eq!(added["isError"], false, "{}", text_of(&added));
    let parsed: Value = serde_json::from_str(&text_of(&added)).unwrap();
    assert!(
        parsed["members"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m == "小码（智能体）"),
        "{parsed}"
    );
    let squad = team.squads().unwrap().into_iter().find(|s| s.name == "前端组").unwrap();
    assert!(team.squad_members(squad.id).unwrap().contains(&agent_member_id(&team, agent.id)));

    // 改名 + 清空队长：旧队长退出成员
    let updated = call(
        &server,
        "teamai_squad_update",
        json!({"squad": "前端组", "name": "前端小组", "leader": ""}),
    );
    assert_eq!(updated["isError"], false, "{}", text_of(&updated));
    let parsed: Value = serde_json::from_str(&text_of(&updated)).unwrap();
    assert_eq!(parsed["name"], "前端小组");
    assert_eq!(parsed["leader"], Value::Null);
    assert!(!parsed["members"].as_array().unwrap().iter().any(|m| m == me.name.as_str()), "{parsed}");

    // 把智能体设为队长，再移除成员：队长一并清空
    let led = call(
        &server,
        "teamai_squad_update",
        json!({"squad": "前端小组", "leader": "小码"}),
    );
    assert_eq!(led["isError"], false, "{}", text_of(&led));
    let removed = call(
        &server,
        "teamai_squad_remove_member",
        json!({"squad": "前端小组", "member": "小码"}),
    );
    assert_eq!(removed["isError"], false, "{}", text_of(&removed));
    let parsed: Value = serde_json::from_str(&text_of(&removed)).unwrap();
    assert_eq!(parsed["leader"], Value::Null);
    assert!(parsed["note"].as_str().unwrap_or("").contains("队长已一并清空"), "{parsed}");

    // 任务改挂小队：没负责人默认归队长；传空字符串移出
    let issue = call(&server, "teamai_issue_create", json!({"title": "改挂我"}));
    assert_eq!(issue["isError"], false, "{}", text_of(&issue));

    // 建一个运维组（队长是人）再改挂
    let created = call(
        &server,
        "teamai_squad_create",
        json!({"name": "运维组", "leader": me.name}),
    );
    assert_eq!(created["isError"], false, "{}", text_of(&created));
    let assigned = call(
        &server,
        "teamai_issue_assign_squad",
        json!({"key": "MAIN-1", "squad": "运维组"}),
    );
    assert_eq!(assigned["isError"], false, "{}", text_of(&assigned));
    let parsed: Value = serde_json::from_str(&text_of(&assigned)).unwrap();
    assert_eq!(parsed["squad"], "运维组");
    assert_eq!(parsed["assignee"], me.name);
    assert_eq!(parsed["dispatched"], false);

    let cleared = call(
        &server,
        "teamai_issue_assign_squad",
        json!({"key": "MAIN-1", "squad": ""}),
    );
    assert_eq!(cleared["isError"], false, "{}", text_of(&cleared));
    let parsed: Value = serde_json::from_str(&text_of(&cleared)).unwrap();
    assert_eq!(parsed["squad"], Value::Null);
    let stored = team.issues(&Default::default()).unwrap().into_iter().find(|i| i.title == "改挂我").unwrap();
    assert_eq!(stored.squad_id, None);
}

fn agent_member_id(team: &Arc<Team>, agent_id: teamai_core::ids::AgentId) -> teamai_core::ids::MemberId {
    team.members()
        .unwrap()
        .into_iter()
        .find(|m| m.agent_id == Some(agent_id))
        .expect("智能体应当有对应成员")
        .id
}

#[test]
fn 找不到任务时给可读错误() {
    let (_team, server) = fixture("missing");
    let result = call(&server, "teamai_issue_get", json!({"key": "MAIN-999"}));
    assert_eq!(result["isError"], true);
    assert!(text_of(&result).contains("MAIN-999"));
}

#[test]
fn 项目文档工具能增删改查() {
    let (_team, server) = fixture("project-docs");
    let created = call(
        &server,
        "teamai_project_doc_create",
        json!({"project": "MAIN", "title": "架构说明", "body": "前端只读 SQLite"}),
    );
    assert_eq!(created["isError"], false, "{}", text_of(&created));
    let created: Value = serde_json::from_str(&text_of(&created)).unwrap();
    let id = created["id"].as_str().unwrap().to_string();
    assert_eq!(created["title"], "架构说明");

    let listed = call(
        &server,
        "teamai_project_doc_list",
        json!({"project": "MAIN"}),
    );
    assert_eq!(listed["isError"], false, "{}", text_of(&listed));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 1);
    assert_eq!(listed["docs"][0]["title"], "架构说明");

    let updated = call(
        &server,
        "teamai_project_doc_update",
        json!({"id": id, "body": "更新后的正文"}),
    );
    assert_eq!(updated["isError"], false, "{}", text_of(&updated));
    let listed: Value = serde_json::from_str(&text_of(&call(
        &server,
        "teamai_project_doc_list",
        json!({"project": "MAIN"}),
    )))
    .unwrap();
    assert_eq!(listed["docs"][0]["body"], "更新后的正文");

    let deleted = call(
        &server,
        "teamai_project_doc_delete",
        json!({"id": id}),
    );
    assert_eq!(deleted["isError"], false, "{}", text_of(&deleted));
    let listed: Value = serde_json::from_str(&text_of(&call(
        &server,
        "teamai_project_doc_list",
        json!({"project": "MAIN"}),
    )))
    .unwrap();
    assert_eq!(listed["count"], 0);
}

#[test]
fn 文档协同工具支持版本历史回滚与讨论() {
    let (_team, server) = fixture("doc-collab");
    let created = call(
        &server,
        "teamai_project_doc_create",
        json!({"project": "MAIN", "title": "发布规范", "body": "v1 正文"}),
    );
    assert_eq!(created["isError"], false, "{}", text_of(&created));
    let created: Value = serde_json::from_str(&text_of(&created)).unwrap();
    let id = created["id"].as_str().unwrap().to_string();
    assert_eq!(created["revision"], 1);

    let updated = call(
        &server,
        "teamai_project_doc_update",
        json!({"id": id, "body": "v2 正文", "base_revision": 1, "message": "补充步骤"}),
    );
    assert_eq!(updated["isError"], false, "{}", text_of(&updated));
    let updated: Value = serde_json::from_str(&text_of(&updated)).unwrap();
    assert_eq!(updated["revision"], 2);
    let stale = call(
        &server,
        "teamai_project_doc_update",
        json!({"id": id, "body": "基于旧版本", "base_revision": 1}),
    );
    assert_eq!(stale["isError"], true, "旧版本保存应触发冲突");
    assert!(text_of(&stale).contains("文档已更新"), "{}", text_of(&stale));

    let history = call(&server, "teamai_project_doc_history", json!({"id": id}));
    assert_eq!(history["isError"], false, "{}", text_of(&history));
    let history: Value = serde_json::from_str(&text_of(&history)).unwrap();
    assert_eq!(history["count"], 2);
    assert_eq!(history["current_revision"], 2);
    assert_eq!(history["revisions"][0]["note"], "补充步骤");

    let restored = call(
        &server,
        "teamai_project_doc_restore",
        json!({"id": id, "revision": 1}),
    );
    assert_eq!(restored["isError"], false, "{}", text_of(&restored));
    let restored: Value = serde_json::from_str(&text_of(&restored)).unwrap();
    assert_eq!(restored["revision"], 3);
    assert_eq!(restored["restored_from"], 1);

    let root = call(
        &server,
        "teamai_project_doc_comment_add",
        json!({"id": id, "body": "请确认发布前是否跑全量测试", "quote": "先跑测试"}),
    );
    assert_eq!(root["isError"], false, "{}", text_of(&root));
    let root: Value = serde_json::from_str(&text_of(&root)).unwrap();
    let root_id = root["id"].as_str().unwrap().to_string();
    let reply = call(
        &server,
        "teamai_project_doc_comment_add",
        json!({"id": id, "body": "需要全量测试", "parent_id": root_id}),
    );
    assert_eq!(reply["isError"], false, "{}", text_of(&reply));
    let reply: Value = serde_json::from_str(&text_of(&reply)).unwrap();
    let reply_id = reply["id"].as_str().unwrap().to_string();
    assert_eq!(reply["parent_id"], root_id);

    let comments = call(&server, "teamai_project_doc_comments", json!({"id": id}));
    let comments: Value = serde_json::from_str(&text_of(&comments)).unwrap();
    assert_eq!(comments["count"], 2);
    assert_eq!(comments["comments"][0]["quote"], "先跑测试");

    let resolved = call(
        &server,
        "teamai_project_doc_comment_resolve",
        json!({"id": id, "comment_id": root_id, "resolved": true}),
    );
    assert_eq!(resolved["isError"], false, "{}", text_of(&resolved));
    assert_eq!(
        serde_json::from_str::<Value>(&text_of(&resolved)).unwrap()["resolved"],
        true
    );
    let blocked = call(
        &server,
        "teamai_project_doc_comment_add",
        json!({"id": id, "body": "还能回复吗", "parent_id": root_id}),
    );
    assert_eq!(blocked["isError"], true, "已解决的讨论应拒绝新回复");

    let edited = call(
        &server,
        "teamai_project_doc_comment_update",
        json!({"comment_id": reply_id, "body": "需要全量测试与回归"}),
    );
    assert_eq!(edited["isError"], false, "{}", text_of(&edited));
    let deleted = call(
        &server,
        "teamai_project_doc_comment_delete",
        json!({"id": id, "comment_id": root_id}),
    );
    assert_eq!(deleted["isError"], false, "{}", text_of(&deleted));
    let comments = call(&server, "teamai_project_doc_comments", json!({"id": id}));
    let comments: Value = serde_json::from_str(&text_of(&comments)).unwrap();
    assert_eq!(comments["count"], 0);
    let _ = reply_id;
}

#[test]
fn 批量编辑工具支持更新撤销与列表() {
    let (team, server) = fixture("issue-batches");
    team.create_issue(NewIssue::new("批量甲")).unwrap();
    team.create_issue(NewIssue::new("批量乙")).unwrap();
    let label = team.create_label("热点", "#ff0000").unwrap();

    let updated = call(
        &server,
        "teamai_issue_batch_update",
        json!({
            "keys": ["#1", "#2"],
            "state": "done",
            "priority": "high",
            "assignee": "我",
            "stage": 2,
            "add_labels": ["热点"]
        }),
    );
    assert_eq!(updated["isError"], false, "{}", text_of(&updated));
    let batch: Value = serde_json::from_str(&text_of(&updated)).unwrap();
    assert_eq!(batch["issue_count"], 2);
    assert!(batch["id"].as_str().unwrap().starts_with("bat_"));
    assert!(batch["undone_at"].is_null());

    for key in ["#1", "#2"] {
        let detail = call(&server, "teamai_issue_get", json!({"key": key}));
        let detail: Value = serde_json::from_str(&text_of(&detail)).unwrap();
        assert_eq!(detail["category"], "done");
        assert_eq!(detail["priority"], "高");
        assert_eq!(detail["stage"], 2);
        assert_eq!(detail["assignee"], "我");
        assert_eq!(detail["labels"], json!([label.name.clone()]));
    }

    let undone = call(&server, "teamai_issue_batch_undo", json!({}));
    assert_eq!(undone["isError"], false, "{}", text_of(&undone));
    let undone: Value = serde_json::from_str(&text_of(&undone)).unwrap();
    assert_eq!(undone["id"], batch["id"]);
    assert!(undone["undone_at"].is_number());

    let detail = call(&server, "teamai_issue_get", json!({"key": "#1"}));
    let detail: Value = serde_json::from_str(&text_of(&detail)).unwrap();
    assert_eq!(detail["priority"], "无");
    assert!(detail["stage"].is_null());
    assert!(detail["assignee"].is_null());
    assert_eq!(detail["labels"], json!([]));

    let listed = call(&server, "teamai_issue_batch_list", json!({"limit": 5}));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 1);
    assert_eq!(listed["batches"][0]["id"], batch["id"]);
    assert!(listed["batches"][0]["undone_at"].is_number());

    let again = call(&server, "teamai_issue_batch_undo", json!({}));
    assert_eq!(again["isError"], true);
}

#[test]
fn 订阅工具与收件箱未读删除清理工具() {
    let (team, server) = fixture("subscriptions");
    let alice = team
        .create_member(
            "alice",
            Some("mcp-alice@example.com".into()),
            teamai_core::org::Role::Member,
    )
    .unwrap();
    let issue = team.create_issue(NewIssue::new("订阅工具测试")).unwrap();
    team.subscribe_issue(&alice, issue.id).unwrap();

    let state = call(&server, "teamai_issue_subscribers", json!({"key": "#1"}));
    assert_eq!(state["isError"], false, "{}", text_of(&state));
    let state: Value = serde_json::from_str(&text_of(&state)).unwrap();
    assert_eq!(state["subscribed"], true, "创建者应自动订阅");
    assert_eq!(state["subscriber_count"], 2);
    assert_eq!(state["subscribers"][0], team.me().name);
    assert_eq!(state["subscribers"][1], alice.name);

    let state = call(&server, "teamai_issue_unsubscribe", json!({"key": "#1"}));
    assert_eq!(state["isError"], false, "{}", text_of(&state));
    let state: Value = serde_json::from_str(&text_of(&state)).unwrap();
    assert_eq!(state["subscribed"], false);
    assert_eq!(state["subscriber_count"], 1);

    let state = call(&server, "teamai_issue_subscribe", json!({"key": "#1"}));
    assert_eq!(state["isError"], false, "{}", text_of(&state));
    let state: Value = serde_json::from_str(&text_of(&state)).unwrap();
    assert_eq!(state["subscribed"], true);
    assert_eq!(state["subscriber_count"], 2);
    let names: Vec<&str> = state["subscribers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|name| name.as_str().unwrap())
        .collect();
    assert!(names.contains(&team.me().name.as_str()));
    assert!(names.contains(&alice.name.as_str()));

    // 直接给当前成员塞两条收件箱，验证未读、删除与清理已读。
    let owner = team.me();
    let first = teamai_core::collab::InboxItem::new(
        team.workspace().id,
        owner.id,
        teamai_core::collab::InboxKind::Subscribed,
        "订阅任务有更新",
    );
    let second = teamai_core::collab::InboxItem::new(
        team.workspace().id,
        owner.id,
        teamai_core::collab::InboxKind::Mentioned,
        "有人提到了你",
    );
    team.store().insert_inbox(&first).unwrap();
    team.store().insert_inbox(&second).unwrap();

    let listed = call(&server, "teamai_inbox_list", json!({"kind": "subscribed"}));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 1);
    assert_eq!(listed["items"][0]["id"], first.id.to_string());

    let read = call(&server, "teamai_inbox_read", json!({"id": first.id.to_string()}));
    assert_eq!(read["isError"], false);
    let unread = call(
        &server,
        "teamai_inbox_unread",
        json!({"id": first.id.to_string()}),
    );
    assert_eq!(unread["isError"], false, "{}", text_of(&unread));
    let listed = call(&server, "teamai_inbox_list", json!({"kind": "subscribed"}));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["unread_count"], 1);

    let read = call(&server, "teamai_inbox_read", json!({"id": first.id.to_string()}));
    assert_eq!(read["isError"], false);
    let cleared = call(&server, "teamai_inbox_clear_read", json!({}));
    assert_eq!(cleared["isError"], false, "{}", text_of(&cleared));
    let cleared: Value = serde_json::from_str(&text_of(&cleared)).unwrap();
    assert_eq!(cleared["removed"], 1);

    let deleted = call(
        &server,
        "teamai_inbox_delete",
        json!({"id": second.id.to_string()}),
    );
    assert_eq!(deleted["isError"], false, "{}", text_of(&deleted));
    let deleted: Value = serde_json::from_str(&text_of(&deleted)).unwrap();
    assert_eq!(deleted["deleted"], true);
    let listed = call(&server, "teamai_inbox_list", json!({}));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 0);

    // 只是确认订阅查询未受收件箱操作影响。
    let again = call(&server, "teamai_issue_subscribers", json!({"key": "#1"}));
    let again: Value = serde_json::from_str(&text_of(&again)).unwrap();
    assert_eq!(again["subscribed"], true);
}

#[test]
fn 成员集成pr与用量工具() {
    let (team, server) = fixture("extended");

    // 成员
    let created = call(
        &server,
        "teamai_member_create",
        json!({"name": "小王", "email": "wang@example.com", "role": "admin"}),
    );
    assert_eq!(created["isError"], false, "{}", text_of(&created));
    let parsed: Value = serde_json::from_str(&text_of(&created)).unwrap();
    assert_eq!(parsed["role"], "管理员");
    let members = call(&server, "teamai_member_list", json!({}));
    let members: Value = serde_json::from_str(&text_of(&members)).unwrap();
    assert!(
        members["members"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["name"] == "小王" && m["email"] == "wang@example.com")
    );

    // 集成与渠道
    let ws = team.workspace().id;
    team.create_integration(teamai_core::integration::Integration::new(
        ws,
        teamai_core::integration::IntegrationKind::GitHub,
        "GitHub",
    ))
    .unwrap();
    team.create_channel(teamai_core::integration::Channel::new(
        ws,
        teamai_core::integration::ChannelKind::Slack,
        "研发群",
    ))
    .unwrap();
    let integrations: Value =
        serde_json::from_str(&text_of(&call(&server, "teamai_integration_list", json!({}))))
            .unwrap();
    assert_eq!(integrations["count"], 1);
    assert_eq!(integrations["integrations"][0]["name"], "GitHub");
    let channels: Value =
        serde_json::from_str(&text_of(&call(&server, "teamai_channel_list", json!({})))).unwrap();
    assert_eq!(channels["count"], 1);
    assert_eq!(channels["channels"][0]["name"], "研发群");

    // PR 回链
    let issue = call(&server, "teamai_issue_create", json!({"title": "带 PR 的任务"}));
    assert_eq!(issue["isError"], false, "{}", text_of(&issue));
    let added = call(
        &server,
        "teamai_issue_pr_add",
        json!({
            "key": "MAIN-1",
            "provider": "github",
            "number": 12,
            "url": "https://github.com/a/b/pull/12",
            "head": "feat",
            "base": "main"
        }),
    );
    assert_eq!(added["isError"], false, "{}", text_of(&added));
    let added: Value = serde_json::from_str(&text_of(&added)).unwrap();
    let pr_id = added["id"].as_str().unwrap().to_string();
    let detail = call(&server, "teamai_issue_get", json!({"key": "MAIN-1"}));
    let detail: Value = serde_json::from_str(&text_of(&detail)).unwrap();
    assert_eq!(detail["pull_requests"][0]["provider"], "github");
    assert_eq!(detail["pull_requests"][0]["number"], 12);
    assert_eq!(detail["pull_requests"][0]["url"], "https://github.com/a/b/pull/12");
    let listed = call(&server, "teamai_issue_pr_list", json!({"key": "MAIN-1"}));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 1);
    assert_eq!(listed["pull_requests"][0]["number"], 12);
    let updated = call(
        &server,
        "teamai_issue_pr_status",
        json!({"key": "MAIN-1", "pr_id": pr_id, "status": "merged"}),
    );
    assert_eq!(updated["isError"], false, "{}", text_of(&updated));
    let updated: Value = serde_json::from_str(&text_of(&updated)).unwrap();
    assert_eq!(updated["status"], "已合并");

    // 用量分析工具
    let agents = call(&server, "teamai_usage_by_agent", json!({}));
    assert_eq!(agents["isError"], false, "{}", text_of(&agents));
    let issues = call(&server, "teamai_usage_by_issue", json!({"limit": 5}));
    assert_eq!(issues["isError"], false, "{}", text_of(&issues));
}

#[test]
fn 任务关系与阻塞工具() {
    let (_team, server) = fixture("relations");
    let first = call(&server, "teamai_issue_create", json!({"title": "前置任务"}));
    let second = call(&server, "teamai_issue_create", json!({"title": "被阻塞任务"}));
    assert_eq!(first["isError"], false, "{}", text_of(&first));
    assert_eq!(second["isError"], false, "{}", text_of(&second));

    let added = call(
        &server,
        "teamai_issue_relation_add",
        json!({"key": "MAIN-1", "to": "MAIN-2", "kind": "blocks"}),
    );
    assert_eq!(added["isError"], false, "{}", text_of(&added));
    let added: Value = serde_json::from_str(&text_of(&added)).unwrap();
    assert_eq!(added["kind"], "阻塞");

    let listed = call(
        &server,
        "teamai_issue_relation_list",
        json!({"key": "MAIN-1"}),
    );
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 1);
    assert_eq!(listed["relations"][0]["to_key"], "MAIN-2");

    let blockers = call(&server, "teamai_issue_blockers", json!({"key": "MAIN-2"}));
    let blockers: Value = serde_json::from_str(&text_of(&blockers)).unwrap();
    assert_eq!(blockers["count"], 1);
    assert_eq!(blockers["blockers"][0]["key"], "MAIN-1");

    let child = call(
        &server,
        "teamai_issue_create",
        json!({"title": "被阻塞任务的子任务", "parent": "MAIN-2"}),
    );
    assert_eq!(child["isError"], false, "{}", text_of(&child));
    let detail = call(&server, "teamai_issue_get", json!({"key": "MAIN-2"}));
    assert_eq!(detail["isError"], false, "{}", text_of(&detail));
    let detail: Value = serde_json::from_str(&text_of(&detail)).unwrap();
    assert!(detail["creator"].is_string(), "{detail}");
    assert!(detail["created_at"].is_number(), "{detail}");
    assert!(detail["updated_at"].is_number(), "{detail}");
    assert_eq!(detail["project"]["key"], "MAIN");
    assert_eq!(detail["project"]["vcs"], "none");
    assert!(
        detail["activities"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["summary"] == "创建了任务"),
        "{detail}"
    );
    assert_eq!(detail["subtasks"][0]["title"], "被阻塞任务的子任务");
    assert_eq!(detail["blockers"][0]["key"], "MAIN-1");
    assert!(detail["relations"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["key"] == "MAIN-1" && r["kind"] == "被阻塞"));

    let removed = call(
        &server,
        "teamai_issue_relation_remove",
        json!({"key": "MAIN-1", "to": "MAIN-2", "kind": "blocks"}),
    );
    assert_eq!(removed["isError"], false, "{}", text_of(&removed));
    let blockers = call(&server, "teamai_issue_blockers", json!({"key": "MAIN-2"}));
    let blockers: Value = serde_json::from_str(&text_of(&blockers)).unwrap();
    assert_eq!(blockers["count"], 0);
}

#[test]
fn 任务标签工具() {
    let (team, server) = fixture("issue-label");
    team.create_label("紧急", "#f00").unwrap();
    let created = call(&server, "teamai_issue_create", json!({"title": "要标签"}));
    assert_eq!(created["isError"], false, "{}", text_of(&created));
    let added = call(
        &server,
        "teamai_issue_label_add",
        json!({"key": "MAIN-1", "label": "紧急"}),
    );
    assert_eq!(added["isError"], false, "{}", text_of(&added));
    let added: Value = serde_json::from_str(&text_of(&added)).unwrap();
    assert_eq!(added["labels"], json!(["紧急"]));
    let got = call(&server, "teamai_issue_get", json!({"key": "MAIN-1"}));
    let got: Value = serde_json::from_str(&text_of(&got)).unwrap();
    assert_eq!(got["labels"], json!(["紧急"]));
    let removed = call(
        &server,
        "teamai_issue_label_remove",
        json!({"key": "MAIN-1", "label": "紧急"}),
    );
    let removed: Value = serde_json::from_str(&text_of(&removed)).unwrap();
    assert_eq!(removed["labels"], json!([]));
}

#[test]
fn 父子任务工具() {
    let (_team, server) = fixture("parent");
    for title in ["父任务", "子任务"] {
        let res = call(&server, "teamai_issue_create", json!({"title": title}));
        assert_eq!(res["isError"], false, "{}", text_of(&res));
    }
    let linked = call(
        &server,
        "teamai_issue_set_parent",
        json!({"key": "MAIN-2", "parent": "MAIN-1"}),
    );
    assert_eq!(linked["isError"], false, "{}", text_of(&linked));
    let linked: Value = serde_json::from_str(&text_of(&linked)).unwrap();
    assert_eq!(linked["parent"], "MAIN-1");

    let got = call(&server, "teamai_issue_get", json!({"key": "MAIN-2"}));
    let got: Value = serde_json::from_str(&text_of(&got)).unwrap();
    assert_eq!(got["parent"]["key"], "MAIN-1");
    let subtasks = call(&server, "teamai_issue_subtasks", json!({"key": "MAIN-1"}));
    let subtasks: Value = serde_json::from_str(&text_of(&subtasks)).unwrap();
    assert_eq!(subtasks["count"], 1);
    assert_eq!(subtasks["subtasks"][0]["key"], "MAIN-2");

    let cycle = call(
        &server,
        "teamai_issue_set_parent",
        json!({"key": "MAIN-1", "parent": "MAIN-2"}),
    );
    assert_eq!(cycle["isError"], true, "成环应被拒绝");

    let cleared = call(
        &server,
        "teamai_issue_set_parent",
        json!({"key": "MAIN-2", "parent": null}),
    );
    assert_eq!(cleared["isError"], false, "{}", text_of(&cleared));
    let subtasks = call(&server, "teamai_issue_subtasks", json!({"key": "MAIN-1"}));
    let subtasks: Value = serde_json::from_str(&text_of(&subtasks)).unwrap();
    assert_eq!(subtasks["count"], 0);
}

#[test]
fn 项目访问白名单工具() {
    let (team, server) = fixture("project-access");
    let member = team
        .create_member(
            "小王",
            Some("wang@example.com".into()),
            teamai_core::org::Role::Member,
        )
        .unwrap();
    let empty = call(
        &server,
        "teamai_project_access_list",
        json!({"project": "MAIN"}),
    );
    let empty: Value = serde_json::from_str(&text_of(&empty)).unwrap();
    assert_eq!(empty["count"], 0);

    let set = call(
        &server,
        "teamai_project_access_set",
        json!({"project": "MAIN", "member": "小王", "level": "write"}),
    );
    assert_eq!(set["isError"], false, "{}", text_of(&set));
    let set: Value = serde_json::from_str(&text_of(&set)).unwrap();
    assert_eq!(set["level"], "write");
    assert_eq!(set["level_label"], "可写");

    let listed = call(
        &server,
        "teamai_project_access_list",
        json!({"project": "MAIN"}),
    );
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 1);
    assert_eq!(listed["access"][0]["member_id"], member.id.to_string());

    let removed = call(
        &server,
        "teamai_project_access_remove",
        json!({"project": "MAIN", "member": "小王"}),
    );
    assert_eq!(removed["isError"], false, "{}", text_of(&removed));
    let listed = call(
        &server,
        "teamai_project_access_list",
        json!({"project": "MAIN"}),
    );
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 0);
    let local = call(
        &server,
        "teamai_project_doc_create",
        json!({"project": "MAIN", "title": "本地说明", "body": "只在本地"}),
    );
    assert_eq!(local["isError"], false, "{}", text_of(&local));
    let local_list = call(
        &server,
        "teamai_project_doc_list",
        json!({"project": "MAIN", "source": "local"}),
    );
    let local_list: Value = serde_json::from_str(&text_of(&local_list)).unwrap();
    assert_eq!(local_list["count"], 1);
    assert_eq!(local_list["docs"][0]["title"], "本地说明");
    let repo_list = call(
        &server,
        "teamai_project_doc_list",
        json!({"project": "MAIN", "source": "repo"}),
    );
    let repo_list: Value = serde_json::from_str(&text_of(&repo_list)).unwrap();
    assert_eq!(repo_list["count"], 0);
    let bad = call(
        &server,
        "teamai_project_doc_list",
        json!({"project": "MAIN", "source": "bad"}),
    );
    assert_eq!(bad["isError"], true);
}

#[test]
fn 成员可运行智能体范围工具() {
    let (team, server) = fixture("agent-access");
    let _wang = team
        .create_member(
            "小王",
            Some("wang@example.com".into()),
            teamai_core::org::Role::Member,
        )
        .unwrap();
    team.create_agent(teamai_core::agent::Agent::new(
        team.workspace().id,
        "小码",
        "mcode",
    ))
    .unwrap();
    team.create_agent(teamai_core::agent::Agent::new(
        team.workspace().id,
        "小测",
        "mcode",
    ))
    .unwrap();

    let empty = call(
        &server,
        "teamai_member_agent_access_list",
        json!({"member": "小王"}),
    );
    let empty: Value = serde_json::from_str(&text_of(&empty)).unwrap();
    assert_eq!(empty["configured"], false);
    assert_eq!(empty["count"], 0);

    let set = call(
        &server,
        "teamai_member_agent_access_set",
        json!({"member": "小王", "agent": "小码"}),
    );
    assert_eq!(set["isError"], false, "{}", text_of(&set));
    let listed = call(
        &server,
        "teamai_member_agent_access_list",
        json!({"member": "小王"}),
    );
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["configured"], true);
    assert_eq!(listed["count"], 1);
    assert_eq!(listed["agents"][0]["agent_name"], "小码");

    let removed = call(
        &server,
        "teamai_member_agent_access_remove",
        json!({"member": "小王", "agent": "小码"}),
    );
    assert_eq!(removed["isError"], false, "{}", text_of(&removed));
    let listed = call(
        &server,
        "teamai_member_agent_access_list",
        json!({"member": "小王"}),
    );
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["configured"], false);
}

#[test]
fn 自动驾驶触发历史工具() {
    let (team, server) = fixture("autopilot-fires");
    let auto = teamai_core::automation::Autopilot::new(team.workspace().id, "巡检", "看看构建");
    let auto = team.create_autopilot(auto).unwrap();
    let fired = team.fire_autopilot(auto.id).unwrap();
    assert!(fired.is_some());

    let res = call(
        &server,
        "teamai_autopilot_fires",
        json!({"autopilot": "巡检", "limit": 5}),
    );
    assert_eq!(res["isError"], false, "{}", text_of(&res));
    let res: Value = serde_json::from_str(&text_of(&res)).unwrap();
    assert_eq!(res["count"], 1);
    assert_eq!(res["fires"][0]["ok"], true);
    assert!(res["fires"][0]["issue_id"].is_string());

    let missing = call(
        &server,
        "teamai_autopilot_fires",
        json!({"autopilot": "不存在"}),
    );
    assert_eq!(missing["isError"], true);
}

#[test]
fn 成员访问令牌工具() {
    let (team, server) = fixture("tokens-mcp");
    team.create_member(
        "小王",
        Some("wang@example.com".into()),
        teamai_core::org::Role::Member,
    )
    .unwrap();
    let created = call(
        &server,
        "teamai_member_token_create",
        json!({"member": "小王", "name": "CI"}),
    );
    assert_eq!(created["isError"], false, "{}", text_of(&created));
    let created: Value = serde_json::from_str(&text_of(&created)).unwrap();
    assert!(created["token"].as_str().unwrap().starts_with("tmt_"));
    assert_eq!(created["name"], "CI");
    let id = created["id"].as_str().unwrap().to_string();

    let listed = call(&server, "teamai_member_token_list", json!({}));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 1);
    assert_eq!(listed["tokens"][0]["member_name"], "小王");
    assert!(listed["tokens"][0].get("token").is_none());

    let removed = call(
        &server,
        "teamai_member_token_remove",
        json!({"id": id}),
    );
    assert_eq!(removed["isError"], false, "{}", text_of(&removed));
    let listed = call(&server, "teamai_member_token_list", json!({}));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 0);
}

#[test]
fn 工作区信息与更新工具() {
    let (team, server) = fixture("workspace-tools");
    let info = call(&server, "teamai_workspace_info", json!({}));
    assert_eq!(info["isError"], false, "{}", text_of(&info));
    let info: Value = serde_json::from_str(&text_of(&info)).unwrap();
    assert_eq!(info["slug"], team.workspace().slug);
    assert_eq!(info["me"]["role"], "所有者");

    let updated = call(
        &server,
        "teamai_workspace_update",
        json!({"name": "新团队", "slug": "new-team"}),
    );
    assert_eq!(updated["isError"], false, "{}", text_of(&updated));
    let updated: Value = serde_json::from_str(&text_of(&updated)).unwrap();
    assert_eq!(updated["name"], "新团队");
    assert_eq!(updated["slug"], "new-team");
    assert_eq!(team.workspace().slug, "new-team");
    assert_eq!(team.workspace().name, "新团队");

    let bad = call(&server, "teamai_workspace_update", json!({}));
    assert_eq!(bad["isError"], true);
}

#[test]
fn 工作区列表与切换工具() {
    let (team, server) = fixture("workspace-switch");
    team.create_workspace("二队", Some("team-b")).unwrap();
    let listed = call(&server, "teamai_workspace_list", json!({}));
    assert_eq!(listed["isError"], false, "{}", text_of(&listed));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 2);
    assert!(
        listed["workspaces"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["slug"] == "team-b" && w["current"] == false)
    );

    let switched = call(
        &server,
        "teamai_workspace_switch",
        json!({"workspace": "team-b"}),
    );
    assert_eq!(switched["isError"], false, "{}", text_of(&switched));
    let switched: Value = serde_json::from_str(&text_of(&switched)).unwrap();
    assert_eq!(switched["slug"], "team-b");
    assert_eq!(team.workspace().slug, "team-b");
    assert_eq!(team.me().workspace_id, team.workspace().id);

    let bad = call(
        &server,
        "teamai_workspace_switch",
        json!({"workspace": "nope"}),
    );
    assert_eq!(bad["isError"], true);
}

#[test]
fn 审计事件工具() {
    let (_team, server) = fixture("events");
    let created = call(&server, "teamai_issue_create", json!({"title": "事件任务"}));
    assert_eq!(created["isError"], false, "{}", text_of(&created));

    let all = call(&server, "teamai_events", json!({"limit": 20}));
    assert_eq!(all["isError"], false, "{}", text_of(&all));
    let all: Value = serde_json::from_str(&text_of(&all)).unwrap();
    assert!(all["count"].as_u64().unwrap() >= 1);
    assert!(
        all["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["kind"]["type"] == "issue_created"),
        "{all}"
    );

    let by_issue = call(&server, "teamai_events", json!({"issue": "MAIN-1"}));
    assert_eq!(by_issue["isError"], false, "{}", text_of(&by_issue));
    let by_issue: Value = serde_json::from_str(&text_of(&by_issue)).unwrap();
    assert!(by_issue["count"].as_u64().unwrap() >= 1);
    assert!(
        by_issue["events"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["issue_id"].is_string())
    );

    let created_only = call(
        &server,
        "teamai_events",
        json!({"limit": 20, "kind": "issue_created"}),
    );
    assert_eq!(created_only["isError"], false, "{}", text_of(&created_only));
    let created_only: Value = serde_json::from_str(&text_of(&created_only)).unwrap();
    assert!(created_only["count"].as_u64().unwrap() >= 1);
    assert!(created_only["events"]
        .as_array()
        .unwrap()
        .iter()
        .all(|e| e["kind"]["type"] == "issue_created"));
    let multi_kind = call(
        &server,
        "teamai_events",
        json!({"limit": 20, "kind": "issue_created,comment_added"}),
    );
    assert_eq!(multi_kind["isError"], false, "{}", text_of(&multi_kind));
    let multi_kind: Value = serde_json::from_str(&text_of(&multi_kind)).unwrap();
    assert!(multi_kind["events"]
        .as_array()
        .unwrap()
        .iter()
        .all(|e| {
            let kind = e["kind"]["type"].as_str().unwrap_or("");
            kind == "issue_created" || kind == "comment_added"
        }));
    let empty = call(
        &server,
        "teamai_events",
        json!({"issue": "MAIN-1", "kind": "comment_added"}),
    );
    let empty: Value = serde_json::from_str(&text_of(&empty)).unwrap();
    assert_eq!(empty["count"], 0);
}

#[test]
fn 自动驾驶管理工具() {
    let (team, server) = fixture("autopilot-manage");
    let agent = team
        .create_agent(teamai_core::agent::Agent::new(
            team.workspace().id,
            "小码",
            "mcode",
        ))
        .unwrap();
    let created = call(
        &server,
        "teamai_autopilot_create",
        json!({
            "name": "巡检",
            "prompt": "检查构建",
            "cron": "0 9 * * *",
            "project": "MAIN",
            "agent": "小码"
        }),
    );
    assert_eq!(created["isError"], false, "{}", text_of(&created));
    let created: Value = serde_json::from_str(&text_of(&created)).unwrap();
    assert_eq!(created["trigger"], "定时");
    assert_eq!(created["agent_id"], agent.id.to_string());
    assert!(created["next_run_at"].is_number());

    let listed = call(&server, "teamai_autopilot_list", json!({}));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 1);

    let updated = call(
        &server,
        "teamai_autopilot_update",
        json!({"autopilot": "巡检", "name": "每日巡检", "enabled": false}),
    );
    assert_eq!(updated["isError"], false, "{}", text_of(&updated));
    let updated: Value = serde_json::from_str(&text_of(&updated)).unwrap();
    assert_eq!(updated["name"], "每日巡检");
    assert_eq!(updated["enabled"], false);
    let disabled = call(&server, "teamai_autopilot_list", json!({"enabled": false}));
    let disabled: Value = serde_json::from_str(&text_of(&disabled)).unwrap();
    assert_eq!(disabled["count"], 1);
    let enabled = call(&server, "teamai_autopilot_list", json!({"enabled": true}));
    let enabled: Value = serde_json::from_str(&text_of(&enabled)).unwrap();
    assert_eq!(enabled["count"], 0);
    let cron = call(&server, "teamai_autopilot_list", json!({"trigger": "cron"}));
    let cron: Value = serde_json::from_str(&text_of(&cron)).unwrap();
    assert_eq!(cron["count"], 1);
    let webhook = call(
        &server,
        "teamai_autopilot_list",
        json!({"trigger": "webhook"}),
    );
    let webhook: Value = serde_json::from_str(&text_of(&webhook)).unwrap();
    assert_eq!(webhook["count"], 0);
    let bad = call(&server, "teamai_autopilot_list", json!({"trigger": "bad"}));
    assert_eq!(bad["isError"], true);
    let bad_enabled = call(
        &server,
        "teamai_autopilot_list",
        json!({"enabled": "maybe"}),
    );
    assert_eq!(bad_enabled["isError"], true);

    let disabled_fire = call(
        &server,
        "teamai_autopilot_fire",
        json!({"autopilot": "每日巡检"}),
    );
    assert_eq!(disabled_fire["isError"], true, "停用的 Autopilot 不能触发");

    let enabled = call(
        &server,
        "teamai_autopilot_update",
        json!({"autopilot": "每日巡检", "enabled": true, "project": null, "agent": null}),
    );
    assert_eq!(enabled["isError"], false, "{}", text_of(&enabled));
    let enabled: Value = serde_json::from_str(&text_of(&enabled)).unwrap();
    assert!(enabled["project_id"].is_null());
    assert!(enabled["agent_id"].is_null());

    let fired = call(
        &server,
        "teamai_autopilot_fire",
        json!({"autopilot": "每日巡检"}),
    );
    assert_eq!(fired["isError"], false, "{}", text_of(&fired));
    let fired: Value = serde_json::from_str(&text_of(&fired)).unwrap();
    assert_eq!(fired["issue"]["key"], "#1");

    let cron_rotate = call(
        &server,
        "teamai_autopilot_rotate_secret",
        json!({"autopilot": "每日巡检"}),
    );
    assert_eq!(cron_rotate["isError"], true, "cron 触发没有 webhook 密钥");
    let webhook = call(
        &server,
        "teamai_autopilot_update",
        json!({"autopilot": "每日巡检", "trigger": "webhook"}),
    );
    assert_eq!(webhook["isError"], false, "{}", text_of(&webhook));
    let webhook: Value = serde_json::from_str(&text_of(&webhook)).unwrap();
    let old_secret = webhook["webhook_secret"].as_str().unwrap().to_string();
    let rotated = call(
        &server,
        "teamai_autopilot_rotate_secret",
        json!({"autopilot": "每日巡检"}),
    );
    assert_eq!(rotated["isError"], false, "{}", text_of(&rotated));
    let rotated: Value = serde_json::from_str(&text_of(&rotated)).unwrap();
    assert_ne!(rotated["webhook_secret"].as_str().unwrap(), old_secret);

    let deleted = call(
        &server,
        "teamai_autopilot_delete",
        json!({"autopilot": "每日巡检"}),
    );
    assert_eq!(deleted["isError"], false, "{}", text_of(&deleted));
    let listed = call(&server, "teamai_autopilot_list", json!({}));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 0);
}

#[test]
fn 项目管理工具() {
    let (_team, server) = fixture("project-manage");
    let created = call(
        &server,
        "teamai_project_create",
        json!({
            "name": "后端",
            "key": "API",
            "description": "服务端仓库",
            "repo_url": "https://github.com/acme/api",
            "default_branch": "dev"
        }),
    );
    assert_eq!(created["isError"], false, "{}", text_of(&created));
    let created: Value = serde_json::from_str(&text_of(&created)).unwrap();
    assert_eq!(created["key"], "API");
    assert_eq!(created["vcs"], "GitHub");
    assert_eq!(created["default_branch"], "dev");

    let updated = call(
        &server,
        "teamai_project_update",
        json!({
            "project": "API",
            "description": "新说明",
            "repo_url": "https://gitlab.com/acme/api",
            "default_branch": "release"
        }),
    );
    assert_eq!(updated["isError"], false, "{}", text_of(&updated));
    let updated: Value = serde_json::from_str(&text_of(&updated)).unwrap();
    assert_eq!(updated["vcs"], "GitLab");
    assert_eq!(updated["description"], "新说明");
    assert_eq!(updated["default_branch"], "release");

    let listed = call(&server, "teamai_project_list", json!({}));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert!(listed["projects"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p["key"] == "API"));

    let cleared = call(
        &server,
        "teamai_project_update",
        json!({"project": "API", "repo_url": null}),
    );
    let cleared: Value = serde_json::from_str(&text_of(&cleared)).unwrap();
    assert!(cleared["repo_url"].is_null());
    assert_eq!(cleared["vcs"], "无");

    let deleted = call(
        &server,
        "teamai_project_delete",
        json!({"project": "API"}),
    );
    assert_eq!(deleted["isError"], false, "{}", text_of(&deleted));
    let listed = call(&server, "teamai_project_list", json!({}));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert!(listed["projects"]
        .as_array()
        .unwrap()
        .iter()
        .all(|p| p["key"] != "API"));
}

#[test]
fn 智能体管理工具() {
    let (_team, server) = fixture("agent-manage");
    let created = call(
        &server,
        "teamai_agent_create",
        json!({
            "name": "小码",
            "provider": "mcode",
            "model": "gpt-test",
            "thinking_level": "high",
            "mcp_config": {
                "mcpServers": {
                    "local": {"command": "echo", "args": ["hi"]}
                }
            },
            "system_prompt": "认真检查",
            "max_concurrency": 3
        }),
    );
    assert_eq!(created["isError"], false, "{}", text_of(&created));
    let created: Value = serde_json::from_str(&text_of(&created)).unwrap();
    let id = created["id"].as_str().unwrap().to_string();
    assert_eq!(created["max_concurrency"], 3);
    assert_eq!(created["model"], "gpt-test");
    assert_eq!(created["thinking_level"], "high");
    assert_eq!(
        created["mcp_config"]["mcpServers"]["local"]["command"],
        "echo"
    );
    assert_eq!(created["runtime_id"], Value::Null);

    let listed = call(&server, "teamai_agent_list", json!({}));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 1);
    assert_eq!(listed["agents"][0]["id"], id);

    let updated = call(
        &server,
        "teamai_agent_update",
        json!({
            "agent": "小码",
            "name": "小码改",
            "model": null,
            "thinking_level": null,
            "mcp_config": null,
            "max_concurrency": 5,
            "enabled": false
        }),
    );
    assert_eq!(updated["isError"], false, "{}", text_of(&updated));
    let updated: Value = serde_json::from_str(&text_of(&updated)).unwrap();
    assert_eq!(updated["name"], "小码改");
    assert_eq!(updated["model"], Value::Null);
    assert_eq!(updated["thinking_level"], Value::Null);
    assert_eq!(updated["mcp_config"], Value::Null);
    assert_eq!(updated["max_concurrency"], 5);
    let disabled = call(&server, "teamai_agent_list", json!({"enabled": false}));
    let disabled: Value = serde_json::from_str(&text_of(&disabled)).unwrap();
    assert_eq!(disabled["count"], 1);
    assert_eq!(disabled["agents"][0]["name"], "小码改");
    let enabled = call(&server, "teamai_agent_list", json!({"enabled": true}));
    let enabled: Value = serde_json::from_str(&text_of(&enabled)).unwrap();
    assert_eq!(enabled["count"], 0);
    let bad = call(&server, "teamai_agent_list", json!({"enabled": "maybe"}));
    assert_eq!(bad["isError"], true);
    assert_eq!(updated["disabled"], true);
    let bad_mcp = call(
        &server,
        "teamai_agent_create",
        json!({
            "name": "坏配置",
            "mcp_config": {"mcpServers": {"x": {"transport": "stdio"}}}
        }),
    );
    assert_eq!(bad_mcp["isError"], true, "{}", text_of(&bad_mcp));

    let deleted = call(
        &server,
        "teamai_agent_delete",
        json!({"agent": "小码改"}),
    );
    assert_eq!(deleted["isError"], false, "{}", text_of(&deleted));
    let listed = call(&server, "teamai_agent_list", json!({}));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 0);
}

#[test]
fn 成员列表支持按角色与类型过滤工具() {
    let (team, server) = fixture("member-list-filter");
    team.create_member(
        "过滤访客",
        Some("filter-viewer@example.com".into()),
        teamai_core::org::Role::Viewer,
    )
    .unwrap();
    team.create_agent(teamai_core::agent::Agent::new(
        team.workspace().id,
        "过滤智能体",
        "mcode",
    ))
    .unwrap();
    let viewers = call(
        &server,
        "teamai_member_list",
        json!({"role": "viewer"}),
    );
    let viewers: Value = serde_json::from_str(&text_of(&viewers)).unwrap();
    assert_eq!(viewers["count"], 1);
    assert_eq!(viewers["members"][0]["name"], "过滤访客");
    let agents = call(&server, "teamai_member_list", json!({"kind": "agent"}));
    let agents: Value = serde_json::from_str(&text_of(&agents)).unwrap();
    assert_eq!(agents["count"], 1);
    assert_eq!(agents["members"][0]["name"], "过滤智能体");
    let bad_role = call(
        &server,
        "teamai_member_list",
        json!({"role": "bad"}),
    );
    assert_eq!(bad_role["isError"], true);
    let bad_kind = call(
        &server,
        "teamai_member_list",
        json!({"kind": "bad"}),
    );
    assert_eq!(bad_kind["isError"], true);
}

#[test]
fn 成员与邀请管理工具() {
    let (_team, server) = fixture("member-invite-manage");
    let invited = call(
        &server,
        "teamai_invitation_create",
        json!({"email": "invitee@example.com", "role": "admin"}),
    );
    assert_eq!(invited["isError"], false, "{}", text_of(&invited));
    let invited: Value = serde_json::from_str(&text_of(&invited)).unwrap();
    let invite_id = invited["id"].as_str().unwrap().to_string();

    let listed = call(&server, "teamai_invitation_list", json!({}));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 1);
    assert_eq!(listed["invitations"][0]["status"], "待接受");

    let accepted = call(
        &server,
        "teamai_invitation_accept",
        json!({"id": invite_id, "name": "受邀者"}),
    );
    assert_eq!(accepted["isError"], false, "{}", text_of(&accepted));
    let accepted: Value = serde_json::from_str(&text_of(&accepted)).unwrap();
    assert_eq!(accepted["role"], "管理员");

    let updated = call(
        &server,
        "teamai_member_update",
        json!({
            "member": "受邀者",
            "name": "受邀者改",
            "email": "new@example.com",
            "role": "member"
        }),
    );
    assert_eq!(updated["isError"], false, "{}", text_of(&updated));
    let updated: Value = serde_json::from_str(&text_of(&updated)).unwrap();
    assert_eq!(updated["name"], "受邀者改");
    assert_eq!(updated["role"], "成员");
    assert_eq!(updated["email"], "new@example.com");

    let deleted = call(
        &server,
        "teamai_member_delete",
        json!({"member": "受邀者改"}),
    );
    assert_eq!(deleted["isError"], false, "{}", text_of(&deleted));
    let listed = call(&server, "teamai_member_list", json!({}));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert!(listed["members"]
        .as_array()
        .unwrap()
        .iter()
        .all(|m| m["name"] != "受邀者改"));

    let invited = call(
        &server,
        "teamai_invitation_create",
        json!({"email": "second@example.com"}),
    );
    let invited: Value = serde_json::from_str(&text_of(&invited)).unwrap();
    let invite_id = invited["id"].as_str().unwrap().to_string();
    let revoked = call(
        &server,
        "teamai_invitation_revoke",
        json!({"id": invite_id}),
    );
    assert_eq!(revoked["isError"], false, "{}", text_of(&revoked));
    let revoked: Value = serde_json::from_str(&text_of(&revoked)).unwrap();
    assert_eq!(revoked["status"], "已撤销");
}

#[test]
fn 集成与渠道管理工具() {
    let (_team, server) = fixture("integration-channel-manage");
    let created = call(
        &server,
        "teamai_integration_create",
        json!({
            "name": "GitHub",
            "kind": "github",
            "base_url": "https://api.github.com",
            "config": {"team": "acme"},
            "enabled": true
        }),
    );
    assert_eq!(created["isError"], false, "{}", text_of(&created));
    let created: Value = serde_json::from_str(&text_of(&created)).unwrap();
    assert_eq!(created["kind_key"], "github");
    assert_eq!(created["config"]["team"], "acme");

    let listed = call(&server, "teamai_integration_list", json!({}));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 1);

    let updated = call(
        &server,
        "teamai_integration_update",
        json!({
            "integration": "GitHub",
            "name": "GitLab 自建",
            "kind": "gitlab",
            "base_url": null,
            "enabled": false
        }),
    );
    assert_eq!(updated["isError"], false, "{}", text_of(&updated));
    let updated: Value = serde_json::from_str(&text_of(&updated)).unwrap();
    assert_eq!(updated["name"], "GitLab 自建");
    assert_eq!(updated["kind_key"], "gitlab");
    assert!(updated["base_url"].is_null());
    assert_eq!(updated["enabled"], false);
    let disabled = call(
        &server,
        "teamai_integration_list",
        json!({"enabled": false}),
    );
    let disabled: Value = serde_json::from_str(&text_of(&disabled)).unwrap();
    assert_eq!(disabled["count"], 1);
    let enabled = call(
        &server,
        "teamai_integration_list",
        json!({"enabled": true}),
    );
    let enabled: Value = serde_json::from_str(&text_of(&enabled)).unwrap();
    assert_eq!(enabled["count"], 0);
    let gitlab = call(
        &server,
        "teamai_integration_list",
        json!({"kind": "gitlab"}),
    );
    let gitlab: Value = serde_json::from_str(&text_of(&gitlab)).unwrap();
    assert_eq!(gitlab["count"], 1);
    let bad_kind = call(
        &server,
        "teamai_integration_list",
        json!({"kind": "bad"}),
    );
    assert_eq!(bad_kind["isError"], true);

    let deleted = call(
        &server,
        "teamai_integration_delete",
        json!({"integration": "GitLab 自建"}),
    );
    assert_eq!(deleted["isError"], false, "{}", text_of(&deleted));
    let listed = call(&server, "teamai_integration_list", json!({}));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 0);

    let created = call(
        &server,
        "teamai_channel_create",
        json!({
            "name": "研发群",
            "kind": "slack",
            "room": "#dev",
            "config": {"notify": true},
            "enabled": true
        }),
    );
    assert_eq!(created["isError"], false, "{}", text_of(&created));
    let created: Value = serde_json::from_str(&text_of(&created)).unwrap();
    assert_eq!(created["kind_key"], "slack");
    assert_eq!(created["room"], "#dev");
    let slack = call(
        &server,
        "teamai_channel_list",
        json!({"enabled": true, "kind": "slack"}),
    );
    let slack: Value = serde_json::from_str(&text_of(&slack)).unwrap();
    assert_eq!(slack["count"], 1);
    let webhook = call(
        &server,
        "teamai_channel_list",
        json!({"kind": "webhook"}),
    );
    let webhook: Value = serde_json::from_str(&text_of(&webhook)).unwrap();
    assert_eq!(webhook["count"], 0);
    let bad_channel_kind = call(
        &server,
        "teamai_channel_list",
        json!({"kind": "bad"}),
    );
    assert_eq!(bad_channel_kind["isError"], true);

    let updated = call(
        &server,
        "teamai_channel_update",
        json!({
            "channel": "研发群",
            "name": "飞书群",
            "kind": "feishu",
            "room": null,
            "enabled": false
        }),
    );
    assert_eq!(updated["isError"], false, "{}", text_of(&updated));
    let updated: Value = serde_json::from_str(&text_of(&updated)).unwrap();
    assert_eq!(updated["kind_key"], "feishu");
    assert!(updated["room"].is_null());
    assert_eq!(updated["enabled"], false);

    let deleted = call(
        &server,
        "teamai_channel_delete",
        json!({"channel": "飞书群"}),
    );
    assert_eq!(deleted["isError"], false, "{}", text_of(&deleted));
    let listed = call(&server, "teamai_channel_list", json!({}));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 0);
}

#[test]
fn 标签与技能管理工具() {
    let (_team, server) = fixture("label-skill-manage");
    let created = call(
        &server,
        "teamai_label_create",
        json!({"name": "紧急", "color": "#ff0000"}),
    );
    assert_eq!(created["isError"], false, "{}", text_of(&created));
    let created: Value = serde_json::from_str(&text_of(&created)).unwrap();
    assert_eq!(created["name"], "紧急");

    let updated = call(
        &server,
        "teamai_label_update",
        json!({"label": "紧急", "name": "很急", "color": "#00ff00"}),
    );
    assert_eq!(updated["isError"], false, "{}", text_of(&updated));
    let updated: Value = serde_json::from_str(&text_of(&updated)).unwrap();
    assert_eq!(updated["name"], "很急");
    assert_eq!(updated["color"], "#00ff00");
    let listed = call(&server, "teamai_label_list", json!({}));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 1);

    let deleted = call(&server, "teamai_label_delete", json!({"label": "很急"}));
    assert_eq!(deleted["isError"], false, "{}", text_of(&deleted));
    let listed = call(&server, "teamai_label_list", json!({}));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 0);

    let created = call(
        &server,
        "teamai_skill_create",
        json!({
            "name": "写码",
            "body": "只用 Rust",
            "description": "Rust 约定",
            "tags": ["rust", "backend"],
            "enabled": true
        }),
    );
    assert_eq!(created["isError"], false, "{}", text_of(&created));
    let created: Value = serde_json::from_str(&text_of(&created)).unwrap();
    assert_eq!(created["tags"], json!(["rust", "backend"]));

    let updated = call(
        &server,
        "teamai_skill_update",
        json!({"skill": "写码", "body": "只用 Rust 和 axum", "enabled": false}),
    );
    assert_eq!(updated["isError"], false, "{}", text_of(&updated));
    let updated: Value = serde_json::from_str(&text_of(&updated)).unwrap();
    assert_eq!(updated["body"], "只用 Rust 和 axum");
    assert_eq!(updated["enabled"], false);
    let listed = call(&server, "teamai_skill_list", json!({}));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 1);

    let deleted = call(&server, "teamai_skill_delete", json!({"skill": "写码"}));
    assert_eq!(deleted["isError"], false, "{}", text_of(&deleted));
    let listed = call(&server, "teamai_skill_list", json!({}));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 0);
}

#[test]
fn 任务编辑工具() {
    let (_team, server) = fixture("issue-update");
    let created = call(&server, "teamai_issue_create", json!({"title": "旧标题"}));
    assert_eq!(created["isError"], false, "{}", text_of(&created));

    let updated = call(
        &server,
        "teamai_issue_update",
        json!({
            "key": "MAIN-1",
            "title": "新标题",
            "body": "新正文",
            "priority": "high",
            "due_at": "2026-12-31",
            "estimate": 3
        }),
    );
    assert_eq!(updated["isError"], false, "{}", text_of(&updated));
    let updated: Value = serde_json::from_str(&text_of(&updated)).unwrap();
    assert_eq!(updated["title"], "新标题");
    assert_eq!(updated["body"], "新正文");
    assert_eq!(updated["priority"], "高");
    assert_eq!(updated["due_date"], "2026-12-31");
    assert_eq!(updated["estimate"], 3);

    let fetched = call(&server, "teamai_issue_get", json!({"key": "MAIN-1"}));
    let fetched: Value = serde_json::from_str(&text_of(&fetched)).unwrap();
    assert_eq!(fetched["title"], "新标题");
    assert_eq!(fetched["due_date"], "2026-12-31");
    assert_eq!(fetched["estimate"], 3);

    let cleared = call(
        &server,
        "teamai_issue_update",
        json!({"key": "MAIN-1", "due_at": null, "estimate": null, "priority": "none"}),
    );
    assert_eq!(cleared["isError"], false, "{}", text_of(&cleared));
    let cleared: Value = serde_json::from_str(&text_of(&cleared)).unwrap();
    assert!(cleared["due_at"].is_null());
    assert!(cleared["estimate"].is_null());
    assert_eq!(cleared["priority"], "无");

    let empty = call(&server, "teamai_issue_update", json!({"key": "MAIN-1"}));
    assert_eq!(empty["isError"], true);
}

#[test]
fn webhook渠道推送工具() {
    let (_team, server) = fixture("channel-notify");
    let created = call(
        &server,
        "teamai_channel_create",
        json!({
            "name": "Slack 群",
            "kind": "slack",
            "room": "#dev",
            "enabled": true
        }),
    );
    assert_eq!(created["isError"], false, "{}", text_of(&created));
    let unsupported = call(
        &server,
        "teamai_channel_notify",
        json!({"channel": "Slack 群", "text": "测试"}),
    );
    assert_eq!(unsupported["isError"], true);
    assert!(text_of(&unsupported).contains("Webhook"));

    let created = call(
        &server,
        "teamai_channel_create",
        json!({
            "name": "本地钩子",
            "kind": "webhook",
            "room": "not-a-url",
            "enabled": true
        }),
    );
    assert_eq!(created["isError"], false, "{}", text_of(&created));
    let created: Value = serde_json::from_str(&text_of(&created)).unwrap();
    assert_eq!(created["kind_key"], "webhook");
    let bad = call(
        &server,
        "teamai_channel_notify",
        json!({"channel": "本地钩子", "text": "测试"}),
    );
    assert_eq!(bad["isError"], true);
    assert!(text_of(&bad).contains("http"));
}

#[test]
fn 任务删除与收件箱已读工具() {
    let (_team, server) = fixture("issue-delete-inbox");
    let created = call(&server, "teamai_issue_create", json!({"title": "可删任务"}));
    assert_eq!(created["isError"], false, "{}", text_of(&created));

    let deleted = call(&server, "teamai_issue_delete", json!({"key": "MAIN-1"}));
    assert_eq!(deleted["isError"], false, "{}", text_of(&deleted));
    let deleted: Value = serde_json::from_str(&text_of(&deleted)).unwrap();
    assert_eq!(deleted["deleted"], true);
    let gone = call(&server, "teamai_issue_get", json!({"key": "MAIN-1"}));
    assert_eq!(gone["isError"], true);

    let all = call(&server, "teamai_inbox_read_all", json!({}));
    assert_eq!(all["isError"], false, "{}", text_of(&all));
    let all: Value = serde_json::from_str(&text_of(&all)).unwrap();
    assert_eq!(all["count"], 0);
    let bad = call(&server, "teamai_inbox_read", json!({"id": "not-an-id"}));
    assert_eq!(bad["isError"], true);
}

#[test]
fn pr解绑与取消运行工具() {
    let (_team, server) = fixture("pr-remove-run-cancel");
    let created = call(&server, "teamai_issue_create", json!({"title": "PR 任务"}));
    assert_eq!(created["isError"], false, "{}", text_of(&created));
    let added = call(
        &server,
        "teamai_issue_pr_add",
        json!({
            "key": "MAIN-1",
            "provider": "github",
            "number": 7,
            "url": "https://github.com/acme/repo/pull/7"
        }),
    );
    assert_eq!(added["isError"], false, "{}", text_of(&added));
    let added: Value = serde_json::from_str(&text_of(&added)).unwrap();
    let pr_id = added["id"].as_str().unwrap().to_string();

    let listed = call(&server, "teamai_issue_pr_list", json!({"key": "MAIN-1"}));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 1);

    let removed = call(
        &server,
        "teamai_issue_pr_remove",
        json!({"key": "MAIN-1", "pr_id": pr_id}),
    );
    assert_eq!(removed["isError"], false, "{}", text_of(&removed));
    let removed: Value = serde_json::from_str(&text_of(&removed)).unwrap();
    assert_eq!(removed["removed"], true);
    let listed = call(&server, "teamai_issue_pr_list", json!({"key": "MAIN-1"}));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 0);

    let cancel = call(&server, "teamai_run_cancel", json!({"key": "MAIN-1"}));
    assert_eq!(cancel["isError"], true);
}

#[test]
fn 失败运行可经工具重试() {
    use teamai_core::agent::Agent;
    use teamai_core::exec::{Run, RunStatus};

    let (team, server) = fixture("run-retry");
    let created = call(
        &server,
        "teamai_issue_create",
        json!({"title": "可重试任务"}),
    );
    assert_eq!(created["isError"], false, "{}", text_of(&created));
    let created: Value = serde_json::from_str(&text_of(&created)).unwrap();
    let key = created["created"].as_str().unwrap().to_string();
    let issue = team.issue_by_key(&key).unwrap().unwrap();
    let agent = team
        .create_agent(Agent::new(
            team.workspace().id,
            "重试码",
            "no-such-provider-mcp-retry",
        ))
        .unwrap();

    let mut failed = Run::new(team.workspace().id, issue.id, agent.id);
    failed.status = RunStatus::Failed;
    failed.error = Some("上次失败".into());
    failed.ended_at = Some(teamai_core::time::now_ms());
    team.store().insert_run(&failed).unwrap();

    let out = call(&server, "teamai_run_retry", json!({"key": key}));
    assert_eq!(out["isError"], false, "{}", text_of(&out));
    let data: Value = serde_json::from_str(&text_of(&out)).unwrap();
    assert_eq!(data["retried"], json!(failed.id.to_string()));
    let new_run = data["run"].as_str().unwrap().to_string();
    assert_ne!(new_run, failed.id.to_string());
    assert!(
        team.runs(issue.id, 10)
            .unwrap()
            .iter()
            .any(|r| r.id.to_string() == new_run),
        "新运行应当已经落库"
    );
}

#[test]
fn 运行中评论_at_工具返回已排队() {
    use teamai_core::agent::Agent;
    use teamai_core::exec::{Run, RunStatus};

    let (team, server) = fixture("comment-followup");
    let created = call(&server, "teamai_issue_create", json!({"title": "运行中追加"}));
    assert_eq!(created["isError"], false, "{}", text_of(&created));
    let created: Value = serde_json::from_str(&text_of(&created)).unwrap();
    let key = created["created"].as_str().unwrap().to_string();
    let issue = team.issue_by_key(&key).unwrap().unwrap();
    let agent = team
        .create_agent(Agent::new(
            team.workspace().id,
            "小码",
            "no-such-provider-mcp-followup",
        ))
        .unwrap();
    let mut run = Run::new(team.workspace().id, issue.id, agent.id);
    run.status = RunStatus::Running;
    team.store().insert_run(&run).unwrap();

    let out = call(
        &server,
        "teamai_issue_comment",
        json!({"key": key, "body": "@小码 运行中追加：再补一版"}),
    );
    assert_eq!(out["isError"], false, "{}", text_of(&out));
    let data: Value = serde_json::from_str(&text_of(&out)).unwrap();
    assert_eq!(data["relayed_to"], json!([]));
    assert_eq!(data["queued_to"], json!(["小码"]));
}

#[test]
fn 评论删除工具() {
    let (_team, server) = fixture("comment-delete");
    let created = call(&server, "teamai_issue_create", json!({"title": "评论任务"}));
    assert_eq!(created["isError"], false, "{}", text_of(&created));
    let commented = call(
        &server,
        "teamai_issue_comment",
        json!({"key": "MAIN-1", "body": "这条评论会被删除"}),
    );
    assert_eq!(commented["isError"], false, "{}", text_of(&commented));
    let commented: Value = serde_json::from_str(&text_of(&commented)).unwrap();
    let comment_id = commented["comment_id"].as_str().unwrap().to_string();

    let fetched = call(&server, "teamai_issue_get", json!({"key": "MAIN-1"}));
    let fetched: Value = serde_json::from_str(&text_of(&fetched)).unwrap();
    assert_eq!(fetched["comments"].as_array().unwrap().len(), 1);
    assert_eq!(fetched["comments"][0]["id"], comment_id);

    let deleted = call(
        &server,
        "teamai_comment_delete",
        json!({"key": "MAIN-1", "comment_id": comment_id}),
    );
    assert_eq!(deleted["isError"], false, "{}", text_of(&deleted));
    let deleted: Value = serde_json::from_str(&text_of(&deleted)).unwrap();
    assert_eq!(deleted["deleted"], true);
    let fetched = call(&server, "teamai_issue_get", json!({"key": "MAIN-1"}));
    let fetched: Value = serde_json::from_str(&text_of(&fetched)).unwrap();
    assert_eq!(fetched["comments"].as_array().unwrap().len(), 0);

    let again = call(
        &server,
        "teamai_comment_delete",
        json!({"key": "MAIN-1", "comment_id": comment_id}),
    );
    assert_eq!(again["isError"], true);
}

#[test]
fn 评论编辑工具() {
    let (_team, server) = fixture("comment-update");
    let created = call(&server, "teamai_issue_create", json!({"title": "编辑评论任务"}));
    assert_eq!(created["isError"], false, "{}", text_of(&created));
    let commented = call(
        &server,
        "teamai_issue_comment",
        json!({"key": "MAIN-1", "body": "旧评论"}),
    );
    let commented: Value = serde_json::from_str(&text_of(&commented)).unwrap();
    let comment_id = commented["comment_id"].as_str().unwrap().to_string();

    let updated = call(
        &server,
        "teamai_comment_update",
        json!({"key": "MAIN-1", "comment_id": comment_id, "body": "新评论"}),
    );
    assert_eq!(updated["isError"], false, "{}", text_of(&updated));
    let updated: Value = serde_json::from_str(&text_of(&updated)).unwrap();
    assert_eq!(updated["body"], "新评论");
    assert_eq!(updated["updated"], true);

    let fetched = call(&server, "teamai_issue_get", json!({"key": "MAIN-1"}));
    let fetched: Value = serde_json::from_str(&text_of(&fetched)).unwrap();
    assert_eq!(fetched["comments"][0]["id"], comment_id);
    assert_eq!(fetched["comments"][0]["body"], "新评论");

    let empty = call(
        &server,
        "teamai_comment_update",
        json!({"key": "MAIN-1", "comment_id": comment_id, "body": "  "}),
    );
    assert_eq!(empty["isError"], true);
}

#[test]
fn 任务筛选工具() {
    let (team, server) = fixture("issue-filter");
    let me = team.me().id;
    let high = team
        .create_issue(teamai_service::NewIssue {
            priority: teamai_core::issue::IssuePriority::High,
            assignee: Some(me),
            ..teamai_service::NewIssue::new("高优任务")
        })
        .unwrap();
    team.create_issue(teamai_service::NewIssue::new("未指派任务"))
        .unwrap();
    let label = team.create_label("紧急", "#ff0000").unwrap();
    team.add_label(high.id, label.id).unwrap();

    let listed = call(&server, "teamai_issue_list", json!({"priority": "high"}));
    assert_eq!(listed["isError"], false, "{}", text_of(&listed));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 1);

    let unassigned = call(&server, "teamai_issue_list", json!({"assignee": "none"}));
    let unassigned: Value = serde_json::from_str(&text_of(&unassigned)).unwrap();
    assert_eq!(unassigned["count"], 1);
    assert_eq!(unassigned["issues"][0]["title"], "未指派任务");

    let by_label = call(
        &server,
        "teamai_issue_list",
        json!({"label": "紧急"}),
    );
    let by_label: Value = serde_json::from_str(&text_of(&by_label)).unwrap();
    assert_eq!(by_label["count"], 1);
    assert_eq!(by_label["issues"][0]["title"], "高优任务");
}

#[test]
fn 任务创建支持完整字段() {
    let (_team, server) = fixture("issue-create-fields");
    let label = call(
        &server,
        "teamai_label_create",
        json!({"name": "紧急", "color": "#ff0000"}),
    );
    assert_eq!(label["isError"], false, "{}", text_of(&label));
    let parent = call(&server, "teamai_issue_create", json!({"title": "父任务"}));
    assert_eq!(parent["isError"], false, "{}", text_of(&parent));
    let created = call(
        &server,
        "teamai_issue_create",
        json!({
            "title": "完整字段子任务",
            "priority": "high",
            "parent": "MAIN-1",
            "due_at": "2026-12-31",
            "estimate": 3,
            "labels": ["紧急"]
        }),
    );
    assert_eq!(created["isError"], false, "{}", text_of(&created));
    let created: Value = serde_json::from_str(&text_of(&created)).unwrap();
    assert_eq!(created["created"], "MAIN-2");
    assert_eq!(created["due_date"], "2026-12-31");
    assert_eq!(created["estimate"], 3);
    assert_eq!(created["label_count"], 1);
    assert!(created["parent"].is_string());

    let fetched = call(&server, "teamai_issue_get", json!({"key": "MAIN-2"}));
    let fetched: Value = serde_json::from_str(&text_of(&fetched)).unwrap();
    assert_eq!(fetched["due_date"], "2026-12-31");
    assert_eq!(fetched["estimate"], 3);
    assert_eq!(fetched["parent"]["key"], "MAIN-1");
    assert_eq!(fetched["labels"], json!(["紧急"]));
    assert_eq!(fetched["priority"], "高");
}

#[test]
fn 任务创建支持自动标题状态与属性() {
    let (_team, server) = fixture("issue-create-experience");
    let prop = call(
        &server,
        "teamai_property_create",
        json!({
            "name": "严重度",
            "type": "select",
            "options": ["Critical", "Major"]
        }),
    );
    assert_eq!(prop["isError"], false, "{}", text_of(&prop));
    let prop: Value = serde_json::from_str(&text_of(&prop)).unwrap();
    let prop_id = prop["id"].as_str().unwrap().to_string();

    let auto = call(
        &server,
        "teamai_issue_create",
        json!({"body": "自动标题任务"}),
    );
    assert_eq!(auto["isError"], false, "{}", text_of(&auto));
    let auto: Value = serde_json::from_str(&text_of(&auto)).unwrap();
    assert_eq!(auto["title"], "自动标题任务");
    assert_eq!(auto["created"], "MAIN-1");

    let created = call(
        &server,
        "teamai_issue_create",
        json!({
            "body": "## 详细标题\n\n正文保留",
            "state": "in_progress",
            "properties": {"严重度": "Major"}
        }),
    );
    assert_eq!(created["isError"], false, "{}", text_of(&created));
    let created: Value = serde_json::from_str(&text_of(&created)).unwrap();
    assert_eq!(created["title"], "详细标题");
    assert_eq!(created["created"], "MAIN-2");
    assert_eq!(created["property_count"], 1);

    let fetched = call(&server, "teamai_issue_get", json!({"key": "MAIN-2"}));
    let fetched: Value = serde_json::from_str(&text_of(&fetched)).unwrap();
    assert_eq!(fetched["category"], "in_progress");
    assert_eq!(fetched["properties"]["严重度"], "Major");
    assert!(!prop_id.is_empty());

    let bad = call(
        &server,
        "teamai_issue_create",
        json!({"title": "坏属性", "properties": {"严重度": "不存在"}}),
    );
    assert_eq!(bad["isError"], true, "无效属性值应拒绝创建");

    let no_title = call(&server, "teamai_issue_create", json!({}));
    assert_eq!(no_title["isError"], true, "标题和描述都为空应报错");
}

#[test]
fn 附件与交付物工具支持上传版本与查询() {
    let (_team, server) = fixture("attachments");
    let created = call(&server, "teamai_issue_create", json!({"title": "附件工具任务"}));
    assert_eq!(created["isError"], false, "{}", text_of(&created));
    let created: Value = serde_json::from_str(&text_of(&created)).unwrap();
    let key = created["created"].as_str().unwrap().to_string();

    let dir = std::env::temp_dir().join(format!(
        "teamai-mcp-attachments-{}-{}",
        std::process::id(),
        teamai_core::time::now_ms()
    ));
    std::fs::create_dir_all(dir.join("drafts")).unwrap();
    std::fs::create_dir_all(dir.join("final")).unwrap();
    let draft = dir.join("drafts").join("report.txt");
    let final_report = dir.join("final").join("report.txt");
    std::fs::write(&draft, "draft report\n").unwrap();
    std::fs::write(&final_report, "final report\n").unwrap();

    let uploaded = call(
        &server,
        "teamai_attachment_upload",
        json!({"key": key, "path": draft}),
    );
    assert_eq!(uploaded["isError"], false, "{}", text_of(&uploaded));
    let uploaded: Value = serde_json::from_str(&text_of(&uploaded)).unwrap();
    assert_eq!(uploaded["uploaded"], true);
    assert!(uploaded["attachment"]["comment_id"].is_null());
    let attachment_id = uploaded["attachment"]["id"].as_str().unwrap().to_string();

    let first = call(
        &server,
        "teamai_issue_comment",
        json!({
            "key": key,
            "body": "交付物第一版",
            "attachments": [draft],
        }),
    );
    assert_eq!(first["isError"], false, "{}", text_of(&first));
    let first: Value = serde_json::from_str(&text_of(&first)).unwrap();
    assert_eq!(first["attachment_count"], 1);

    let second = call(
        &server,
        "teamai_issue_comment",
        json!({
            "key": key,
            "body": "交付物第二版",
            "attachments": final_report,
        }),
    );
    assert_eq!(second["isError"], false, "{}", text_of(&second));
    let second: Value = serde_json::from_str(&text_of(&second)).unwrap();
    assert_eq!(second["attachment_count"], 1);

    let listed = call(&server, "teamai_issue_attachments", json!({"key": key}));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 3);

    let deliverables = call(&server, "teamai_issue_deliverables", json!({"key": key}));
    let deliverables: Value = serde_json::from_str(&text_of(&deliverables)).unwrap();
    assert_eq!(deliverables["count"], 1);
    assert_eq!(deliverables["deliverables"][0]["filename"], "report.txt");
    assert_eq!(deliverables["deliverables"][0]["latest_version"], 2);
    assert_eq!(
        deliverables["deliverables"][0]["versions"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    let fetched = call(&server, "teamai_issue_get", json!({"key": key}));
    let fetched: Value = serde_json::from_str(&text_of(&fetched)).unwrap();
    assert_eq!(fetched["attachments"].as_array().unwrap().len(), 3);
    assert_eq!(fetched["deliverables"].as_array().unwrap().len(), 1);

    let deleted = call(
        &server,
        "teamai_attachment_delete",
        json!({"id": attachment_id}),
    );
    assert_eq!(deleted["isError"], false, "{}", text_of(&deleted));
    let listed = call(&server, "teamai_issue_attachments", json!({"key": key}));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 2, "删除描述附件不影响评论交付物");

    let missing = call(
        &server,
        "teamai_issue_comment",
        json!({"key": key, "body": "坏附件", "attachments": [dir.join("nope.txt")]}),
    );
    assert_eq!(missing["isError"], true);
    let listed = call(&server, "teamai_issue_attachments", json!({"key": key}));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 2, "文件缺失时不应留下评论或附件");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 任务阶段工具支持创建修改分组与隐式阻塞() {
    let (_team, server) = fixture("issue-stage");
    let parent = call(&server, "teamai_issue_create", json!({"title": "父任务"}));
    assert_eq!(parent["isError"], false, "{}", text_of(&parent));
    let stage1 = call(
        &server,
        "teamai_issue_create",
        json!({"title": "阶段一", "parent": "MAIN-1", "stage": 1}),
    );
    assert_eq!(stage1["isError"], false, "{}", text_of(&stage1));
    let stage2 = call(
        &server,
        "teamai_issue_create",
        json!({"title": "阶段二", "parent": "MAIN-1", "stage": "2"}),
    );
    assert_eq!(stage2["isError"], false, "{}", text_of(&stage2));
    let created: Value = serde_json::from_str(&text_of(&stage2)).unwrap();
    assert_eq!(created["stage"], 2);

    let bad = call(
        &server,
        "teamai_issue_create",
        json!({"title": "坏阶段", "parent": "MAIN-1", "stage": 0}),
    );
    assert_eq!(bad["isError"], true, "{}", text_of(&bad));

    let blocked = call(&server, "teamai_issue_list", json!({"blocked": true}));
    let blocked: Value = serde_json::from_str(&text_of(&blocked)).unwrap();
    assert_eq!(blocked["count"], 1);
    assert_eq!(blocked["issues"][0]["key"], "MAIN-3");
    assert_eq!(blocked["issues"][0]["stage"], 2);

    let fetched = call(&server, "teamai_issue_get", json!({"key": "MAIN-2"}));
    let fetched: Value = serde_json::from_str(&text_of(&fetched)).unwrap();
    assert_eq!(fetched["stage"], 1);

    let subtasks = call(&server, "teamai_issue_subtasks", json!({"key": "MAIN-1"}));
    let subtasks: Value = serde_json::from_str(&text_of(&subtasks)).unwrap();
    assert_eq!(subtasks["count"], 2);
    assert_eq!(subtasks["subtasks"][0]["stage"], 1);
    assert_eq!(subtasks["subtasks"][1]["stage"], 2);

    let updated = call(
        &server,
        "teamai_issue_update",
        json!({"key": "MAIN-3", "stage": null}),
    );
    assert_eq!(updated["isError"], false, "{}", text_of(&updated));
    let updated: Value = serde_json::from_str(&text_of(&updated)).unwrap();
    assert!(updated["stage"].is_null());

    let updated = call(
        &server,
        "teamai_issue_update",
        json!({"key": "MAIN-3", "stage": 3}),
    );
    let updated: Value = serde_json::from_str(&text_of(&updated)).unwrap();
    assert_eq!(updated["stage"], 3);

    let invalid = call(
        &server,
        "teamai_issue_update",
        json!({"key": "MAIN-3", "stage": -2}),
    );
    assert_eq!(invalid["isError"], true, "{}", text_of(&invalid));
}

#[test]
fn 运行时查看与探测工具() {
    let (_team, server) = fixture("runtime-tools");
    let listed = call(&server, "teamai_runtime_list", json!({}));
    assert_eq!(listed["isError"], false, "{}", text_of(&listed));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert!(listed["count"].as_u64().unwrap() >= 1);
    assert!(listed["runtimes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["kind"] == "本机" && r["status"] == "在线"));

    let detected = call(&server, "teamai_runtime_detect", json!({}));
    assert_eq!(detected["isError"], false, "{}", text_of(&detected));
    let detected: Value = serde_json::from_str(&text_of(&detected)).unwrap();
    assert!(detected["apps"].is_array());
}

#[test]
fn provider目录包含31个内置预设() {
    let (_team, server) = fixture("provider-tools");
    let listed = call(&server, "teamai_provider_list", json!({}));
    assert_eq!(listed["isError"], false, "{}", text_of(&listed));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    let providers = listed["providers"].as_array().unwrap();
    assert!(providers.len() >= 31, "{listed}");
    for name in ["claude", "codex", "qwen", "dsh", "zcode"] {
        let p = providers
            .iter()
            .find(|p| p["name"] == name)
            .unwrap_or_else(|| panic!("缺少 provider {name}"));
        assert!(p["command"].as_str().is_some_and(|s| !s.is_empty()));
        assert!(p["protocol"].as_str().is_some());
    }
    let qwen = providers.iter().find(|p| p["name"] == "qwen").unwrap();
    assert_eq!(qwen["acp"], false);
    assert_eq!(qwen["env_key"], "TEAMAI_PROVIDER_QWEN");

    let claude = providers.iter().find(|p| p["name"] == "claude").unwrap();
    assert_eq!(claude["models"].as_array().unwrap().len(), 11);

    let models = call(&server, "teamai_provider_models", json!({"provider": "grok"}));
    assert_eq!(models["isError"], false, "{}", text_of(&models));
    let models: Value = serde_json::from_str(&text_of(&models)).unwrap();
    assert_eq!(models["provider"], "grok");
    assert_eq!(models["default"], "grok-4.6");
    let grok = models["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == "grok-4.6")
        .unwrap();
    assert!(
        grok["thinking_levels"]
            .as_array()
            .unwrap()
            .iter()
            .any(|l| l["id"] == "xhigh")
    );
}

#[test]
fn 任务负责人指派工具() {
    let (_team, server) = fixture("issue-assign");
    let created = call(&server, "teamai_issue_create", json!({"title": "待指派任务"}));
    assert_eq!(created["isError"], false, "{}", text_of(&created));
    let member = call(
        &server,
        "teamai_member_create",
        json!({"name": "小王", "role": "member"}),
    );
    assert_eq!(member["isError"], false, "{}", text_of(&member));

    let assigned = call(
        &server,
        "teamai_issue_assign",
        json!({"key": "MAIN-1", "assignee": "小王"}),
    );
    assert_eq!(assigned["isError"], false, "{}", text_of(&assigned));
    let assigned: Value = serde_json::from_str(&text_of(&assigned)).unwrap();
    assert_eq!(assigned["assignee"], "小王");
    let fetched = call(&server, "teamai_issue_get", json!({"key": "MAIN-1"}));
    let fetched: Value = serde_json::from_str(&text_of(&fetched)).unwrap();
    assert_eq!(fetched["assignee"], "小王");

    let cleared = call(
        &server,
        "teamai_issue_assign",
        json!({"key": "MAIN-1", "assignee": "none"}),
    );
    assert_eq!(cleared["isError"], false, "{}", text_of(&cleared));
    let cleared: Value = serde_json::from_str(&text_of(&cleared)).unwrap();
    assert!(cleared["assignee"].is_null());
}

#[test]
fn 工作区新建与可选切换工具() {
    let (_team, server) = fixture("workspace-create");
    let created = call(
        &server,
        "teamai_workspace_create",
        json!({"name": "二队", "slug": "team-b"}),
    );
    assert_eq!(created["isError"], false, "{}", text_of(&created));
    let created: Value = serde_json::from_str(&text_of(&created)).unwrap();
    assert_eq!(created["slug"], "team-b");
    assert_eq!(created["switched"], false);
    let info = call(&server, "teamai_workspace_info", json!({}));
    let info: Value = serde_json::from_str(&text_of(&info)).unwrap();
    assert_ne!(info["slug"], "team-b", "默认不应自动切换当前工作区");
    let listed = call(&server, "teamai_workspace_list", json!({}));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 2);

    let created = call(
        &server,
        "teamai_workspace_create",
        json!({"name": "三队", "slug": "team-c", "switch": true}),
    );
    assert_eq!(created["isError"], false, "{}", text_of(&created));
    let created: Value = serde_json::from_str(&text_of(&created)).unwrap();
    assert_eq!(created["switched"], true);
    let info = call(&server, "teamai_workspace_info", json!({}));
    let info: Value = serde_json::from_str(&text_of(&info)).unwrap();
    assert_eq!(info["slug"], "team-c");

    let extra = call(
        &server,
        "teamai_workspace_create",
        json!({"name": "四队", "slug": "team-d"}),
    );
    assert_eq!(extra["isError"], false, "{}", text_of(&extra));
    let deleted = call(
        &server,
        "teamai_workspace_delete",
        json!({"workspace": "team-d"}),
    );
    assert_eq!(deleted["isError"], false, "{}", text_of(&deleted));
    let deleted: Value = serde_json::from_str(&text_of(&deleted)).unwrap();
    assert_eq!(deleted["deleted"], true);
    let listed = call(&server, "teamai_workspace_list", json!({}));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 3);

    let current = call(
        &server,
        "teamai_workspace_delete",
        json!({"workspace": "team-c"}),
    );
    assert_eq!(current["isError"], true, "当前工作区不能直接删除");
}

#[test]
fn 聊天会话与消息工具() {
    let (_team, server) = fixture("chat-tools");
    let created = call(
        &server,
        "teamai_chat_thread_create",
        json!({"title": "闲聊"}),
    );
    assert_eq!(created["isError"], false, "{}", text_of(&created));
    let created: Value = serde_json::from_str(&text_of(&created)).unwrap();
    let thread = created["id"].as_str().unwrap().to_string();

    let listed = call(&server, "teamai_chat_thread_list", json!({}));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 1);
    assert_eq!(listed["threads"][0]["title"], "闲聊");

    let sent = call(
        &server,
        "teamai_chat_send",
        json!({"thread": thread, "body": "大家好"}),
    );
    assert_eq!(sent["isError"], false, "{}", text_of(&sent));
    let sent: Value = serde_json::from_str(&text_of(&sent)).unwrap();
    assert_eq!(sent["body"], "大家好");
    let message = sent["id"].as_str().unwrap().to_string();

    let messages = call(
        &server,
        "teamai_chat_message_list",
        json!({"thread": thread}),
    );
    let messages: Value = serde_json::from_str(&text_of(&messages)).unwrap();
    assert_eq!(messages["count"], 1);
    assert_eq!(messages["messages"][0]["body"], "大家好");
    assert_eq!(messages["messages"][0]["id"], message);

    let renamed = call(
        &server,
        "teamai_chat_thread_rename",
        json!({"thread": thread, "title": "项目讨论"}),
    );
    assert_eq!(renamed["isError"], false, "{}", text_of(&renamed));
    let renamed: Value = serde_json::from_str(&text_of(&renamed)).unwrap();
    assert_eq!(renamed["title"], "项目讨论");

    let bad = call(
        &server,
        "teamai_chat_dispatch",
        json!({"thread": thread, "message": "not-an-id"}),
    );
    assert_eq!(bad["isError"], true);

    let deleted = call(
        &server,
        "teamai_chat_thread_delete",
        json!({"thread": thread}),
    );
    assert_eq!(deleted["isError"], false, "{}", text_of(&deleted));
    let listed = call(&server, "teamai_chat_thread_list", json!({}));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 0);
    let gone = call(
        &server,
        "teamai_chat_message_list",
        json!({"thread": thread}),
    );
    assert_eq!(gone["isError"], true);
}

#[test]
fn 私聊工具创建后发消息会直接收到回复() {
    register_chat_provider();
    let (team, server) = fixture("direct-chat");
    let agent = team
        .create_agent(teamai_core::agent::Agent::new(
            team.workspace().id,
            "小码",
            "mcpchatfake",
        ))
        .unwrap();
    let created = call(
        &server,
        "teamai_chat_thread_create",
        json!({"agent": "小码"}),
    );
    assert_eq!(created["isError"], false, "{}", text_of(&created));
    let created: Value = serde_json::from_str(&text_of(&created)).unwrap();
    assert_eq!(created["direct"], true);
    assert_eq!(created["agent_id"], agent.id.to_string());
    let thread = created["id"].as_str().unwrap().to_string();

    let sent = call(
        &server,
        "teamai_chat_send",
        json!({"thread": thread, "body": "你好"}),
    );
    assert_eq!(sent["isError"], false, "{}", text_of(&sent));
    let sent: Value = serde_json::from_str(&text_of(&sent)).unwrap();
    assert_eq!(sent["direct"], true);

    let thread_id = thread.parse().unwrap();
    let mut messages = Vec::new();
    for _ in 0..300 {
        std::thread::sleep(std::time::Duration::from_millis(20));
        messages = team.messages(thread_id, 50).unwrap();
        if messages.len() >= 2 {
            break;
        }
    }
    assert_eq!(messages.len(), 2, "私聊应当自动收到回复：{messages:?}");
    assert_eq!(messages[0].body, "你好");
    assert_eq!(messages[1].body, "这是 1:1 私聊回复");
    assert!(
        team.issues(&teamai_store::IssueFilter::default())
            .unwrap()
            .is_empty(),
        "私聊不应创建用户可见任务"
    );

    let stopped = call(&server, "teamai_chat_stop", json!({"thread": thread}));
    assert_eq!(stopped["isError"], false, "{}", text_of(&stopped));
    let stopped: Value = serde_json::from_str(&text_of(&stopped)).unwrap();
    assert_eq!(stopped["stopped"], false);
}

#[test]
fn 仓库技能同步工具() {
    let (team, server) = fixture("skill-sync");
    let dir = team.repo().join(".teamai").join("skills");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("review.md"), "# 代码评审\n检查风险\n").unwrap();

    let synced = call(&server, "teamai_skill_sync", json!({}));
    assert_eq!(synced["isError"], false, "{}", text_of(&synced));
    let report: Value = serde_json::from_str(&text_of(&synced)).unwrap();
    assert_eq!(report["created"], 1);
    assert_eq!(report["updated"], 0);
    let listed = call(&server, "teamai_skill_list", json!({}));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 1);
    assert_eq!(listed["skills"][0]["name"], "review");
    assert_eq!(listed["skills"][0]["description"], "代码评审");
    assert_eq!(listed["skills"][0]["source"], "repo");
    assert_eq!(listed["skills"][0]["version"], 1);

    std::fs::write(dir.join("review.md"), "# 新描述\n更详细\n").unwrap();
    let synced = call(&server, "teamai_skill_sync", json!({}));
    let report: Value = serde_json::from_str(&text_of(&synced)).unwrap();
    assert_eq!(report["updated"], 1);
    let listed = call(&server, "teamai_skill_list", json!({}));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["skills"][0]["description"], "新描述");
    assert_eq!(listed["skills"][0]["version"], 2);

    let local = call(
        &server,
        "teamai_skill_create",
        json!({"name": "local", "body": "本地正文"}),
    );
    assert_eq!(local["isError"], false, "{}", text_of(&local));
    std::fs::write(dir.join("local.md"), "# 仓库版本\n不应覆盖\n").unwrap();
    let synced = call(&server, "teamai_skill_sync", json!({}));
    let report: Value = serde_json::from_str(&text_of(&synced)).unwrap();
    assert_eq!(report["skipped_local"], 1);
    let listed = call(&server, "teamai_skill_list", json!({}));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 2);
    let local_skill = listed["skills"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["name"] == "local")
        .unwrap();
    assert_eq!(local_skill["body"], "本地正文");
    let local_only = call(
        &server,
        "teamai_skill_list",
        json!({"source": "local"}),
    );
    let local_only: Value = serde_json::from_str(&text_of(&local_only)).unwrap();
    assert_eq!(local_only["count"], 1);
    assert_eq!(local_only["skills"][0]["name"], "local");
    let repo_only = call(&server, "teamai_skill_list", json!({"source": "repo"}));
    let repo_only: Value = serde_json::from_str(&text_of(&repo_only)).unwrap();
    assert_eq!(repo_only["count"], 1);
    assert_eq!(repo_only["skills"][0]["name"], "review");
    let local_skill = team
        .skills()
        .unwrap()
        .into_iter()
        .find(|s| s.name == "local")
        .unwrap();
    team.set_skill_enabled(local_skill.id, false).unwrap();
    let enabled = call(&server, "teamai_skill_list", json!({"enabled": true}));
    let enabled: Value = serde_json::from_str(&text_of(&enabled)).unwrap();
    assert_eq!(enabled["count"], 1);
    assert_eq!(enabled["skills"][0]["name"], "review");
    let disabled = call(&server, "teamai_skill_list", json!({"enabled": false}));
    let disabled: Value = serde_json::from_str(&text_of(&disabled)).unwrap();
    assert_eq!(disabled["count"], 1);
    assert_eq!(disabled["skills"][0]["name"], "local");
    let bad_enabled = call(&server, "teamai_skill_list", json!({"enabled": "maybe"}));
    assert_eq!(bad_enabled["isError"], true);
    let bad = call(&server, "teamai_skill_list", json!({"source": "bad"}));
    assert_eq!(bad["isError"], true);

    std::fs::remove_file(dir.join("review.md")).unwrap();
    let synced = call(&server, "teamai_skill_sync", json!({}));
    let report: Value = serde_json::from_str(&text_of(&synced)).unwrap();
    assert_eq!(report["removed"], 1);
    let listed = call(&server, "teamai_skill_list", json!({}));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 1);
    assert_eq!(listed["skills"][0]["name"], "local");
}

#[test]
fn 任务移动项目工具() {
    let (team, server) = fixture("issue-set-project");
    team.create_project(teamai_core::project::Project::new(
        team.workspace().id,
        "新项目",
        "NEW",
    ))
    .unwrap();
    let created = call(&server, "teamai_issue_create", json!({"title": "换项目任务"}));
    assert_eq!(created["isError"], false, "{}", text_of(&created));
    let created: Value = serde_json::from_str(&text_of(&created)).unwrap();
    assert_eq!(created["created"], "MAIN-1");

    let moved = call(
        &server,
        "teamai_issue_set_project",
        json!({"key": "MAIN-1", "project": "NEW"}),
    );
    assert_eq!(moved["isError"], false, "{}", text_of(&moved));
    let moved: Value = serde_json::from_str(&text_of(&moved)).unwrap();
    assert_eq!(moved["key"], "NEW-1");
    assert_eq!(moved["project"], "NEW");
    assert_eq!(moved["number"], 1);
    let fetched = call(&server, "teamai_issue_get", json!({"key": "NEW-1"}));
    let fetched: Value = serde_json::from_str(&text_of(&fetched)).unwrap();
    assert_eq!(fetched["title"], "换项目任务");

    let cleared = call(
        &server,
        "teamai_issue_set_project",
        json!({"key": "NEW-1", "project": "none"}),
    );
    assert_eq!(cleared["isError"], false, "{}", text_of(&cleared));
    let cleared: Value = serde_json::from_str(&text_of(&cleared)).unwrap();
    assert_eq!(cleared["key"], "#1");
    assert!(cleared["project"].is_null());
}

#[test]
fn 项目文档同步工具() {
    let (team, server) = fixture("project-doc-sync");
    let dir = team.repo().join(".teamai").join("docs");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("spec.md"), "系统架构\n只读 SQLite\n").unwrap();
    let synced = call(
        &server,
        "teamai_project_doc_sync",
        json!({"project": "MAIN"}),
    );
    assert_eq!(synced["isError"], false, "{}", text_of(&synced));
    let report: Value = serde_json::from_str(&text_of(&synced)).unwrap();
    assert_eq!(report["created"], 1);
    let listed = call(
        &server,
        "teamai_project_doc_list",
        json!({"project": "MAIN"}),
    );
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 1);
    assert_eq!(listed["docs"][0]["title"], "spec");
    assert_eq!(listed["docs"][0]["source"], "repo");

    std::fs::write(dir.join("spec.md"), "新架构\n更新内容\n").unwrap();
    let synced = call(
        &server,
        "teamai_project_doc_sync",
        json!({"project": "MAIN"}),
    );
    let report: Value = serde_json::from_str(&text_of(&synced)).unwrap();
    assert_eq!(report["updated"], 1);
    std::fs::remove_file(dir.join("spec.md")).unwrap();
    let synced = call(
        &server,
        "teamai_project_doc_sync",
        json!({"project": "MAIN"}),
    );
    let report: Value = serde_json::from_str(&text_of(&synced)).unwrap();
    assert_eq!(report["removed"], 1);
    let listed = call(
        &server,
        "teamai_project_doc_list",
        json!({"project": "MAIN"}),
    );
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 0);
}

#[test]
fn 全局搜索工具() {
    let (_team, server) = fixture("search");
    let issue = call(
        &server,
        "teamai_issue_create",
        json!({"title": "搜索登录修复", "body": "排查 OAuth"}),
    );
    assert_eq!(issue["isError"], false, "{}", text_of(&issue));
    let comment = call(
        &server,
        "teamai_issue_comment",
        json!({"key": "MAIN-1", "body": "登录评论"}),
    );
    assert_eq!(comment["isError"], false, "{}", text_of(&comment));
    let doc = call(
        &server,
        "teamai_project_doc_create",
        json!({"project": "MAIN", "title": "登录配置", "body": "OAuth 配置说明"}),
    );
    assert_eq!(doc["isError"], false, "{}", text_of(&doc));
    let thread = call(
        &server,
        "teamai_chat_thread_create",
        json!({"title": "登录讨论"}),
    );
    let thread: Value = serde_json::from_str(&text_of(&thread)).unwrap();
    let tid = thread["id"].as_str().unwrap();
    let sent = call(
        &server,
        "teamai_chat_send",
        json!({"thread": tid, "body": "登录失败排查"}),
    );
    assert_eq!(sent["isError"], false, "{}", text_of(&sent));

    let found = call(&server, "teamai_search", json!({"query": "登录"}));
    assert_eq!(found["isError"], false, "{}", text_of(&found));
    let found: Value = serde_json::from_str(&text_of(&found)).unwrap();
    assert_eq!(found["total"], 4);
    assert_eq!(found["issues"][0]["key"], "MAIN-1");
    assert_eq!(found["issues"][0]["issue"]["title"], "搜索登录修复");
    assert_eq!(found["docs"][0]["project_key"], "MAIN");
    assert_eq!(found["docs"][0]["doc"]["title"], "登录配置");
    assert_eq!(found["chat_messages"][0]["thread_title"], "登录讨论");
    assert_eq!(found["chat_messages"][0]["message"]["body"], "登录失败排查");
    assert_eq!(found["comments"][0]["issue_key"], "MAIN-1");
    assert_eq!(found["comments"][0]["issue_title"], "搜索登录修复");
    assert_eq!(found["comments"][0]["comment"]["body"], "登录评论");

    let only_issues = call(
        &server,
        "teamai_search",
        json!({"query": "登录", "kind": "issues"}),
    );
    assert_eq!(only_issues["isError"], false, "{}", text_of(&only_issues));
    let only_issues: Value = serde_json::from_str(&text_of(&only_issues)).unwrap();
    assert_eq!(only_issues["total"], 1);
    assert_eq!(only_issues["issues"].as_array().unwrap().len(), 1);
    assert!(only_issues["docs"].as_array().unwrap().is_empty());
    assert!(only_issues["comments"].as_array().unwrap().is_empty());
    let bad_kind = call(
        &server,
        "teamai_search",
        json!({"query": "登录", "kind": "bad-kind"}),
    );
    assert_eq!(bad_kind["isError"], true);

    let none = call(&server, "teamai_search", json!({"query": "不存在的词zzz"}));
    let none: Value = serde_json::from_str(&text_of(&none)).unwrap();
    assert_eq!(none["total"], 0);
}

#[test]
fn 任务详情返回评审记录() {
    let (_team, server) = fixture("issue-reviews");
    let issue = call(&server, "teamai_issue_create", json!({"title": "评审任务"}));
    assert_eq!(issue["isError"], false, "{}", text_of(&issue));
    let reviewed = call(
        &server,
        "teamai_issue_review",
        json!({"key": "MAIN-1", "verdict": "comment", "body": "记录评审意见"}),
    );
    assert_eq!(reviewed["isError"], false, "{}", text_of(&reviewed));
    let detail = call(&server, "teamai_issue_get", json!({"key": "MAIN-1"}));
    assert_eq!(detail["isError"], false, "{}", text_of(&detail));
    let detail: Value = serde_json::from_str(&text_of(&detail)).unwrap();
    assert_eq!(detail["reviews"].as_array().unwrap().len(), 1, "{detail}");
    assert_eq!(detail["reviews"][0]["verdict"], "仅意见");
    assert_eq!(detail["reviews"][0]["body"], "记录评审意见");
    assert!(detail["reviews"][0]["reviewer"].is_string(), "{detail}");
}

#[test]
fn 运行日志工具支持指定历史运行() {
    let (team, server) = fixture("run-logs");
    let created = call(&server, "teamai_issue_create", json!({"title": "日志任务"}));
    assert_eq!(created["isError"], false, "{}", text_of(&created));
    let issue = team.issue_by_key("MAIN-1").unwrap().unwrap();
    let agent = team
        .create_agent(teamai_core::agent::Agent::new(
            team.workspace().id,
            "小码",
            "mcode",
        ))
        .unwrap();
    let now = teamai_core::time::now_ms();
    let mut old_run = teamai_core::exec::Run::new(team.workspace().id, issue.id, agent.id);
    old_run.started_at = now - 1_000;
    team.store().insert_run(&old_run).unwrap();
    team.store()
        .append_log(
            old_run.id,
            teamai_core::exec::RunLogKind::Text,
            &json!({"text": "旧运行日志"}),
        )
        .unwrap();
    let mut new_run = teamai_core::exec::Run::new(team.workspace().id, issue.id, agent.id);
    new_run.started_at = now;
    team.store().insert_run(&new_run).unwrap();
    team.store()
        .append_log(
            new_run.id,
            teamai_core::exec::RunLogKind::Text,
            &json!({"text": "新运行日志"}),
        )
        .unwrap();
    let latest = call(&server, "teamai_run_logs", json!({"key": "MAIN-1"}));
    let latest: Value = serde_json::from_str(&text_of(&latest)).unwrap();
    assert_eq!(latest["run"], new_run.id.to_string());
    assert_eq!(latest["logs"][0]["text"], "新运行日志");
    let old = call(
        &server,
        "teamai_run_logs",
        json!({"key": "MAIN-1", "run": old_run.id.to_string()}),
    );
    let old: Value = serde_json::from_str(&text_of(&old)).unwrap();
    assert_eq!(old["run"], old_run.id.to_string());
    assert_eq!(old["logs"][0]["text"], "旧运行日志");
    team.store()
        .append_log(
            old_run.id,
            teamai_core::exec::RunLogKind::Error,
            &json!({"text": "旧错误日志"}),
        )
        .unwrap();
    let errors = call(
        &server,
        "teamai_run_logs",
        json!({"key": "MAIN-1", "run": old_run.id.to_string(), "kind": "error"}),
    );
    assert_eq!(errors["isError"], false, "{}", text_of(&errors));
    let errors: Value = serde_json::from_str(&text_of(&errors)).unwrap();
    assert_eq!(errors["logs"].as_array().unwrap().len(), 1);
    assert_eq!(errors["logs"][0]["text"], "旧错误日志");
    let texts = call(
        &server,
        "teamai_run_logs",
        json!({"key": "MAIN-1", "run": old_run.id.to_string(), "kind": "text"}),
    );
    let texts: Value = serde_json::from_str(&text_of(&texts)).unwrap();
    assert_eq!(texts["logs"].as_array().unwrap().len(), 1);
    assert_eq!(texts["logs"][0]["text"], "旧运行日志");
    let bad_kind = call(
        &server,
        "teamai_run_logs",
        json!({"key": "MAIN-1", "kind": "not-a-kind"}),
    );
    assert_eq!(bad_kind["isError"], true);
    let bad = call(
        &server,
        "teamai_run_logs",
        json!({"key": "MAIN-1", "run": "不是编号"}),
    );
    assert_eq!(bad["isError"], true);
}

#[test]
fn 状态列可修改名称颜色工具() {
    let (_team, server) = fixture("state-edit");
    let listed = call(&server, "teamai_state_list", json!({}));
    assert_eq!(listed["isError"], false, "{}", text_of(&listed));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 6);
    let updated = call(
        &server,
        "teamai_state_update",
        json!({"state": "todo", "name": "待处理", "color": "#123456"}),
    );
    assert_eq!(updated["isError"], false, "{}", text_of(&updated));
    let updated: Value = serde_json::from_str(&text_of(&updated)).unwrap();
    assert_eq!(updated["name"], "待处理");
    assert_eq!(updated["color"], "#123456");
    let listed = call(&server, "teamai_state_list", json!({}));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert!(listed["states"]
        .as_array()
        .unwrap()
        .iter()
        .any(|s| s["name"] == "待处理" && s["color"] == "#123456"));
    let bad = call(
        &server,
        "teamai_state_update",
        json!({"state": "todo", "color": "red"}),
    );
    assert_eq!(bad["isError"], true);
    let moved = call(
        &server,
        "teamai_state_update",
        json!({"state": "todo", "direction": "up"}),
    );
    assert_eq!(moved["isError"], false, "{}", text_of(&moved));
    let moved: Value = serde_json::from_str(&text_of(&moved)).unwrap();
    assert_eq!(moved["order"][0], "待处理");
    assert_eq!(moved["position"], 0);
    let conflict = call(
        &server,
        "teamai_state_update",
        json!({"state": "todo", "name": "x", "direction": "up"}),
    );
    assert_eq!(conflict["isError"], true);
    let bad_direction = call(
        &server,
        "teamai_state_update",
        json!({"state": "todo", "direction": "sideways"}),
    );
    assert_eq!(bad_direction["isError"], true);
}

#[test]
fn 状态库与项目工作流工具() {
    let (team, server) = fixture("workflow");
    let project = team
        .create_project(teamai_core::project::Project::new(
            team.workspace().id,
            "流程项目",
            "FLOW",
        ))
        .unwrap();

    let created = call(
        &server,
        "teamai_state_create",
        json!({"name": "评审中", "category": "in_review", "color": "#123456"}),
    );
    assert_eq!(created["isError"], false, "{}", text_of(&created));
    let created: Value = serde_json::from_str(&text_of(&created)).unwrap();
    let custom_id = created["id"].as_str().unwrap().to_string();
    assert_eq!(created["name"], "评审中");
    assert_eq!(created["category"], "in_review");
    assert_eq!(created["color"], "#123456");

    let duplicate = call(
        &server,
        "teamai_state_create",
        json!({"name": "评审中", "category": "done"}),
    );
    assert_eq!(duplicate["isError"], true);
    let bad = call(
        &server,
        "teamai_state_create",
        json!({"name": "坏类别", "category": "nope"}),
    );
    assert_eq!(bad["isError"], true);

    let listed = call(&server, "teamai_state_list", json!({}));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    let states = listed["states"].as_array().unwrap();
    let mut names: Vec<String> = Vec::new();
    for category in [
        "backlog",
        "todo",
        "in_progress",
        "in_review",
        "done",
        "cancelled",
    ] {
        let chosen = if category == "in_review" {
            states
                .iter()
                .find(|state| state["id"].as_str() == Some(custom_id.as_str()))
                .unwrap()
        } else {
            states
                .iter()
                .find(|state| state["category"] == category)
                .unwrap()
        };
        names.push(chosen["name"].as_str().unwrap().to_string());
    }

    let default_workflow = call(
        &server,
        "teamai_project_workflow_get",
        json!({"project": "FLOW"}),
    );
    assert_eq!(default_workflow["isError"], false, "{}", text_of(&default_workflow));
    let default_workflow: Value = serde_json::from_str(&text_of(&default_workflow)).unwrap();
    assert_eq!(default_workflow["project_id"], project.id.to_string());
    assert_eq!(default_workflow["custom"], false);
    assert_eq!(default_workflow["count"], 7);

    let set = call(
        &server,
        "teamai_project_workflow_set",
        json!({"project": "FLOW", "states": names}),
    );
    assert_eq!(set["isError"], false, "{}", text_of(&set));
    let set: Value = serde_json::from_str(&text_of(&set)).unwrap();
    assert_eq!(set["custom"], true);
    assert_eq!(set["states"].as_array().unwrap().len(), 6);
    assert_eq!(set["states"][3]["name"], "评审中");
    assert_eq!(set["states"][3]["id"].as_str(), Some(custom_id.as_str()));

    let referenced = call(
        &server,
        "teamai_state_delete",
        json!({"state": custom_id}),
    );
    assert_eq!(referenced["isError"], true);

    let comma = names.join(",");
    let set = call(
        &server,
        "teamai_project_workflow_set",
        json!({"project": "FLOW", "states": comma}),
    );
    assert_eq!(set["isError"], false, "{}", text_of(&set));
    let set: Value = serde_json::from_str(&text_of(&set)).unwrap();
    assert_eq!(set["custom"], true);
    assert_eq!(set["count"], 6);

    let missing = call(
        &server,
        "teamai_project_workflow_set",
        json!({"project": "FLOW", "states": names[..5].to_vec()}),
    );
    assert_eq!(missing["isError"], true);

    let reset = call(
        &server,
        "teamai_project_workflow_reset",
        json!({"project": "FLOW"}),
    );
    assert_eq!(reset["isError"], false, "{}", text_of(&reset));
    let reset: Value = serde_json::from_str(&text_of(&reset)).unwrap();
    assert_eq!(reset["custom"], false);
    assert_eq!(reset["count"], 7);

    let deleted = call(
        &server,
        "teamai_state_delete",
        json!({"state": custom_id}),
    );
    assert_eq!(deleted["isError"], false, "{}", text_of(&deleted));
    let deleted: Value = serde_json::from_str(&text_of(&deleted)).unwrap();
    assert_eq!(deleted["deleted"], true);

    let gone = call(
        &server,
        "teamai_state_delete",
        json!({"state": custom_id}),
    );
    assert_eq!(gone["isError"], true);
}

#[test]
fn 任务列表支持按截止日期区间筛选工具() {
    let (team, server) = fixture("issue-due-range");
    let mut early = teamai_service::NewIssue::new("早截止");
    early.due_at = Some(teamai_core::time::parse_date_ms("2030-01-01").unwrap());
    team.create_issue(early).unwrap();
    let mut late = teamai_service::NewIssue::new("晚截止");
    late.due_at = Some(teamai_core::time::parse_date_ms("2030-02-01").unwrap());
    team.create_issue(late).unwrap();
    team.create_issue(teamai_service::NewIssue::new("无截止"))
        .unwrap();
    let before = call(
        &server,
        "teamai_issue_list",
        json!({"due_before": "2030-01-15"}),
    );
    let before: Value = serde_json::from_str(&text_of(&before)).unwrap();
    assert_eq!(before["count"], 1);
    assert_eq!(before["issues"][0]["title"], "早截止");
    let after = call(
        &server,
        "teamai_issue_list",
        json!({"due_after": "2030-01-15"}),
    );
    let after: Value = serde_json::from_str(&text_of(&after)).unwrap();
    assert_eq!(after["count"], 1);
    assert_eq!(after["issues"][0]["title"], "晚截止");
    let bad = call(
        &server,
        "teamai_issue_list",
        json!({"due_before": "bad"}),
    );
    assert_eq!(bad["isError"], true);
    let all = call(
        &server,
        "teamai_issue_list",
        json!({"created_before": "2100-01-01"}),
    );
    let all: Value = serde_json::from_str(&text_of(&all)).unwrap();
    assert_eq!(all["count"], 3);
    let none = call(
        &server,
        "teamai_issue_list",
        json!({"updated_before": "2000-01-01"}),
    );
    let none: Value = serde_json::from_str(&text_of(&none)).unwrap();
    assert_eq!(none["count"], 0);
    let bad_created = call(
        &server,
        "teamai_issue_list",
        json!({"created_after": "bad"}),
    );
    assert_eq!(bad_created["isError"], true);
}

#[test]
fn 任务列表支持筛选无截止与无预估工具() {
    let (team, server) = fixture("issue-no-due-estimate");
    let mut full = teamai_service::NewIssue::new("有截止有预估");
    full.due_at = Some(teamai_core::time::parse_date_ms("2030-01-01").unwrap());
    full.estimate = Some(5);
    team.create_issue(full).unwrap();
    team.create_issue(teamai_service::NewIssue::new("无截止无预估"))
        .unwrap();
    for filter in [json!({"no_due": true}), json!({"no_estimate": true})] {
        let listed = call(&server, "teamai_issue_list", filter);
        assert_eq!(listed["isError"], false, "{}", text_of(&listed));
        let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
        assert_eq!(listed["count"], 1);
        assert_eq!(listed["issues"][0]["title"], "无截止无预估");
    }
}

#[test]
fn 任务列表支持筛选被阻塞工具() {
    use teamai_core::issue::RelationKind;

    let (team, server) = fixture("issue-blocked-filter");
    let blocker = team
        .create_issue(teamai_service::NewIssue::new("阻塞任务"))
        .unwrap();
    let blocked = team
        .create_issue(teamai_service::NewIssue::new("被阻塞任务"))
        .unwrap();
    team.add_issue_relation(blocker.id, blocked.id, RelationKind::Blocks)
        .unwrap();
    team.create_issue(teamai_service::NewIssue::new("自由任务"))
        .unwrap();
    let listed = call(&server, "teamai_issue_list", json!({"blocked": true}));
    assert_eq!(listed["isError"], false, "{}", text_of(&listed));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 1);
    assert_eq!(listed["issues"][0]["title"], "被阻塞任务");
    team.move_issue_to(
        blocker.id,
        teamai_core::workflow::StateCategory::Done,
    )
    .unwrap();
    let after = call(&server, "teamai_issue_list", json!({"blocked": true}));
    let after: Value = serde_json::from_str(&text_of(&after)).unwrap();
    assert_eq!(after["count"], 0);
}

#[test]
fn 任务列表支持筛选未归属项目工具() {
    let (team, server) = fixture("issue-project-filter");
    let project = team.projects().unwrap().into_iter().next().unwrap();
    let mut with_project = teamai_service::NewIssue::new("挂项目任务");
    with_project.project_id = Some(project.id);
    team.create_issue(with_project).unwrap();
    team.create_issue(teamai_service::NewIssue::new("未归属任务"))
        .unwrap();
    let listed = call(&server, "teamai_issue_list", json!({"project": "none"}));
    assert_eq!(listed["isError"], false, "{}", text_of(&listed));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 1);
    assert_eq!(listed["issues"][0]["title"], "未归属任务");
    let by_key = call(
        &server,
        "teamai_issue_list",
        json!({"project": project.key.clone()}),
    );
    let by_key: Value = serde_json::from_str(&text_of(&by_key)).unwrap();
    assert_eq!(by_key["count"], 1);
    assert_eq!(by_key["issues"][0]["title"], "挂项目任务");
}

#[test]
fn 任务列表支持筛选未挂小队工具() {
    let (team, server) = fixture("issue-squad-filter");
    let squad = team
        .create_squad(teamai_core::org::Squad::new(team.workspace().id, "前端"))
        .unwrap();
    let with_squad = team
        .create_issue(teamai_service::NewIssue::new("挂小队任务"))
        .unwrap();
    team.assign_squad(with_squad.id, Some(squad.id)).unwrap();
    team.create_issue(teamai_service::NewIssue::new("未挂小队任务"))
        .unwrap();
    let listed = call(&server, "teamai_issue_list", json!({"squad": "none"}));
    assert_eq!(listed["isError"], false, "{}", text_of(&listed));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 1);
    assert_eq!(listed["total"], 1);
    assert_eq!(listed["issues"][0]["title"], "未挂小队任务");
    let by_name = call(&server, "teamai_issue_list", json!({"squad": "前端"}));
    let by_name: Value = serde_json::from_str(&text_of(&by_name)).unwrap();
    assert_eq!(by_name["count"], 1);
    assert_eq!(by_name["issues"][0]["title"], "挂小队任务");
}

#[test]
fn 任务列表支持按多个标签筛选工具() {
    let (team, server) = fixture("issue-label-filter");
    let urgent = team.create_label("紧急", "#ff0000").unwrap();
    let backend = team.create_label("后端", "#00ff00").unwrap();
    team.create_issue(
        teamai_service::NewIssue::new("双标签任务")
            .label(urgent.id)
            .label(backend.id),
    )
    .unwrap();
    team.create_issue(teamai_service::NewIssue::new("单标签任务").label(urgent.id))
        .unwrap();
    let listed = call(
        &server,
        "teamai_issue_list",
        json!({"label": "紧急,后端"}),
    );
    assert_eq!(listed["isError"], false, "{}", text_of(&listed));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 1);
    assert_eq!(listed["issues"][0]["title"], "双标签任务");
    let single = call(&server, "teamai_issue_list", json!({"label": "紧急"}));
    let single: Value = serde_json::from_str(&text_of(&single)).unwrap();
    assert_eq!(single["count"], 2);
    team.create_issue(teamai_service::NewIssue::new("无标签任务"))
        .unwrap();
    let unlabeled = call(
        &server,
        "teamai_issue_list",
        json!({"unlabeled": true}),
    );
    assert_eq!(unlabeled["isError"], false, "{}", text_of(&unlabeled));
    let unlabeled: Value = serde_json::from_str(&text_of(&unlabeled)).unwrap();
    assert_eq!(unlabeled["count"], 1);
    assert_eq!(unlabeled["issues"][0]["title"], "无标签任务");
    let bad = call(&server, "teamai_issue_list", json!({"label": "不存在"}));
    assert_eq!(bad["isError"], true);
}

#[test]
fn 任务列表支持逾期筛选工具() {
    let (team, server) = fixture("overdue-filter");
    let overdue = call(
        &server,
        "teamai_issue_create",
        json!({"title": "逾期工具任务", "due_at": "2020-01-01"}),
    );
    assert_eq!(overdue["isError"], false, "{}", text_of(&overdue));
    let future = call(
        &server,
        "teamai_issue_create",
        json!({"title": "未来工具任务", "due_at": "2999-01-01"}),
    );
    assert_eq!(future["isError"], false, "{}", text_of(&future));
    let done = call(
        &server,
        "teamai_issue_create",
        json!({"title": "已关闭逾期任务", "due_at": "2020-01-01"}),
    );
    assert_eq!(done["isError"], false, "{}", text_of(&done));
    let done_id = team
        .issues(&teamai_store::IssueFilter::default())
        .unwrap()
        .into_iter()
        .find(|i| i.title == "已关闭逾期任务")
        .unwrap()
        .id;
    team.move_issue_to(
        done_id,
        teamai_core::workflow::StateCategory::Done,
    )
    .unwrap();

    let listed = call(&server, "teamai_issue_list", json!({"overdue": true}));
    assert_eq!(listed["isError"], false, "{}", text_of(&listed));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 1, "{listed}");
    assert_eq!(listed["issues"][0]["title"], "逾期工具任务");
}

#[test]
fn 任务列表支持排序工具() {
    let (_team, server) = fixture("issue-sort");
    for (title, priority) in [("低优先", "low"), ("高优先", "urgent")] {
        let created = call(
            &server,
            "teamai_issue_create",
            json!({"title": title, "priority": priority}),
        );
        assert_eq!(created["isError"], false, "{}", text_of(&created));
    }
    let listed = call(&server, "teamai_issue_list", json!({"sort": "priority"}));
    assert_eq!(listed["isError"], false, "{}", text_of(&listed));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 2);
    assert_eq!(listed["issues"][0]["title"], "高优先");
    let bad = call(&server, "teamai_issue_list", json!({"sort": "bad"}));
    assert_eq!(bad["isError"], true);
}

#[test]
fn 任务列表支持分页工具() {
    let (_team, server) = fixture("issue-page");
    for title in ["一", "二", "三"] {
        let created = call(&server, "teamai_issue_create", json!({"title": title}));
        assert_eq!(created["isError"], false, "{}", text_of(&created));
    }
    let listed = call(
        &server,
        "teamai_issue_list",
        json!({"limit": 1, "offset": 1}),
    );
    assert_eq!(listed["isError"], false, "{}", text_of(&listed));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 1);
    assert_eq!(listed["issues"][0]["title"], "二");
}

#[test]
fn 收件箱支持按类型筛选工具() {
    let (team, server) = fixture("inbox-kind");
    let ws = team.workspace().id;
    let me = team.me().id;
    let normal = teamai_core::collab::InboxItem::new(
        ws,
        me,
        teamai_core::collab::InboxKind::Assigned,
        "普通通知",
    );
    let overdue = teamai_core::collab::InboxItem::new(
        ws,
        me,
        teamai_core::collab::InboxKind::Overdue,
        "逾期通知",
    );
    team.store().insert_inbox(&normal).unwrap();
    team.store().insert_inbox(&overdue).unwrap();

    let listed = call(&server, "teamai_inbox_list", json!({"kind": "overdue"}));
    assert_eq!(listed["isError"], false, "{}", text_of(&listed));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 1);
    assert_eq!(listed["unread_count"], 1);
    assert_eq!(listed["items"][0]["title"], "逾期通知");
    assert_eq!(listed["items"][0]["kind_key"], "overdue");
    let multi = call(
        &server,
        "teamai_inbox_list",
        json!({"kind": "assigned,overdue"}),
    );
    let multi: Value = serde_json::from_str(&text_of(&multi)).unwrap();
    assert_eq!(multi["count"], 2);
    assert_eq!(multi["unread_count"], 2);

    let marked = call(
        &server,
        "teamai_inbox_read_all",
        json!({"kind": "overdue"}),
    );
    assert_eq!(marked["isError"], false, "{}", text_of(&marked));
    let marked: Value = serde_json::from_str(&text_of(&marked)).unwrap();
    assert_eq!(marked["count"], 1);
    let unread = call(&server, "teamai_inbox_list", json!({"unread_only": true}));
    let unread: Value = serde_json::from_str(&text_of(&unread)).unwrap();
    assert_eq!(unread["count"], 1);
    assert_eq!(unread["items"][0]["title"], "普通通知");
    let marked_multi = call(
        &server,
        "teamai_inbox_read_all",
        json!({"kind": "assigned,overdue"}),
    );
    assert_eq!(marked_multi["isError"], false, "{}", text_of(&marked_multi));
    let marked_multi: Value = serde_json::from_str(&text_of(&marked_multi)).unwrap();
    assert_eq!(marked_multi["count"], 1);
    let unread = call(&server, "teamai_inbox_list", json!({"unread_only": true}));
    let unread: Value = serde_json::from_str(&text_of(&unread)).unwrap();
    assert_eq!(unread["count"], 0);

    let bad = call(&server, "teamai_inbox_list", json!({"kind": "bad-kind"}));
    assert_eq!(bad["isError"], true);
    let bad = call(
        &server,
        "teamai_inbox_read_all",
        json!({"kind": "bad-kind"}),
    );
    assert_eq!(bad["isError"], true);
}

#[test]
fn 任务复制工具() {
    let (_team, server) = fixture("issue-clone");
    let created = call(
        &server,
        "teamai_issue_create",
        json!({"title": "原始任务", "body": "复制正文", "priority": "high"}),
    );
    assert_eq!(created["isError"], false, "{}", text_of(&created));

    let cloned = call(&server, "teamai_issue_clone", json!({"key": "MAIN-1"}));
    assert_eq!(cloned["isError"], false, "{}", text_of(&cloned));
    let cloned: Value = serde_json::from_str(&text_of(&cloned)).unwrap();
    assert_eq!(cloned["key"], "MAIN-2");
    assert_eq!(cloned["title"], "原始任务（副本）");
    assert_eq!(cloned["source_key"], "MAIN-1");

    let detail = call(&server, "teamai_issue_get", json!({"key": "MAIN-2"}));
    let detail: Value = serde_json::from_str(&text_of(&detail)).unwrap();
    assert_eq!(detail["body"], "复制正文");

    let custom = call(
        &server,
        "teamai_issue_clone",
        json!({"key": "MAIN-1", "title": "自定义副本"}),
    );
    let custom: Value = serde_json::from_str(&text_of(&custom)).unwrap();
    assert_eq!(custom["key"], "MAIN-3");
    assert_eq!(custom["title"], "自定义副本");
}

#[test]
fn 任务列表支持按创建人筛选工具() {
    let (team, server) = fixture("issue-creator-filter");
    let zhang = team
        .create_member("张三", None, teamai_core::org::Role::Member)
        .unwrap();
    let created = call(&server, "teamai_issue_create", json!({"title": "我创建的"}));
    assert_eq!(created["isError"], false, "{}", text_of(&created));
    let state_id = team
        .states()
        .unwrap()
        .into_iter()
        .find(|st| st.category == teamai_core::workflow::StateCategory::Todo)
        .unwrap()
        .id;
    let mut other = teamai_core::issue::Issue::new(
        team.workspace().id,
        None,
        0,
        "张三创建的",
        state_id,
    );
    other.creator = Some(zhang.id);
    team.store().insert_issue(&mut other).unwrap();

    let listed = call(&server, "teamai_issue_list", json!({"creator": "我"}));
    assert_eq!(listed["isError"], false, "{}", text_of(&listed));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 1);
    assert_eq!(listed["issues"][0]["title"], "我创建的");

    let listed = call(&server, "teamai_issue_list", json!({"creator": "张三"}));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 1);
    assert_eq!(listed["issues"][0]["title"], "张三创建的");
}

#[test]
fn 任务列表支持按父任务筛选工具() {
    let (_team, server) = fixture("issue-parent-filter");
    let parent = call(&server, "teamai_issue_create", json!({"title": "父任务"}));
    assert_eq!(parent["isError"], false, "{}", text_of(&parent));
    let child = call(
        &server,
        "teamai_issue_create",
        json!({"title": "子任务", "parent": "MAIN-1"}),
    );
    assert_eq!(child["isError"], false, "{}", text_of(&child));
    let listed = call(&server, "teamai_issue_list", json!({"parent": "MAIN-1"}));
    assert_eq!(listed["isError"], false, "{}", text_of(&listed));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 1);
    assert_eq!(listed["total"], 1);
    assert_eq!(listed["issues"][0]["title"], "子任务");
    assert_eq!(listed["issues"][0]["project"], "MAIN");
    assert_eq!(listed["issues"][0]["project_name"], "默认项目");
    assert!(listed["issues"][0]["due_at"].is_null());
    assert!(listed["issues"][0]["creator"].is_string());
    assert!(listed["issues"][0]["created_at"].is_number());
    assert!(listed["issues"][0]["updated_at"].is_number());
    let roots = call(&server, "teamai_issue_list", json!({"parent": "none"}));
    let roots: Value = serde_json::from_str(&text_of(&roots)).unwrap();
    assert_eq!(roots["count"], 1);
    assert_eq!(roots["issues"][0]["title"], "父任务");
    let by_key = call(
        &server,
        "teamai_issue_list",
        json!({"search": "MAIN-1"}),
    );
    let by_key: Value = serde_json::from_str(&text_of(&by_key)).unwrap();
    assert_eq!(by_key["count"], 1);
    assert_eq!(by_key["issues"][0]["title"], "父任务");
    let multi = call(
        &server,
        "teamai_issue_list",
        json!({"state": "todo,in_progress"}),
    );
    assert_eq!(multi["isError"], false, "{}", text_of(&multi));
    let multi: Value = serde_json::from_str(&text_of(&multi)).unwrap();
    assert!(multi["issues"]
        .as_array()
        .unwrap()
        .iter()
        .any(|i| i["title"] == "子任务"));
    let bad_state = call(&server, "teamai_issue_list", json!({"state": "不存在的列"}));
    assert_eq!(bad_state["isError"], true);
    let bad = call(&server, "teamai_issue_list", json!({"parent": "不存在"}));
    assert_eq!(bad["isError"], true);
}

#[test]
fn 自定义属性工具与任务筛选排序() {
    let (_team, server) = fixture("properties");

    let created = call(
        &server,
        "teamai_property_create",
        json!({
            "name": "Severity",
            "type": "select",
            "description": "级别",
            "options": [
                {"name": "Critical", "color": "#ff0000"},
                {"name": "Major"}
            ]
        }),
    );
    assert_eq!(created["isError"], false, "{}", text_of(&created));
    let severity: Value = serde_json::from_str(&text_of(&created)).unwrap();
    assert_eq!(severity["type"], "select");
    assert_eq!(severity["config"]["options"][0]["name"], "Critical");
    assert_eq!(severity["config"]["options"][1]["color"], "#6b7280");

    let invalid = call(
        &server,
        "teamai_property_create",
        json!({"name": "Empty", "type": "select"}),
    );
    assert_eq!(invalid["isError"], true);

    let score = call(
        &server,
        "teamai_property_create",
        json!({"name": "Score", "type": "number"}),
    );
    assert_eq!(score["isError"], false, "{}", text_of(&score));

    for (title, severity_value, score_value) in [
        ("任务一", "Critical", 9),
        ("任务二", "Major", 3),
    ] {
        let created = call(
            &server,
            "teamai_issue_create",
            json!({
                "title": title,
                "properties": {"Severity": severity_value, "Score": score_value}
            }),
        );
        assert_eq!(created["isError"], false, "{}", text_of(&created));
        let created: Value = serde_json::from_str(&text_of(&created)).unwrap();
        assert_eq!(created["property_count"], 2);
    }

    let detail = call(&server, "teamai_issue_get", json!({"key": "MAIN-1"}));
    let detail: Value = serde_json::from_str(&text_of(&detail)).unwrap();
    assert_eq!(detail["properties"]["Severity"], "Critical");
    assert_eq!(detail["properties"]["Score"], 9);

    let listed = call(
        &server,
        "teamai_issue_list",
        json!({"properties": {"Severity": ["Major"]}}),
    );
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 1);
    assert_eq!(listed["issues"][0]["title"], "任务二");
    assert_eq!(listed["issues"][0]["properties"]["Severity"], "Major");

    let filtered = call(
        &server,
        "teamai_issue_list",
        json!({"properties": r#"{"Score":[{"op":"gte","value":"5"}]}"#}),
    );
    let filtered: Value = serde_json::from_str(&text_of(&filtered)).unwrap();
    assert_eq!(filtered["count"], 1);
    assert_eq!(filtered["issues"][0]["title"], "任务一");

    let sorted = call(
        &server,
        "teamai_issue_list",
        json!({"sort": "property:Score"}),
    );
    let sorted: Value = serde_json::from_str(&text_of(&sorted)).unwrap();
    assert_eq!(sorted["issues"][0]["title"], "任务二");
    assert_eq!(sorted["issues"][1]["title"], "任务一");

    let unset = call(
        &server,
        "teamai_issue_property_unset",
        json!({"key": "MAIN-2", "property": "Severity"}),
    );
    assert_eq!(unset["isError"], false, "{}", text_of(&unset));
    let unset: Value = serde_json::from_str(&text_of(&unset)).unwrap();
    assert_eq!(unset["cleared"], true);

    let set = call(
        &server,
        "teamai_issue_property_set",
        json!({"key": "MAIN-1", "property": "Score", "value": "12"}),
    );
    assert_eq!(set["isError"], false, "{}", text_of(&set));
    let set: Value = serde_json::from_str(&text_of(&set)).unwrap();
    assert_eq!(set["value"], 12.0);

    let values = call(
        &server,
        "teamai_issue_property_list",
        json!({"key": "MAIN-1"}),
    );
    let values: Value = serde_json::from_str(&text_of(&values)).unwrap();
    assert_eq!(values["count"], 2);
    let severity_row = values["properties"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["property"] == "Severity")
        .unwrap();
    assert_eq!(severity_row["value"], "Critical");
    assert!(severity_row["raw_value"].as_str().unwrap().starts_with("opt_"));

    let archived = call(
        &server,
        "teamai_property_archive",
        json!({"property": "Severity"}),
    );
    assert_eq!(archived["isError"], false, "{}", text_of(&archived));
    let archived: Value = serde_json::from_str(&text_of(&archived)).unwrap();
    assert_eq!(archived["archived"], true);

    let active = call(&server, "teamai_property_list", json!({}));
    let active: Value = serde_json::from_str(&text_of(&active)).unwrap();
    assert_eq!(active["count"], 1);
    let all = call(
        &server,
        "teamai_property_list",
        json!({"include_archived": true}),
    );
    let all: Value = serde_json::from_str(&text_of(&all)).unwrap();
    assert_eq!(all["count"], 2);

    let rejected = call(
        &server,
        "teamai_issue_property_set",
        json!({"key": "MAIN-2", "property": "Severity", "value": "Critical"}),
    );
    assert_eq!(rejected["isError"], true);

    let updated = call(
        &server,
        "teamai_property_update",
        json!({
            "property": "Score",
            "description": "分数",
            "options": []
        }),
    );
    assert_eq!(updated["isError"], false, "{}", text_of(&updated));
    let updated: Value = serde_json::from_str(&text_of(&updated)).unwrap();
    assert_eq!(updated["description"], "分数");

    let unarchived = call(
        &server,
        "teamai_property_unarchive",
        json!({"property": "Severity"}),
    );
    assert_eq!(unarchived["isError"], false, "{}", text_of(&unarchived));
    let unarchived: Value = serde_json::from_str(&text_of(&unarchived)).unwrap();
    assert_eq!(unarchived["archived"], false);
}

#[test]
fn 保存视图工具支持创建列表套用更新删除() {
    let (team, server) = fixture("issue-views");
    let mut mine = NewIssue::new("我的任务");
    mine.assignee = Some(team.me().id);
    team.create_issue(mine).unwrap();
    team.create_issue(NewIssue::new("别人的任务")).unwrap();

    let created = call(
        &server,
        "teamai_view_create",
        json!({
            "name": "我的列表",
            "scope_type": "workspace",
            "visibility": "private",
            "query": {"assigneeFilters": ["me"]},
            "display": {"viewMode": "list"}
        }),
    );
    assert_eq!(created["isError"], false, "{}", text_of(&created));
    let created: Value = serde_json::from_str(&text_of(&created)).unwrap();
    assert_eq!(created["owner_id"], team.me().id.to_string());
    assert_eq!(created["revision"], 1);
    let id = created["id"].as_str().unwrap().to_string();

    let listed = call(&server, "teamai_view_list", json!({}));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 1);
    assert_eq!(listed["builtins"].as_array().unwrap().len(), 5);

    let fetched = call(&server, "teamai_view_get", json!({"id": "我的列表"}));
    let fetched: Value = serde_json::from_str(&text_of(&fetched)).unwrap();
    assert_eq!(fetched["id"], id);
    assert_eq!(fetched["query"]["assigneeFilters"][0], "me");

    let applied = call(&server, "teamai_issue_list", json!({"view": id}));
    assert_eq!(applied["isError"], false, "{}", text_of(&applied));
    let applied: Value = serde_json::from_str(&text_of(&applied)).unwrap();
    assert_eq!(applied["total"], 1);
    assert_eq!(applied["issues"][0]["title"], "我的任务");

    let builtin = call(&server, "teamai_issue_list", json!({"view": "my_work"}));
    let builtin: Value = serde_json::from_str(&text_of(&builtin)).unwrap();
    assert_eq!(builtin["total"], 1);

    let updated = call(
        &server,
        "teamai_view_update",
        json!({
            "id": id,
            "name": "共享列表",
            "visibility": "workspace",
            "expected_revision": 1
        }),
    );
    assert_eq!(updated["isError"], false, "{}", text_of(&updated));
    let updated: Value = serde_json::from_str(&text_of(&updated)).unwrap();
    assert_eq!(updated["revision"], 2);
    assert_eq!(updated["visibility"], "workspace");

    let stale = call(
        &server,
        "teamai_view_update",
        json!({"id": id, "name": "旧版本", "expected_revision": 1}),
    );
    assert_eq!(stale["isError"], true, "{}", text_of(&stale));

    let builtin_edit = call(
        &server,
        "teamai_view_update",
        json!({"id": "my_work", "name": "不该能改"}),
    );
    assert_eq!(builtin_edit["isError"], true);

    let bad = call(
        &server,
        "teamai_view_create",
        json!({"name": "坏视图", "scope_type": "workspace", "query": []}),
    );
    assert_eq!(bad["isError"], true);
    let bad_delete = call(&server, "teamai_view_delete", json!({"id": "all_issues"}));
    assert_eq!(bad_delete["isError"], true);

    let deleted = call(&server, "teamai_view_delete", json!({"id": id}));
    assert_eq!(deleted["isError"], false, "{}", text_of(&deleted));
    let listed = call(&server, "teamai_view_list", json!({}));
    let listed: Value = serde_json::from_str(&text_of(&listed)).unwrap();
    assert_eq!(listed["count"], 0);
}
