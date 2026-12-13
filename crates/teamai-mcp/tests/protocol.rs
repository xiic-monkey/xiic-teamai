//! MCP 协议层测试：不看进程，直接喂 JSON-RPC 消息。

use serde_json::{json, Value};
use std::sync::Arc;
use teamai_mcp::McpServer;
use teamai_service::{Team, TeamConfig};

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
        "teamai_issue_move",
        "teamai_issue_comment",
        "teamai_issue_dispatch",
        "teamai_issue_review",
        "teamai_run_logs",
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
fn 找不到任务时给可读错误() {
    let (_team, server) = fixture("missing");
    let result = call(&server, "teamai_issue_get", json!({"key": "MAIN-999"}));
    assert_eq!(result["isError"], true);
    assert!(text_of(&result).contains("MAIN-999"));
}
