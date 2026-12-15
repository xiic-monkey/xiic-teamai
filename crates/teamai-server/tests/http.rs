//! HTTP API 集成测试：真起服务、真发请求、断言落库与事件。
//!
//! 每个测试用独立临时目录 + 独立 SQLite，互不干扰；
//! 派活那条用 `teamai-acp` 的 fake agent 夹具，因此权限链路是确定性的。

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use serde_json::{Value, json};
use teamai_core::agent::Agent;
use teamai_core::ids::IssueId;
use teamai_service::{NewIssue, Team, TeamConfig};
use tokio::net::TcpStream;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

const TOKEN: &str = "test-token-1234";

struct Served {
    base: String,
    ws_url: String,
    client: reqwest::Client,
    team: Arc<Team>,
    /// 临时目录，随夹具一起释放（便于排查时保留现场，不主动删）
    _dir: PathBuf,
}

impl Served {
    fn get(&self, path: &str) -> reqwest::RequestBuilder {
        self.client
            .get(format!("{}{path}", self.base))
            .bearer_auth(TOKEN)
    }

    fn post(&self, path: &str) -> reqwest::RequestBuilder {
        self.client
            .post(format!("{}{path}", self.base))
            .bearer_auth(TOKEN)
    }

    async fn json_get<T: serde::de::DeserializeOwned>(&self, path: &str) -> T {
        let res = self.get(path).send().await.unwrap();
        assert!(
            res.status().is_success(),
            "GET {path} 失败：{}",
            res.status()
        );
        res.json().await.unwrap()
    }
}

fn make_repo(dir: &Path) {
    let run_git = |args: &[&str]| {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {} 失败: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr)
        );
    };
    std::fs::create_dir_all(dir).unwrap();
    run_git(&["init", "-q"]);
    run_git(&[
        "-c",
        "user.email=t@t",
        "-c",
        "user.name=t",
        "commit",
        "--allow-empty",
        "-qm",
        "init",
    ]);
}

/// 让 `provider = "httpfake"` 指向夹具 agent。进程内只设一次，值恒定。
fn register_fake_provider() {
    let script = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../teamai-acp/tests/fixtures/fake_agent.py"
    );
    // SAFETY: 值与所有测试期望一致（同一个脚本），并行设置不会互相破坏
    unsafe {
        std::env::set_var("TEAMAI_PROVIDER_HTTPFAKE", format!("python3 {script}"));
    }
}

async fn start(name: &str) -> Served {
    let base = std::env::temp_dir().join(format!(
        "teamai-server-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let repo = base.join("repo");
    make_repo(&repo);

    let config = TeamConfig {
        workspace_name: "服务端测试".into(),
        user_name: "我".into(),
        repo,
        worktree_root: base.join("worktrees"),
        permission_timeout: Duration::from_secs(30),
        retry_base_backoff: Duration::from_millis(50),
        ..Default::default()
    };
    let team = Team::bootstrap(base.join("t.db"), config).unwrap();

    let router = teamai_server::app(team.clone(), TOKEN);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(60))
        .build()
        .unwrap();

    Served {
        base: format!("http://{addr}"),
        ws_url: format!("ws://{addr}/ws?token={TOKEN}"),
        client,
        team,
        _dir: base,
    }
}

async fn read_frame(socket: &mut WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>) -> Value {
    loop {
        match socket.next().await {
            Some(Ok(Message::Text(text))) => {
                return serde_json::from_str(text.as_str()).expect("帧应当是 JSON");
            }
            Some(Ok(Message::Ping(_))) | Some(Ok(Message::Pong(_))) | Some(Ok(Message::Frame(_))) => {}
            Some(Ok(Message::Binary(_))) => panic!("不该收到二进制帧"),
            Some(Ok(Message::Close(_))) | None => panic!("连接提前关闭"),
            Some(Err(e)) => panic!("读帧失败: {e}"),
        }
    }
}

/// 轮询直到 `fut` 返回 Some，超时就 panic。
macro_rules! wait_until {
    ($limit:expr, $what:literal, $fut:expr) => {{
        let deadline = tokio::time::Instant::now() + $limit;
        loop {
            if let Some(v) = $fut.await {
                break v;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "超时：{}",
                $what
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }};
}

// ---------------------------------------------------------------- 鉴权

#[tokio::test]
async fn health_不需要令牌() {
    let s = start("health").await;
    let res = s
        .client
        .get(format!("{}/health", s.base))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["status"], "ok");
}

#[tokio::test]
async fn 缺令牌和错令牌都是_401() {
    let s = start("auth").await;
    let url = format!("{}/api/issues", s.base);

    assert_eq!(s.client.get(&url).send().await.unwrap().status(), 401);
    assert_eq!(
        s.client
            .get(&url)
            .bearer_auth("definitely-wrong")
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(s.get("/api/issues").send().await.unwrap().status(), 200);
}

// ---------------------------------------------------------------- 任务

#[tokio::test]
async fn 建任务后从列表和详情都能读回() {
    let s = start("create").await;
    let res = s
        .post("/api/issues")
        .json(&json!({"title": "把登录修好", "body": "细节在描述里", "priority": "high"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);
    let created: Value = res.json().await.unwrap();
    let id = created["id"].as_str().unwrap().to_string();

    let list: Vec<Value> = s.json_get("/api/issues").await;
    assert_eq!(list.len(), 1, "列表应当看到刚建的任务");

    let one: Value = s.json_get(&format!("/api/issues/{id}")).await;
    assert_eq!(one["title"], "把登录修好");
    assert_eq!(one["priority"], "high");

    // 不只是把入参回显：库里真的写进去了
    let parsed = IssueId::parse(&id).unwrap();
    let stored = s.team.issue(parsed).unwrap();
    assert_eq!(stored.title, "把登录修好");
    assert_eq!(stored.body, "细节在描述里");
}

#[tokio::test]
async fn 改列与评论都落库() {
    let s = start("move").await;
    let created: Value = s
        .post("/api/issues")
        .json(&json!({"title": "改列测试"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let id = created["id"].as_str().unwrap().to_string();

    let states: Vec<Value> = s.json_get("/api/states").await;
    let in_progress = states
        .iter()
        .find(|s| s["category"] == "in_progress")
        .expect("应当有「执行中」列")["id"]
        .as_str()
        .unwrap()
        .to_string();

    let res = s
        .post(&format!("/api/issues/{id}/move"))
        .json(&json!({ "state_id": in_progress }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let moved: Value = res.json().await.unwrap();
    assert_eq!(moved["state_id"], json!(in_progress));

    let res = s
        .post(&format!("/api/issues/{id}/comments"))
        .json(&json!({"body": "看到了，我来跟进"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["relayed_to"], json!([]), "没 @ 智能体就不该派活");

    let comments: Vec<Value> = s.json_get(&format!("/api/issues/{id}/comments")).await;
    assert_eq!(comments.len(), 1);
    assert_eq!(comments[0]["body"], "看到了，我来跟进");
}

#[tokio::test]
async fn 过滤与搜索按查询串生效() {
    let s = start("filter").await;
    for title in ["修登录", "修导出", "写文档"] {
        let res = s
            .post("/api/issues")
            .json(&json!({ "title": title }))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 201);
    }

    let hits: Vec<Value> = s.json_get("/api/issues?search=%E4%BF%AE").await;
    assert_eq!(hits.len(), 2, "搜「修」应当命中两条");

    let none: Vec<Value> = s.json_get("/api/issues?search=不存在的关键词").await;
    assert!(none.is_empty());
}

// ---------------------------------------------------------------- 聊天

#[tokio::test]
async fn 聊天会话与消息可读写() {
    let s = start("chat").await;
    let res = s
        .post("/api/chat/threads")
        .json(&json!({"title": "发布前对齐"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);
    let thread: Value = res.json().await.unwrap();
    let tid = thread["id"].as_str().unwrap().to_string();

    let res = s
        .post(&format!("/api/chat/threads/{tid}/messages"))
        .json(&json!({"body": "今晚发版，注意回滚脚本"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);

    let messages: Vec<Value> = s.json_get(&format!("/api/chat/threads/{tid}/messages")).await;
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0]["body"], "今晚发版，注意回滚脚本");

    let threads: Vec<Value> = s.json_get("/api/chat/threads").await;
    assert_eq!(threads.len(), 1);
}

// ---------------------------------------------------------------- WebSocket

#[tokio::test]
async fn websocket_先握手再把领域事件推下来() {
    let s = start("ws").await;
    let (_socket, _) = tokio_tungstenite::connect_async(&s.ws_url).await.unwrap();
    let mut socket = _socket;

    let hello = read_frame(&mut socket).await;
    assert_eq!(hello["type"], "hello");

    let res = s
        .post("/api/issues")
        .json(&json!({"title": "事件测试"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);

    let event = wait_until!(
        Duration::from_secs(5),
        "应当收到 issue_created 事件",
        async {
            let frame = read_frame(&mut socket).await;
            if frame["kind"]["type"] == "issue_created" {
                Some(frame)
            } else {
                None
            }
        }
    );
    assert_eq!(event["kind"]["type"], "issue_created");
    assert_eq!(event["kind"]["title"], "事件测试");
}

#[tokio::test]
async fn websocket_令牌不对连不上() {
    let s = start("ws-auth").await;
    let bad = format!("{}?token=wrong", s.ws_url.split('?').next().unwrap());
    let request = bad.into_client_request().unwrap();
    assert!(
        tokio_tungstenite::connect_async(request).await.is_err(),
        "错令牌不该完成握手"
    );
}

// ---------------------------------------------------------------- 派活整链路

#[tokio::test]
async fn 派活后经接口回复权限_运行跑完并进待评审() {
    register_fake_provider();
    let s = start("dispatch").await;

    let agent = s
        .team
        .create_agent(Agent::new(s.team.workspace().id, "小码", "httpfake"))
        .unwrap();

    let created: Value = s
        .post("/api/issues")
        .json(&json!({"title": "需要确认的任务", "body": "跑一次权限链路"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let issue_id = created["id"].as_str().unwrap().to_string();

    let res = s
        .post(&format!("/api/issues/{issue_id}/dispatch"))
        .json(&json!({ "agent_id": agent.id.to_string() }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 202, "派活应当立刻返回");
    let dispatched: Value = res.json().await.unwrap();
    let run_id = dispatched["run_id"].as_str().unwrap().to_string();
    teamai_core::ids::RunId::parse(&run_id).expect("返回的应当是合法的运行编号");

    // Agent 会发一次权限请求，服务端应当把它挂出来
    let pending = wait_until!(Duration::from_secs(20), "权限请求应当出现在 /api/permissions", async {
        let items: Vec<Value> = s.json_get("/api/permissions").await;
        items.into_iter().find(|p| p["run_id"] == json!(run_id))
    });
    let entry = pending["entry_id"].as_i64().expect("应当有 entry_id");
    assert_eq!(pending["recommended"], "allow-once", "默认推荐「允许一次」");

    // 经 HTTP 回复 → 运行才可能继续
    let res = s
        .post(&format!("/api/permissions/{entry}/decide"))
        .json(&json!({ "option_id": "allow-once" }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let resolved: Value = res.json().await.unwrap();
    assert_eq!(resolved["resolved"], true);

    // 等任务自动进入「待评审」
    let states: Vec<Value> = s.json_get("/api/states").await;
    let in_review = states
        .iter()
        .find(|s| s["category"] == "in_review")
        .expect("应当有「待评审」列")
        .clone();
    wait_until!(Duration::from_secs(30), "成功运行后任务应进入待评审", async {
        let issue: Value = s.json_get(&format!("/api/issues/{issue_id}")).await;
        (issue["state_id"] == in_review["id"]).then_some(())
    });

    // 运行确实成功了，不是被取消
    let runs: Vec<Value> = s.json_get(&format!("/api/issues/{issue_id}/runs")).await;
    let run = runs
        .iter()
        .find(|r| r["id"].as_str().is_some_and(|id| id.len() == run_id.len()))
        .or_else(|| runs.first())
        .expect("应当有运行记录");
    assert_eq!(run["status"], "succeeded", "权限被允许后运行应当成功：{run}");

    // 收件箱有评审通知
    let inbox: Vec<Value> = s.json_get("/api/inbox?unread_only=1").await;
    assert!(
        inbox.iter().any(|i| i["kind"] == "review_requested"),
        "应当有「等你评审」的通知：{inbox:?}"
    );

    // 运行日志能回放，且记录了权限环节
    let logs: Vec<Value> = s.json_get(&format!("/api/runs/{run_id}/logs")).await;
    assert!(!logs.is_empty(), "运行日志不该是空的");
    assert!(
        logs.iter().any(|l| l["kind"] == "permission"),
        "权限环节应当进日志，便于回看"
    );
}

// ---------------------------------------------------------------- 小队

#[tokio::test]
async fn 小队写接口与任务改挂() {
    let s = start("squads").await;
    let me = s.team.me().id;

    let res = s
        .post("/api/squads")
        .json(&json!({
            "name": "后端组",
            "description": "管服务端",
            "leader_id": me.to_string(),
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);
    let squad: Value = res.json().await.unwrap();
    let squad_id = squad["id"].as_str().unwrap().to_string();
    let me_json = me.to_string();
    assert_eq!(squad["leader_id"], me_json);

    // 队长自动入队
    let members: Vec<String> = s.json_get(&format!("/api/squads/{squad_id}/members")).await;
    assert_eq!(members, vec![me_json]);

    // 改描述、清队长
    let res = s
        .client
        .patch(format!("{}/api/squads/{squad_id}", s.base))
        .bearer_auth(TOKEN)
        .json(&json!({ "description": "改过", "leader_id": null }))
        .send()
        .await
        .unwrap();
    assert!(res.status().is_success());
    let updated: Value = res.json().await.unwrap();
    assert_eq!(updated["description"], "改过");
    assert!(updated["leader_id"].is_null());

    // 加成员
    let res = s
        .post(&format!("/api/squads/{squad_id}/members"))
        .json(&json!({ "member_id": me.to_string() }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);

    // 建任务并改挂小队，再移出小队
    let issue: Value = s
        .post("/api/issues")
        .json(&json!({ "title": "挂小队任务" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let issue_id = issue["id"].as_str().unwrap().to_string();
    let res = s
        .client
        .patch(format!("{}/api/issues/{issue_id}", s.base))
        .bearer_auth(TOKEN)
        .json(&json!({ "squad_id": squad_id }))
        .send()
        .await
        .unwrap();
    assert!(res.status().is_success());
    let patched: Value = res.json().await.unwrap();
    assert_eq!(patched["squad_id"], squad_id);

    let res = s
        .client
        .patch(format!("{}/api/issues/{issue_id}", s.base))
        .bearer_auth(TOKEN)
        .json(&json!({ "squad_id": null }))
        .send()
        .await
        .unwrap();
    let cleared: Value = res.json().await.unwrap();
    assert!(cleared["squad_id"].is_null());

    // 移出成员、删小队
    let res = s
        .client
        .delete(format!("{}/api/squads/{squad_id}/members/{me}", s.base))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert!(res.status().is_success());
    let res = s
        .client
        .delete(format!("{}/api/squads/{squad_id}", s.base))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 204);

    // 空名字建小队是 400
    let res = s
        .post("/api/squads")
        .json(&json!({ "name": " " }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400);
}

// ---------------------------------------------------------------- 错误码

#[tokio::test]
async fn 服务端启动自带调度器() {
    let base = std::env::temp_dir().join(format!("teamai-server-sched-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let repo = base.join("repo");
    make_repo(&repo);
    let team = Team::bootstrap(
        base.join("t.db"),
        TeamConfig {
            repo,
            worktree_root: base.join("worktrees"),
            ..Default::default()
        },
    )
    .unwrap();
    let agent = team
        .create_agent(Agent::new(
            team.workspace().id,
            "小码",
            "no-such-provider-sched-test",
        ))
        .unwrap();
    let member = team
        .members()
        .unwrap()
        .into_iter()
        .find(|m| m.agent_id == Some(agent.id))
        .expect("智能体应有对应成员");
    let issue = team
        .create_issue(NewIssue::new("等调度器认领").assignee(member.id))
        .unwrap();
    assert!(
        team.runs(issue.id, 5).unwrap().is_empty(),
        "建完还没到调度器，不该有运行"
    );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let handle = tokio::spawn(teamai_server::serve_with_listener(
        team.clone(),
        listener,
        TOKEN,
    ));
    // 调度器第一 tick 立即执行，不用真的等 30 秒
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while team.runs(issue.id, 5).unwrap().is_empty() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "serve_with_listener 启动后调度器应当自动认领排队任务"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    handle.abort();
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn 管理对象写接口() {
    let s = start("admin-write").await;

    let patch = |path: String| {
        s.client
            .patch(format!("{}{path}", s.base))
            .bearer_auth(TOKEN)
    };
    let del = |path: String| {
        s.client
            .delete(format!("{}{path}", s.base))
            .bearer_auth(TOKEN)
    };

    // 智能体：建、改（含状态）、删
    let res = s
        .post("/api/agents")
        .json(&json!({"name": "远程小码", "provider": "mcode", "max_concurrency": 2}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);
    let agent: Value = res.json().await.unwrap();
    let aid = agent["id"].as_str().unwrap().to_string();
    assert_eq!(agent["name"], "远程小码");
    assert_eq!(agent["max_concurrency"], 2);
    let res = patch(format!("/api/agents/{aid}"))
        .json(&json!({"name": "改过", "status": "disabled"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let patched: Value = res.json().await.unwrap();
    assert_eq!(patched["name"], "改过");
    assert_eq!(patched["status"], "disabled");
    assert_eq!(del(format!("/api/agents/{aid}")).send().await.unwrap().status(), 204);

    // 项目：短码大写、可改可删
    let res = s
        .post("/api/projects")
        .json(&json!({"name": "项目一", "key": "p1"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);
    let project: Value = res.json().await.unwrap();
    assert_eq!(project["key"], "P1");
    let pid = project["id"].as_str().unwrap().to_string();
    let res = patch(format!("/api/projects/{pid}"))
        .json(&json!({"name": "项目改了"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    assert_eq!(res.json::<Value>().await.unwrap()["name"], "项目改了");
    assert_eq!(del(format!("/api/projects/{pid}")).send().await.unwrap().status(), 204);

    // 标签
    let res = s
        .post("/api/labels")
        .json(&json!({"name": "紧急", "color": "#ff0000"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);
    let label: Value = res.json().await.unwrap();
    let lid = label["id"].as_str().unwrap().to_string();
    let res = patch(format!("/api/labels/{lid}"))
        .json(&json!({"name": "很急"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    assert_eq!(res.json::<Value>().await.unwrap()["name"], "很急");
    assert_eq!(del(format!("/api/labels/{lid}")).send().await.unwrap().status(), 204);

    // 技能：空正文 400，正常建改删
    let res = s
        .post("/api/skills")
        .json(&json!({"name": "空", "body": "  "}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400, "空正文应当是 400");
    let res = s
        .post("/api/skills")
        .json(&json!({"name": "写码", "body": "只用 Rust"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);
    let skill: Value = res.json().await.unwrap();
    let sid = skill["id"].as_str().unwrap().to_string();
    let res = patch(format!("/api/skills/{sid}"))
        .json(&json!({"enabled": false}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    assert_eq!(res.json::<Value>().await.unwrap()["enabled"], false);
    assert_eq!(del(format!("/api/skills/{sid}")).send().await.unwrap().status(), 204);

    // Autopilot：建、列、触发、改、删
    let res = s
        .post("/api/autopilots")
        .json(&json!({"name": "巡检", "prompt": "看看构建", "trigger": "manual"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);
    let auto: Value = res.json().await.unwrap();
    let aid = auto["id"].as_str().unwrap().to_string();
    let listed: Vec<Value> = s.json_get("/api/autopilots").await;
    assert!(listed.iter().any(|a| a["id"] == aid.as_str()));
    let res = s
        .post(&format!("/api/autopilots/{aid}/fire"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let fired: Value = res.json().await.unwrap();
    assert!(fired["issue_id"].as_str().is_some(), "触发应返回新任务编号：{fired}");
    let res = patch(format!("/api/autopilots/{aid}"))
        .json(&json!({"name": "巡检改", "enabled": false}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let patched: Value = res.json().await.unwrap();
    assert_eq!(patched["name"], "巡检改");
    assert_eq!(patched["enabled"], false);
    assert_eq!(del(format!("/api/autopilots/{aid}")).send().await.unwrap().status(), 204);
}

#[tokio::test]
async fn 非法输入给_4xx_不给_500() {
    let s = start("bad").await;

    assert_eq!(
        s.get("/api/issues/not-an-id").send().await.unwrap().status(),
        400,
        "坏编号应当是 400"
    );
    assert_eq!(
        s.get("/api/issues/iss_0000000000000000")
            .send()
            .await
            .unwrap()
            .status(),
        404,
        "不存在的任务应当是 404"
    );

    let created: Value = s
        .post("/api/issues")
        .json(&json!({"title": "错误码测试"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let id = created["id"].as_str().unwrap().to_string();

    assert_eq!(
        s.post(&format!("/api/issues/{id}/move"))
            .json(&json!({}))
            .send()
            .await
            .unwrap()
            .status(),
        400,
        "既没 state_id 也没 category 应当是 400"
    );

    assert_eq!(
        s.post("/api/permissions/424242/decide")
            .json(&json!({"option_id": "allow-once"}))
            .send()
            .await
            .unwrap()
            .status(),
        404,
        "不存在的权限请求应当是 404"
    );
}
