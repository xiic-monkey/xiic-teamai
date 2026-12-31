//! HTTP API 集成测试：真起服务、真发请求、断言落库与事件。
//!
//! 每个测试用独立临时目录 + 独立 SQLite，互不干扰；
//! 派活那条用 `teamai-acp` 的 fake agent 夹具，因此权限链路是确定性的。

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use futures_util::StreamExt;
use serde_json::{Value, json};
use teamai_core::agent::Agent;
use teamai_core::exec::{Run, RunStatus};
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

    fn patch(&self, path: &str) -> reqwest::RequestBuilder {
        self.client
            .patch(format!("{}{path}", self.base))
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
        std::env::set_var("TEAMAI_PROVIDER_HTTPFAKE", format!("python3 '{script}'"));
    }
}

/// 1:1 私聊夹具：直接输出文本并结束，不走权限卡片。
fn register_chat_provider() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        let script = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../teamai-acp/tests/fixtures/fake_chat_agent.py"
        );
        // SAFETY: 只设置一个测试专用的 provider 名，值为固定脚本路径。
        unsafe {
            std::env::set_var("TEAMAI_PROVIDER_HTTPCHATFAKE", format!("python3 '{script}'"));
        }
    });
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

    let by_key: Vec<Value> = s.json_get("/api/issues?search=%232").await;
    assert_eq!(by_key.len(), 1, "{by_key:?}");
    assert_eq!(by_key[0]["title"], "修导出");

    let project = s.team.projects().unwrap().into_iter().next().unwrap();
    let mut with_project = NewIssue::new("带项目关键词");
    with_project.project_id = Some(project.id);
    let with_project = s.team.create_issue(with_project).unwrap();
    let key = format!("{}-{}", project.key, with_project.number);
    let by_project_key: Vec<Value> = s
        .json_get(&format!("/api/issues?search={key}"))
        .await;
    assert_eq!(by_project_key.len(), 1, "{by_project_key:?}");
    assert_eq!(by_project_key[0]["title"], "带项目关键词");

    let none: Vec<Value> = s.json_get("/api/issues?search=不存在的关键词").await;
    assert!(none.is_empty());

    let label = s.team.create_label("紧急", "#ff0000").unwrap();
    s.team
        .create_issue(NewIssue::new("带标签搜索").label(label.id))
        .unwrap();
    let by_label: Vec<Value> = s
        .json_get("/api/issues?search=%E7%B4%A7%E6%80%A5")
        .await;
    assert_eq!(by_label.len(), 1, "{by_label:?}");
    assert_eq!(by_label[0]["title"], "带标签搜索");

    let named_project = s
        .team
        .create_project(teamai_core::project::Project::new(
            s.team.workspace().id,
            "关键词项目",
            "KW",
        ))
        .unwrap();
    let mut in_named = NewIssue::new("挂名项目任务");
    in_named.project_id = Some(named_project.id);
    s.team.create_issue(in_named).unwrap();
    let by_project_name: Vec<Value> = s
        .json_get("/api/issues?search=%E5%85%B3%E9%94%AE%E8%AF%8D%E9%A1%B9%E7%9B%AE")
        .await;
    assert_eq!(by_project_name.len(), 1, "{by_project_name:?}");
    assert_eq!(by_project_name[0]["title"], "挂名项目任务");

    let assignee = s
        .team
        .create_member(
            "搜索小码",
            None,
            teamai_core::org::Role::Member,
        )
        .unwrap();
    let mut assigned = NewIssue::new("负责人搜索任务");
    assigned.assignee = Some(assignee.id);
    s.team.create_issue(assigned).unwrap();
    let by_assignee: Vec<Value> = s
        .client
        .get(format!("{}/api/issues", s.base))
        .bearer_auth(TOKEN)
        .query(&[("search", "搜索小码")])
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(by_assignee.len(), 1, "{by_assignee:?}");
    assert_eq!(by_assignee[0]["title"], "负责人搜索任务");

    let squad = s
        .team
        .create_squad(teamai_core::org::Squad::new(
            s.team.workspace().id,
            "搜索小队",
        ))
        .unwrap();
    let mut in_squad = NewIssue::new("小队搜索任务");
    in_squad.squad_id = Some(squad.id);
    s.team.create_issue(in_squad).unwrap();
    let by_squad: Vec<Value> = s
        .client
        .get(format!("{}/api/issues", s.base))
        .bearer_auth(TOKEN)
        .query(&[("search", "搜索小队")])
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(by_squad.len(), 1, "{by_squad:?}");
    assert_eq!(by_squad[0]["title"], "小队搜索任务");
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
    let permission_logs: Vec<Value> = s
        .json_get(&format!("/api/runs/{run_id}/logs?kind=permission"))
        .await;
    assert!(!permission_logs.is_empty(), "按类型过滤后仍应有权限日志");
    assert!(
        permission_logs.iter().all(|l| l["kind"] == "permission"),
        "{permission_logs:?}"
    );
    let bad_kind = s
        .client
        .get(format!("{}/api/runs/{run_id}/logs?kind=not-a-kind", s.base))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(bad_kind.status(), 400);
}

#[tokio::test]
async fn 运行中评论_at_智能体_接口返回已排队() {
    let s = start("comment-followup").await;
    let agent = s
        .team
        .create_agent(Agent::new(s.team.workspace().id, "小码", "httpfake"))
        .unwrap();
    let created: Value = s
        .post("/api/issues")
        .json(&json!({"title": "运行中追加消息"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let issue_id = created["id"].as_str().unwrap().to_string();
    let issue_pk: IssueId = issue_id.parse().unwrap();

    let mut run = Run::new(s.team.workspace().id, issue_pk, agent.id);
    run.status = RunStatus::Running;
    s.team.store().insert_run(&run).unwrap();

    let res = s
        .post(&format!("/api/issues/{issue_id}/comments"))
        .json(&json!({"body": "@小码 运行中追加：补个测试"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["relayed_to"], json!([]), "不应在运行中再并发派一条");
    assert_eq!(body["queued_to"], json!(["小码"]), "应当返回已排队的智能体");
    assert_eq!(
        s.team
            .store()
            .pending_followups(issue_pk, agent.id)
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn 失败运行可经接口重试() {
    let s = start("run-retry").await;
    let agent = s
        .team
        .create_agent(Agent::new(s.team.workspace().id, "重试码", "httpfake"))
        .unwrap();
    let issue = s.team.create_issue(NewIssue::new("可重试任务")).unwrap();

    let mut failed = Run::new(s.team.workspace().id, issue.id, agent.id);
    failed.status = RunStatus::Failed;
    failed.error = Some("上次失败".into());
    failed.ended_at = Some(teamai_core::time::now_ms());
    s.team.store().insert_run(&failed).unwrap();

    let res = s
        .post(&format!("/api/runs/{}/retry", failed.id))
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 202, "重试应当立即受理");
    let body: Value = res.json().await.unwrap();
    let new_run = body["run_id"].as_str().expect("应当返回新运行编号").to_string();
    assert_ne!(new_run, failed.id.to_string());

    let runs: Vec<Value> = s
        .json_get(&format!("/api/issues/{}/runs", issue.id))
        .await;
    assert!(
        runs.iter().any(|r| r["id"] == json!(new_run)),
        "新运行应当已经落库：{runs:?}"
    );

    let mut succeeded = Run::new(s.team.workspace().id, issue.id, agent.id);
    succeeded.status = RunStatus::Succeeded;
    succeeded.ended_at = Some(teamai_core::time::now_ms());
    s.team.store().insert_run(&succeeded).unwrap();
    let res = s
        .post(&format!("/api/runs/{}/retry", succeeded.id))
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400, "成功运行不能重试");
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

#[tokio::test]
async fn 订阅通知按成员归属收件箱并支持未读与删除() {
    let s = start("subscriptions").await;
    let alice = s
        .team
        .create_member(
            "alice",
            Some("sub-alice@example.com".into()),
            teamai_core::org::Role::Member,
        )
        .unwrap();
    let token: Value = s
        .post("/api/tokens")
        .json(&json!({"member_id": alice.id.to_string(), "name": "subscription"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let alice_token = token["token"].as_str().unwrap().to_string();
    let alice_req = |method: reqwest::Method, path: &str| {
        s.client
            .request(method, format!("{}{path}", s.base))
            .header("Authorization", format!("Bearer {alice_token}"))
    };

    let created: Value = s
        .post("/api/issues")
        .json(&json!({"title": "订阅通知测试"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let issue_id = created["id"].as_str().unwrap().to_string();

    let state: Value = alice_req(
        reqwest::Method::GET,
        &format!("/api/issues/{issue_id}/subscription"),
    )
    .send()
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(state["subscribed"], false);
    assert_eq!(state["subscribers"].as_array().unwrap().len(), 1);

    let state: Value = alice_req(
        reqwest::Method::POST,
        &format!("/api/issues/{issue_id}/subscribe"),
    )
    .json(&json!({}))
    .send()
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(state["subscribed"], true);
    assert_eq!(state["subscribers"].as_array().unwrap().len(), 2);

    let res = s
        .post(&format!("/api/issues/{issue_id}/comments"))
        .json(&json!({"body": "请关注这条任务的进展"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);

    let items: Vec<Value> = alice_req(reqwest::Method::GET, "/api/inbox?unread_only=1")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let subscribed = items
        .iter()
        .find(|item| item["kind"] == "subscribed")
        .expect("订阅者应收到评论通知");
    let item_id = subscribed["id"].as_str().unwrap().to_string();
    assert!(
        subscribed["title"]
            .as_str()
            .unwrap()
            .contains("评论了")
    );

    let res = alice_req(
        reqwest::Method::POST,
        &format!("/api/inbox/{item_id}/read"),
    )
    .json(&json!({}))
    .send()
    .await
    .unwrap();
    assert_eq!(res.status(), 204);
    let res = alice_req(
        reqwest::Method::POST,
        &format!("/api/inbox/{item_id}/unread"),
    )
    .json(&json!({}))
    .send()
    .await
    .unwrap();
    assert_eq!(res.status(), 204);
    let unread: Vec<Value> = alice_req(reqwest::Method::GET, "/api/inbox?unread_only=1")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(unread.iter().any(|item| item["id"] == item_id));

    let res = alice_req(reqwest::Method::DELETE, &format!("/api/inbox/{item_id}"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 204);
    let items: Vec<Value> = alice_req(reqwest::Method::GET, "/api/inbox")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(items.iter().all(|item| item["id"] != item_id));

    // 退订后不再收到订阅通知；重新订阅后再清理已读。
    let state: Value = alice_req(
        reqwest::Method::DELETE,
        &format!("/api/issues/{issue_id}/subscribe"),
    )
    .send()
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(state["subscribed"], false);
    let res = s
        .post(&format!("/api/issues/{issue_id}/comments"))
        .json(&json!({"body": "退订后的评论"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);
    let items: Vec<Value> = alice_req(reqwest::Method::GET, "/api/inbox")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(items.iter().all(|item| item["kind"] != "subscribed"));

    alice_req(
        reqwest::Method::POST,
        &format!("/api/issues/{issue_id}/subscribe"),
    )
    .json(&json!({}))
    .send()
    .await
    .unwrap();
    s.post(&format!("/api/issues/{issue_id}/comments"))
        .json(&json!({"body": "重新订阅后的评论"}))
        .send()
        .await
        .unwrap();
    let items: Vec<Value> = alice_req(reqwest::Method::GET, "/api/inbox?unread_only=1")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let item_id = items
        .iter()
        .find(|item| item["kind"] == "subscribed")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    alice_req(
        reqwest::Method::POST,
        &format!("/api/inbox/{item_id}/read"),
    )
    .json(&json!({}))
    .send()
    .await
    .unwrap();
    let cleared: Value = alice_req(reqwest::Method::POST, "/api/inbox/clear_read")
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(cleared["removed"], 1);
    let items: Vec<Value> = alice_req(reqwest::Method::GET, "/api/inbox")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(items.is_empty());
}

#[tokio::test]
async fn 状态库与项目工作流接口支持增删并限制管理员() {
    let s = start("workflow").await;

    // 新建状态列
    let res = s
        .post("/api/states")
        .json(&json!({"name": "评审中", "category": "in_review", "color": "#123456"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);
    let state: Value = res.json().await.unwrap();
    let custom_state_id = state["id"].as_str().unwrap().to_string();
    assert_eq!(state["name"], "评审中");
    assert_eq!(state["category"], "in_review");
    assert_eq!(state["color"], "#123456");

    let res = s
        .post("/api/states")
        .json(&json!({"name": "评审中", "category": "done"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400, "重名应被拒绝");
    let res = s
        .post("/api/states")
        .json(&json!({"name": "怪类别", "category": "unknown"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400, "未知类别应被拒绝");
    let res = s
        .post("/api/states")
        .json(&json!({"name": "怪颜色", "category": "todo", "color": "red"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400, "非法颜色应被拒绝");

    // 普通成员只读：状态与项目工作流的写操作均 403。
    let alice = s
        .team
        .create_member(
            "alice",
            Some("workflow-alice@example.com".into()),
            teamai_core::org::Role::Member,
        )
        .unwrap();
    let token: Value = s
        .post("/api/tokens")
        .json(&json!({"member_id": alice.id.to_string(), "name": "workflow"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let alice_token = token["token"].as_str().unwrap().to_string();
    let alice_req = |method: reqwest::Method, path: &str| {
        s.client
            .request(method, format!("{}{path}", s.base))
            .header("Authorization", format!("Bearer {alice_token}"))
    };
    let res = alice_req(reqwest::Method::GET, "/api/states")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let res = alice_req(reqwest::Method::POST, "/api/states")
        .json(&json!({"name": "成员新建", "category": "todo"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 403);

    let project = s
        .team
        .create_project(teamai_core::project::Project::new(
            s.team.workspace().id,
            "工作流项目",
            "WFLOW",
        ))
        .unwrap();
    let path = format!("/api/projects/{}/workflow", project.id);
    let workflow: Value = s
        .get(&path)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(workflow["custom"], false);
    let states = s.team.states().unwrap();

    let mut ids: Vec<String> = Vec::new();
    for category in teamai_core::workflow::StateCategory::ALL {
        let chosen = if category == teamai_core::workflow::StateCategory::InReview {
            custom_state_id.clone()
        } else {
            states
                .iter()
                .find(|state| state.category == category)
                .unwrap()
                .id
                .to_string()
        };
        ids.push(chosen);
    }
    let body = json!({"state_ids": ids});

    let res = alice_req(reqwest::Method::GET, &path)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let res = alice_req(reqwest::Method::PUT, &path)
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 403);

    let res = s
        .client
        .put(format!("{}{path}", s.base))
        .bearer_auth(TOKEN)
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let workflow: Value = res.json().await.unwrap();
    assert_eq!(workflow["custom"], true);
    assert_eq!(workflow["states"].as_array().unwrap().len(), 6);
    assert_eq!(
        workflow["states"][3]["id"].as_str().unwrap(),
        custom_state_id
    );

    // 被项目工作流引用的状态列不能删除。
    let res = s
        .client
        .delete(format!("{}/api/states/{custom_state_id}", s.base))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 409);

    let res = s
        .client
        .delete(format!("{}{path}", s.base))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let reset: Value = res.json().await.unwrap();
    assert_eq!(reset["custom"], false);

    let res = s
        .client
        .delete(format!("{}/api/states/{custom_state_id}", s.base))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 204);
    let res = s
        .client
        .delete(format!("{}/api/states/{custom_state_id}", s.base))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 404);
}

#[tokio::test]
async fn 批量编辑与撤销保护后续修改() {
    let s = start("batches").await;
    let alice = s
        .team
        .create_member(
            "alice",
            Some("batch-alice@example.com".into()),
            teamai_core::org::Role::Member,
        )
        .unwrap();
    let label = s.team.create_label("热点", "#ff0000").unwrap();
    let mut ids = Vec::new();
    for title in ["批量甲", "批量乙"] {
        let res = s
            .post("/api/issues")
            .json(&json!({"title": title}))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 201);
        let created: Value = res.json().await.unwrap();
        ids.push(created["id"].as_str().unwrap().to_string());
    }

    let res = s
        .post("/api/issues/batch")
        .json(&json!({
            "issue_ids": ids,
            "state_id": "done",
            "priority": "high",
            "assignee": alice.name,
            "stage": 2,
            "add_labels": [label.name],
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);
    let batch: Value = res.json().await.unwrap();
    let batch_id = batch["id"].as_str().unwrap().to_string();
    assert!(batch_id.starts_with("bat_"));
    assert_eq!(batch["issue_count"], 2);
    assert!(batch["undone_at"].is_null());

    for id in &ids {
        let issue: Value = s.json_get(&format!("/api/issues/{id}")).await;
        assert_eq!(issue["priority"], "high");
        assert_eq!(issue["assignee"], alice.id.to_string());
        assert_eq!(issue["stage"], 2);
        let labels: Vec<String> = issue["labels"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_str().unwrap().to_string())
            .collect();
        assert!(labels.contains(&label.id.to_string()));
    }

    let latest: Value = s.json_get("/api/issue-batches/latest").await;
    assert_eq!(latest["id"], batch_id);
    let listed: Value = s.json_get("/api/issue-batches?limit=10").await;
    assert!(
        listed["batches"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["id"] == batch_id)
    );

    let undone: Value = s
        .post(&format!("/api/issue-batches/{batch_id}/undo"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(undone["undone_at"].is_number());
    assert_eq!(undone["undone_by"], s.team.me().id.to_string());

    for id in &ids {
        let issue: Value = s.json_get(&format!("/api/issues/{id}")).await;
        assert_eq!(issue["priority"], "none");
        assert!(issue["assignee"].is_null());
        assert!(issue["stage"].is_null());
        assert!(issue["labels"].as_array().unwrap().is_empty());
    }
    assert_eq!(
        s.post(&format!("/api/issue-batches/{batch_id}/undo"))
            .send()
            .await
            .unwrap()
            .status(),
        409
    );

    // 新批次改优先级后，有人又单独改了这个字段：整批撤销拒绝。
    let second: Value = s
        .post("/api/issues/batch")
        .json(&json!({"issue_ids": [ids[0]], "priority": "high"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let res = s
        .patch(&format!("/api/issues/{}", ids[0]))
        .json(&json!({"priority": "low"}))
        .send()
        .await
        .unwrap();
    assert!(res.status().is_success());
    assert_eq!(
        s.post(&format!(
            "/api/issue-batches/{}/undo",
            second["id"].as_str().unwrap()
        ))
        .send()
        .await
        .unwrap()
        .status(),
        409
    );
    let issue: Value = s.json_get(&format!("/api/issues/{}", ids[0])).await;
    assert_eq!(issue["priority"], "low");

    // viewer 只读：批量写入被拒。
    let viewer = s
        .team
        .create_member(
            "viewer",
            Some("batch-viewer@example.com".into()),
            teamai_core::org::Role::Viewer,
        )
        .unwrap();
    let token: Value = s
        .post("/api/tokens")
        .json(&json!({"member_id": viewer.id.to_string(), "name": "batch"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let member_token = token["token"].as_str().unwrap();
    let res = s
        .client
        .post(format!("{}/api/issues/batch", s.base))
        .header("Authorization", format!("Bearer {member_token}"))
        .json(&json!({"issue_ids": ids, "priority": "urgent"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 403);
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
        .json(&json!({
            "name": "远程小码",
            "provider": "mcode",
            "model": "demo",
            "thinking_level": " high ",
            "mcp_config": {
                "mcpServers": {
                    "local": {"command": "echo", "args": ["hi"]}
                }
            },
            "max_concurrency": 2
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);
    let agent: Value = res.json().await.unwrap();
    let aid = agent["id"].as_str().unwrap().to_string();
    assert_eq!(agent["name"], "远程小码");
    assert_eq!(agent["max_concurrency"], 2);
    assert_eq!(agent["model"], "demo");
    assert_eq!(agent["thinking_level"], "high");
    assert_eq!(
        agent["mcp_config"]["mcpServers"]["local"]["command"],
        "echo"
    );
    let res = patch(format!("/api/agents/{aid}"))
        .json(&json!({
            "name": "改过",
            "thinking_level": "low",
            "mcp_config": {
                "mcpServers": {
                    "remote": {"url": "https://example.com/mcp"}
                }
            },
            "status": "disabled"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let patched: Value = res.json().await.unwrap();
    assert_eq!(patched["name"], "改过");
    assert_eq!(patched["status"], "disabled");
    assert_eq!(patched["thinking_level"], "low");
    assert_eq!(
        patched["mcp_config"]["mcpServers"]["remote"]["url"],
        "https://example.com/mcp"
    );
    let bad_mcp = s
        .post("/api/agents")
        .json(&json!({
            "name": "坏MCP",
            "provider": "mcode",
            "mcp_config": {"mcpServers": {"x": {"transport": "stdio"}}}
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_mcp.status(), 400, "非法 MCP 配置应当是 400");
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

    // 项目文档：空正文 400，正常建改查删
    let doc_url = format!("/api/projects/{pid}/docs");
    let res = s
        .post(&doc_url)
        .json(&json!({"title": "空", "body": "  "}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400, "空正文应当是 400");
    let res = s
        .post(&doc_url)
        .json(&json!({"title": "架构说明", "body": "前端只读 SQLite"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);
    let doc: Value = res.json().await.unwrap();
    let did = doc["id"].as_str().unwrap().to_string();
    let docs: Vec<Value> = s.json_get(&doc_url).await;
    assert_eq!(docs.len(), 1);
    assert_eq!(docs[0]["title"], "架构说明");
    let one: Value = s
        .json_get(&format!("{doc_url}/{did}"))
        .await;
    assert_eq!(one["body"], "前端只读 SQLite");
    let res = patch(format!("{doc_url}/{did}"))
        .json(&json!({"title": "架构与约定"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let edited: Value = res.json().await.unwrap();
    assert_eq!(edited["title"], "架构与约定");
    assert_eq!(del(format!("{doc_url}/{did}")).send().await.unwrap().status(), 204);
    let docs: Vec<Value> = s.json_get(&doc_url).await;
    assert!(docs.is_empty());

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
    let disabled: Vec<Value> = s.json_get("/api/autopilots?enabled=false").await;
    assert_eq!(disabled.len(), 1);
    assert_eq!(disabled[0]["name"], "巡检改");
    let enabled: Vec<Value> = s.json_get("/api/autopilots?enabled=true").await;
    assert!(enabled.is_empty(), "{enabled:?}");
    let manual: Vec<Value> = s.json_get("/api/autopilots?trigger=manual").await;
    assert_eq!(manual.len(), 1);
    let cron: Vec<Value> = s.json_get("/api/autopilots?trigger=cron").await;
    assert!(cron.is_empty(), "{cron:?}");
    let bad = s
        .client
        .get(format!("{}/api/autopilots?trigger=bad", s.base))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), 400);
    let bad_enabled = s
        .client
        .get(format!("{}/api/autopilots?enabled=maybe", s.base))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(bad_enabled.status(), 400);
    assert_eq!(del(format!("/api/autopilots/{aid}")).send().await.unwrap().status(), 204);
}

#[tokio::test]
async fn webhook_按每台密钥触发无需主令牌() {
    let s = start("webhook").await;
    let res = s
        .post("/api/autopilots")
        .json(&json!({
            "name": "外部通知",
            "prompt": "处理外部事件",
            "trigger": "webhook"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);
    let auto: Value = res.json().await.unwrap();
    let aid = auto["id"].as_str().unwrap().to_string();
    let secret = auto["webhook_secret"]
        .as_str()
        .expect("webhook 触发器应自动生成密钥")
        .to_string();
    let url = format!("{}/webhooks/autopilots/{aid}", s.base);

    // 不带主令牌、不带密钥 → 403
    let res = s.client.post(&url).send().await.unwrap();
    assert_eq!(res.status(), 403);
    // 错误密钥 → 403
    let res = s
        .client
        .post(&url)
        .header("X-Teamai-Secret", "wrong-secret")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 403);
    // 正确密钥 → 建任务
    let res = s
        .client
        .post(&url)
        .header("X-Teamai-Secret", &secret)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let fired: Value = res.json().await.unwrap();
    assert_eq!(fired["ok"], true);
    let issue_id = fired["issue_id"].as_str().expect("应返回新任务编号");
    let issue: IssueId = issue_id.parse().unwrap();
    assert!(s.team.issue(issue).unwrap().title.contains("外部通知"));

    // 查询串里的密钥也能用
    let res = s
        .client
        .post(format!("{url}?secret={secret}"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);

    // 停用后拒绝
    let res = s
        .client
        .patch(format!("{}/api/autopilots/{aid}", s.base))
        .bearer_auth(TOKEN)
        .json(&json!({"enabled": false}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let res = s
        .client
        .post(&url)
        .header("X-Teamai-Secret", &secret)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400);
}

#[tokio::test]
async fn 成员与邀请写接口() {
    let s = start("members").await;

    // 直接加成员
    let res = s
        .post("/api/members")
        .json(&json!({"name": "小王", "email": " Wang@Example.com ", "role": "member"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);
    let wang: Value = res.json().await.unwrap();
    assert_eq!(wang["name"], "小王");
    assert_eq!(wang["email"], "wang@example.com");
    let mid = wang["id"].as_str().unwrap().to_string();

    let got: Value = s.json_get(&format!("/api/members/{mid}")).await;
    assert_eq!(got["name"], "小王");
    let all: Vec<Value> = s.json_get("/api/members").await;
    assert!(all.iter().any(|m| m["id"] == mid.as_str()));

    let res = s
        .client
        .patch(format!("{}/api/members/{mid}", s.base))
        .bearer_auth(TOKEN)
        .json(&json!({"name": "王工", "role": "admin"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let edited: Value = res.json().await.unwrap();
    assert_eq!(edited["name"], "王工");
    assert_eq!(edited["role"], "admin");

    // 重复邮箱 400
    let res = s
        .post("/api/members")
        .json(&json!({"name": "重复", "email": "wang@example.com"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400);

    // 邀请、列表、接受
    let res = s
        .post("/api/invitations")
        .json(&json!({"email": "guest@example.com", "role": "viewer"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);
    let inv: Value = res.json().await.unwrap();
    assert_eq!(inv["status"], "pending");
    let inv_id = inv["id"].as_str().unwrap().to_string();
    let invs: Vec<Value> = s.json_get("/api/invitations").await;
    assert!(invs.iter().any(|i| i["id"] == inv_id.as_str()));

    let res = s
        .client
        .post(format!("{}/api/invitations/{inv_id}/accept", s.base))
        .bearer_auth(TOKEN)
        .json(&json!({"name": "访客"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);
    let guest: Value = res.json().await.unwrap();
    assert_eq!(guest["email"], "guest@example.com");
    assert_eq!(guest["role"], "viewer");

    // 再发一条并撤销
    let res = s
        .post("/api/invitations")
        .json(&json!({"email": "temp@example.com"}))
        .send()
        .await
        .unwrap();
    let temp: Value = res.json().await.unwrap();
    let temp_id = temp["id"].as_str().unwrap().to_string();
    let res = s
        .client
        .post(format!("{}/api/invitations/{temp_id}/revoke", s.base))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    assert_eq!(res.json::<Value>().await.unwrap()["status"], "revoked");

    // 删除成员
    let res = s
        .client
        .delete(format!("{}/api/members/{mid}", s.base))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 204);
    assert_eq!(
        s.get(&format!("/api/members/{mid}"))
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
}

#[tokio::test]
async fn 集成渠道与pr回链接口() {
    let s = start("integrations").await;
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

    // 集成
    let res = s
        .post("/api/integrations")
        .json(&json!({"name": "GitHub", "kind": "github", "base_url": "https://api.github.com"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);
    let it: Value = res.json().await.unwrap();
    let it_id = it["id"].as_str().unwrap().to_string();
    assert_eq!(it["kind"], "github");
    let list: Vec<Value> = s.json_get("/api/integrations").await;
    assert_eq!(list.len(), 1);
    let res = patch(format!("/api/integrations/{it_id}"))
        .json(&json!({"name": "GitHub 企业", "enabled": false}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let edited: Value = res.json().await.unwrap();
    assert_eq!(edited["name"], "GitHub 企业");
    assert_eq!(edited["enabled"], false);
    let disabled: Vec<Value> = s.json_get("/api/integrations?enabled=false").await;
    assert_eq!(disabled.len(), 1);
    assert_eq!(disabled[0]["name"], "GitHub 企业");
    let enabled: Vec<Value> = s.json_get("/api/integrations?enabled=true").await;
    assert!(enabled.is_empty(), "{enabled:?}");
    let gitlab: Vec<Value> = s.json_get("/api/integrations?kind=gitlab").await;
    assert!(gitlab.is_empty(), "{gitlab:?}");
    let github: Vec<Value> = s.json_get("/api/integrations?kind=github").await;
    assert_eq!(github.len(), 1);
    let bad_kind = s
        .client
        .get(format!("{}/api/integrations?kind=bad", s.base))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(bad_kind.status(), 400);
    let res = s
        .post("/api/integrations")
        .json(&json!({"name": "坏", "kind": "github", "config": [1]}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400);

    // 渠道
    let res = s
        .post("/api/channels")
        .json(&json!({"name": "研发群", "kind": "slack", "room": "#dev"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);
    let ch: Value = res.json().await.unwrap();
    let ch_id = ch["id"].as_str().unwrap().to_string();
    assert_eq!(ch["room"], "#dev");
    let res = patch(format!("/api/channels/{ch_id}"))
        .json(&json!({"enabled": true, "room": ""}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let edited: Value = res.json().await.unwrap();
    assert_eq!(edited["enabled"], true);
    assert_eq!(edited["room"], Value::Null);
    let list: Vec<Value> = s.json_get("/api/channels").await;
    assert_eq!(list.len(), 1);
    let enabled: Vec<Value> = s.json_get("/api/channels?enabled=true").await;
    assert_eq!(enabled.len(), 1);
    let disabled: Vec<Value> = s.json_get("/api/channels?enabled=false").await;
    assert!(disabled.is_empty(), "{disabled:?}");
    let slack: Vec<Value> = s.json_get("/api/channels?kind=slack").await;
    assert_eq!(slack.len(), 1);
    let feishu: Vec<Value> = s.json_get("/api/channels?kind=feishu").await;
    assert!(feishu.is_empty(), "{feishu:?}");
    let bad_channel_kind = s
        .client
        .get(format!("{}/api/channels?kind=bad", s.base))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(bad_channel_kind.status(), 400);

    // 建任务并挂 PR 回链
    let res = s
        .post("/api/issues")
        .json(&json!({"title": "PR 任务"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);
    let issue: Value = res.json().await.unwrap();
    let iid = issue["id"].as_str().unwrap().to_string();
    let res = s
        .post(&format!("/api/issues/{iid}/pull_requests"))
        .json(&json!({
            "provider": "github",
            "number": 12,
            "url": "https://github.com/a/b/pull/12",
            "integration_id": it_id,
            "head": "feat",
            "base": "main"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);
    let pr: Value = res.json().await.unwrap();
    let pr_id = pr["id"].as_str().unwrap().to_string();
    let prs: Vec<Value> = s.json_get(&format!("/api/issues/{iid}/pull_requests")).await;
    assert_eq!(prs.len(), 1);
    assert_eq!(prs[0]["status"], "open");
    let res = patch(format!("/api/issues/{iid}/pull_requests/{pr_id}"))
        .json(&json!({"status": "merged"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    assert_eq!(res.json::<Value>().await.unwrap()["status"], "merged");
    assert_eq!(
        del(format!("/api/issues/{iid}/pull_requests/{pr_id}"))
            .send()
            .await
            .unwrap()
            .status(),
        204
    );
    assert!(
        s.json_get::<Vec<Value>>(&format!("/api/issues/{iid}/pull_requests"))
            .await
            .is_empty()
    );

    assert_eq!(del(format!("/api/integrations/{it_id}")).send().await.unwrap().status(), 204);
    assert_eq!(del(format!("/api/channels/{ch_id}")).send().await.unwrap().status(), 204);
}

#[tokio::test]
async fn 用量分析接口() {
    let s = start("usage").await;
    let ws = s.team.workspace().id;
    let agent = s
        .team
        .create_agent(Agent::new(ws, "小码", "mcode"))
        .unwrap();
    let issue = s.team.create_issue(NewIssue::new("跑过的任务")).unwrap();
    let mut run = teamai_core::exec::Run::new(ws, issue.id, agent.id);
    run.usage = teamai_core::usage::Usage {
        input_tokens: 12,
        output_tokens: 8,
        cost_ticks: 50,
        ..Default::default()
    };
    s.team.store().insert_run(&run).unwrap();

    let agents: Vec<Value> = s.json_get("/api/usage/agents").await;
    assert_eq!(agents.len(), 1);
    assert_eq!(agents[0]["name"], "小码");
    assert_eq!(agents[0]["usage"]["input_tokens"], 12);
    assert_eq!(agents[0]["usage"]["output_tokens"], 8);
    assert_eq!(agents[0]["usage"]["cost_ticks"], 50);

    let issues: Vec<Value> = s.json_get("/api/usage/issues?limit=5").await;
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0]["issue_id"], issue.id.to_string());
    assert_eq!(issues[0]["title"], "跑过的任务");
    assert_eq!(issues[0]["usage"]["input_tokens"], 12);

    let one: Value = s
        .json_get(&format!("/api/usage/issues/{}", issue.id))
        .await;
    assert_eq!(one["output_tokens"], 8);
    assert_eq!(
        s.get("/api/usage/issues/iss_0000000000000000")
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
}

#[tokio::test]
async fn 任务关系与被阻塞接口() {
    let s = start("relations").await;
    let a: Value = s
        .post("/api/issues")
        .json(&json!({"title": "前置"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let b: Value = s
        .post("/api/issues")
        .json(&json!({"title": "被阻塞"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let aid = a["id"].as_str().unwrap().to_string();
    let bid = b["id"].as_str().unwrap().to_string();

    let res = s
        .post(&format!("/api/issues/{aid}/relations"))
        .json(&json!({"to": bid, "kind": "blocks"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);
    let rel: Value = res.json().await.unwrap();
    assert_eq!(rel["kind"], "blocks");

    let rels_a: Vec<Value> = s.json_get(&format!("/api/issues/{aid}/relations")).await;
    assert_eq!(rels_a.len(), 1);
    let rels_b: Vec<Value> = s.json_get(&format!("/api/issues/{bid}/relations")).await;
    assert_eq!(rels_b[0]["kind"], "blocked_by");
    let blockers: Vec<Value> = s.json_get(&format!("/api/issues/{bid}/blockers")).await;
    assert_eq!(blockers, vec![json!(aid)]);

    let res = s
        .post(&format!("/api/issues/{aid}/relations"))
        .json(&json!({"to": aid, "kind": "relates"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400);

    let res = s
        .client
        .delete(format!(
            "{}/api/issues/{aid}/relations/{bid}?kind=blocks",
            s.base
        ))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 204);
    let blockers: Vec<Value> = s.json_get(&format!("/api/issues/{bid}/blockers")).await;
    assert!(blockers.is_empty());
}

async fn create_stage_child(
    s: &Served,
    parent: &str,
    title: &str,
    stage: Value,
) -> reqwest::Response {
    s.post("/api/issues")
        .json(&json!({
            "title": title,
            "parent": parent,
            "stage": stage,
        }))
        .send()
        .await
        .unwrap()
}

#[tokio::test]
async fn 子任务阶段接口支持创建修改分组与隐式阻塞() {
    let s = start("stage").await;
    let parent: Value = s
        .post("/api/issues")
        .json(&json!({"title": "父任务"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let pid = parent["id"].as_str().unwrap().to_string();

    let stage1_res = create_stage_child(&s, &pid, "阶段一", json!(1)).await;
    assert_eq!(stage1_res.status(), 201);
    let stage1: Value = stage1_res.json().await.unwrap();
    assert_eq!(stage1["stage"], 1);
    let stage1_id = stage1["id"].as_str().unwrap().to_string();

    let stage2: Value = create_stage_child(&s, &pid, "阶段二", json!(2))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(stage2["stage"], 2);
    let stage2_id = stage2["id"].as_str().unwrap().to_string();

    let loose: Value = create_stage_child(&s, &pid, "未分阶段", Value::Null)
        .await
        .json()
        .await
        .unwrap();
    assert!(loose["stage"].is_null());

    let bad = create_stage_child(&s, &pid, "非法阶段", json!(0)).await;
    assert_eq!(bad.status(), 400);

    let blocked: Vec<Value> = s.json_get("/api/issues?blocked=1").await;
    let blocked_ids: Vec<&str> = blocked
        .iter()
        .filter_map(|issue| issue["id"].as_str())
        .collect();
    assert_eq!(blocked_ids, vec![stage2_id.as_str()]);

    let children: Vec<Value> = s
        .json_get(&format!("/api/issues/{pid}/subtasks"))
        .await;
    let stage_values: Vec<&Value> = children
        .iter()
        .map(|child| &child["stage"])
        .collect();
    assert_eq!(stage_values, vec![&json!(1), &json!(2), &json!(null)]);

    // 通过 PATCH 传 null 清除 stage；非法负数保持 400。
    let res = s
        .patch(&format!("/api/issues/{stage2_id}"))
        .json(&json!({"stage": null}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let cleared: Value = res.json().await.unwrap();
    assert!(cleared["stage"].is_null());
    let res = s
        .patch(&format!("/api/issues/{stage2_id}"))
        .json(&json!({"stage": -1}))
        .send()
        .await
        .unwrap();
    assert!(
        res.status().is_client_error(),
        "非法 stage 应被 4xx 拒绝：{}",
        res.status()
    );

    // 阶段一完成后，不再有隐式阻塞。
    let res = s
        .post(&format!("/api/issues/{stage1_id}/move"))
        .json(&json!({"category": "done"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let blocked: Vec<Value> = s.json_get("/api/issues?blocked=1").await;
    assert!(blocked.is_empty(), "{blocked:?}");
}

#[tokio::test]
async fn 保存视图接口支持共享权限乐观锁与套用视图() {
    let s = start("views").await;
    let viewer = s
        .team
        .create_member(
            "访客",
            Some("viewer@example.com".into()),
            teamai_core::org::Role::Viewer,
        )
        .unwrap();
    let member = s
        .team
        .create_member(
            "成员",
            Some("member@example.com".into()),
            teamai_core::org::Role::Member,
        )
        .unwrap();
    let admin = s
        .team
        .create_member(
            "管理员",
            Some("admin@example.com".into()),
            teamai_core::org::Role::Admin,
        )
        .unwrap();
    let mut tokens = Vec::new();
    for m in [&viewer, &member, &admin] {
        let res = s
            .post("/api/tokens")
            .json(&json!({"member_id": m.id.to_string(), "name": "view-test"}))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 201);
        let payload: Value = res.json().await.unwrap();
        tokens.push(payload["token"].as_str().unwrap().to_string());
    }
    let viewer_token = &tokens[0];
    let member_token = &tokens[1];
    let admin_token = &tokens[2];
    let req = |method: reqwest::Method, path: &str, token: &str| {
        s.client
            .request(method, format!("{}{path}", s.base))
            .header("Authorization", format!("Bearer {token}"))
    };

    let mine: Value = s
        .post("/api/issues")
        .json(&json!({"title": "成员的任务", "assignee": member.id.to_string()}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    s.post("/api/issues")
        .json(&json!({"title": "其他人的任务"}))
        .send()
        .await
        .unwrap();

    // 成员可以创建私有视图，query 里的 me 按请求者身份解析。
    let res = req(reqwest::Method::POST, "/api/views", member_token)
        .json(&json!({
            "name": "我的视图",
            "scope_type": "workspace",
            "visibility": "private",
            "query": {"assigneeFilters": ["me"]},
            "display": {"viewMode": "list"}
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);
    let view: Value = res.json().await.unwrap();
    let view_id = view["id"].as_str().unwrap().to_string();
    assert_eq!(view["owner_id"], member.id.to_string());
    assert_eq!(view["visibility"], "private");

    // 私有视图对其他人 404。
    let res = req(
        reqwest::Method::GET,
        &format!("/api/views/{view_id}"),
        TOKEN,
    )
    .send()
    .await
    .unwrap();
    assert_eq!(res.status(), 404);

    // 套用保存视图只返回指派给当前成员的任务。
    let applied: Value = req(
        reqwest::Method::GET,
        &format!("/api/views/{view_id}/issues"),
        member_token,
    )
    .send()
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(applied["total"], 1);
    assert_eq!(applied["issues"][0]["id"], mine["id"]);

    // 内置视图可见、可按 id 套用。
    let builtin: Value = req(
        reqwest::Method::GET,
        "/api/views/my_work",
        member_token,
    )
    .send()
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(builtin["builtin"], true);
    let builtin_issues: Value = req(
        reqwest::Method::GET,
        "/api/views/my_work/issues",
        member_token,
    )
    .send()
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(builtin_issues["total"], 1);
    assert_eq!(builtin_issues["issues"][0]["id"], mine["id"]);

    // 改成共享后所有者和其他管理员可见/可改，但需要正确的 expected_revision。
    let res = req(
        reqwest::Method::PATCH,
        &format!("/api/views/{view_id}"),
        member_token,
    )
    .json(&json!({"visibility": "workspace", "expected_revision": 1}))
    .send()
    .await
    .unwrap();
    assert_eq!(res.status(), 200);
    let shared: Value = res.json().await.unwrap();
    assert_eq!(shared["revision"], 2);
    let res = req(
        reqwest::Method::GET,
        &format!("/api/views/{view_id}"),
        TOKEN,
    )
    .send()
    .await
    .unwrap();
    assert_eq!(res.status(), 200);

    let res = req(
        reqwest::Method::PATCH,
        &format!("/api/views/{view_id}"),
        admin_token,
    )
    .json(&json!({"name": "管理员改名", "expected_revision": 2}))
    .send()
    .await
    .unwrap();
    assert_eq!(res.status(), 200);
    let res = req(
        reqwest::Method::PATCH,
        &format!("/api/views/{view_id}"),
        member_token,
    )
    .json(&json!({"name": "旧版本", "expected_revision": 2}))
    .send()
    .await
    .unwrap();
    assert_eq!(res.status(), 409);

    // 参数校验与只读角色。
    let res = req(
        reqwest::Method::PATCH,
        &format!("/api/views/{view_id}"),
        member_token,
    )
    .json(&json!({"name": "缺 version"}))
    .send()
    .await
    .unwrap();
    assert_eq!(res.status(), 400);
    let res = req(reqwest::Method::POST, "/api/views", member_token)
        .json(&json!({"name": "坏 query", "scope_type": "workspace", "query": []}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400);
    let res = req(reqwest::Method::POST, "/api/views", viewer_token)
        .json(&json!({"name": "只读", "scope_type": "workspace"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 403);

    // 列表返回保存视图 + 内置视图。
    let list: Value = req(reqwest::Method::GET, "/api/views", member_token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(list["views"].as_array().unwrap().len(), 1);
    assert_eq!(list["builtins"].as_array().unwrap().len(), 5);

    // 所有者删除后不可再读。
    let res = req(
        reqwest::Method::DELETE,
        &format!("/api/views/{view_id}"),
        member_token,
    )
    .send()
    .await
    .unwrap();
    assert_eq!(res.status(), 204);
    let res = req(
        reqwest::Method::GET,
        &format!("/api/views/{view_id}"),
        member_token,
    )
    .send()
    .await
    .unwrap();
    assert_eq!(res.status(), 404);
}

#[tokio::test]
async fn 成员令牌与角色权限() {
    let s = start("tokens").await;
    let viewer = s
        .team
        .create_member(
            "访客",
            Some("viewer@example.com".into()),
            teamai_core::org::Role::Viewer,
        )
        .unwrap();
    let member = s
        .team
        .create_member(
            "成员",
            Some("member@example.com".into()),
            teamai_core::org::Role::Member,
        )
        .unwrap();
    let admin = s
        .team
        .create_member(
            "管理员",
            Some("admin@example.com".into()),
            teamai_core::org::Role::Admin,
        )
        .unwrap();

    let mut tokens = Vec::new();
    for m in [&viewer, &member, &admin] {
        let res = s
            .post("/api/tokens")
            .json(&json!({"member_id": m.id.to_string(), "name": "test"}))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 201);
        let payload: Value = res.json().await.unwrap();
        assert!(payload.get("token_hash").is_none());
        tokens.push((
            payload["id"].as_str().unwrap().to_string(),
            payload["token"].as_str().unwrap().to_string(),
        ));
    }
    let viewer_token = &tokens[0].1;
    let member_token = &tokens[1].1;
    let admin_token = &tokens[2].1;
    let todo_state = s
        .team
        .states()
        .unwrap()
        .into_iter()
        .find(|st| st.category == teamai_core::workflow::StateCategory::Todo)
        .unwrap();

    let req = |method: reqwest::Method, path: &str, token: &str| {
        s.client
            .request(method, format!("{}{path}", s.base))
            .header("Authorization", format!("Bearer {token}"))
    };

    // viewer 只读
    assert_eq!(
        req(reqwest::Method::GET, "/api/issues", viewer_token)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        req(reqwest::Method::POST, "/api/issues", viewer_token)
            .json(&json!({"title": "不该能建"}))
            .send()
            .await
            .unwrap()
            .status(),
        403
    );

    // member 可写任务，但不能管理对象或令牌
    assert_eq!(
        req(reqwest::Method::POST, "/api/issues", member_token)
            .json(&json!({"title": "成员建的任务"}))
            .send()
            .await
            .unwrap()
            .status(),
        201
    );
    assert_eq!(
        req(reqwest::Method::POST, "/api/agents", member_token)
            .json(&json!({"name": "不该能建"}))
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(
        req(reqwest::Method::POST, "/api/tokens", member_token)
            .json(&json!({"member_id": viewer.id.to_string(), "name": "x"}))
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(
        req(
            reqwest::Method::PATCH,
            &format!("/api/states/{}", todo_state.id),
            member_token,
        )
        .json(&json!({"name": "成员改名"}))
        .send()
        .await
        .unwrap()
        .status(),
        403
    );

    // admin 可以管理智能体与令牌
    assert_eq!(
        req(reqwest::Method::POST, "/api/agents", admin_token)
            .json(&json!({"name": "管理员建的"}))
            .send()
            .await
            .unwrap()
            .status(),
        201
    );
    assert_eq!(
        req(
            reqwest::Method::PATCH,
            &format!("/api/states/{}", todo_state.id),
            admin_token,
        )
        .json(&json!({"name": "待处理"}))
        .send()
        .await
        .unwrap()
        .status(),
        200
    );
    assert_eq!(
        req(reqwest::Method::GET, "/api/tokens", admin_token)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );

    // 无效令牌 401；撤销后原令牌 401
    assert_eq!(
        req(reqwest::Method::GET, "/api/issues", "tmt_not-a-token")
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    let res = s
        .client
        .delete(format!("{}/api/tokens/{}", s.base, tokens[0].0))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 204);
    assert_eq!(
        req(reqwest::Method::GET, "/api/issues", viewer_token)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
}

#[tokio::test]
async fn 任务标签接口() {
    let s = start("issue_labels").await;
    let label = s.team.create_label("紧急", "#ff0000").unwrap();
    let issue = s
        .team
        .create_issue(NewIssue::new("需要标签"))
        .unwrap();
    let res = s
        .post(&format!("/api/issues/{}/labels", issue.id))
        .json(&json!({"label": label.id.to_string()}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let updated: Value = res.json().await.unwrap();
    assert_eq!(updated["labels"], json!([label.id.to_string()]));
    let fetched: Value = s
        .json_get(&format!("/api/issues/{}", issue.id))
        .await;
    assert_eq!(fetched["labels"], json!([label.id.to_string()]));

    let res = s
        .client
        .delete(format!(
            "{}/api/issues/{}/labels/{}",
            s.base, issue.id, label.id
        ))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let updated: Value = res.json().await.unwrap();
    assert_eq!(updated["labels"], json!([]));

    let res = s
        .post(&format!("/api/issues/{}/labels", issue.id))
        .json(&json!({"label": teamai_core::ids::LabelId::new().to_string()}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 404, "不存在的标签应 404");
}

#[tokio::test]
async fn 父子任务接口() {
    let s = start("parents").await;
    let parent: Value = s
        .post("/api/issues")
        .json(&json!({"title": "父任务"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let parent_id = parent["id"].as_str().unwrap().to_string();
    let child: Value = s
        .post("/api/issues")
        .json(&json!({"title": "子任务", "parent": parent_id}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let child_id = child["id"].as_str().unwrap().to_string();
    assert_eq!(child["parent"], parent_id);
    let subtasks: Vec<Value> = s
        .json_get(&format!("/api/issues/{parent_id}/subtasks"))
        .await;
    assert_eq!(subtasks.len(), 1);
    assert_eq!(subtasks[0]["id"], child_id);

    let res = s
        .client
        .patch(format!("{}/api/issues/{parent_id}", s.base))
        .bearer_auth(TOKEN)
        .json(&json!({"parent": child_id}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400, "成环应被拒绝");

    let res = s
        .client
        .patch(format!("{}/api/issues/{child_id}", s.base))
        .bearer_auth(TOKEN)
        .json(&json!({"parent": null}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let cleared: Value = res.json().await.unwrap();
    assert!(cleared["parent"].is_null());
    let subtasks: Vec<Value> = s
        .json_get(&format!("/api/issues/{parent_id}/subtasks"))
        .await;
    assert!(subtasks.is_empty());
}

#[tokio::test]
async fn 项目访问白名单与接口权限() {
    let s = start("project_access").await;
    let project = s.team.projects().unwrap().into_iter().next().unwrap();
    let pid = project.id.to_string();
    let other = s
        .team
        .create_member(
            "白名单成员",
            Some("other@example.com".into()),
            teamai_core::org::Role::Member,
        )
        .unwrap();
    let member = s
        .team
        .create_member(
            "受限成员",
            Some("member@example.com".into()),
            teamai_core::org::Role::Member,
        )
        .unwrap();
    let issue = s
        .team
        .create_issue(NewIssue {
            project_id: Some(project.id),
            ..NewIssue::new("项目任务")
        })
        .unwrap();

    // 人类成员签发个人令牌
    let res = s
        .post("/api/tokens")
        .json(&json!({"member_id": member.id.to_string(), "name": "test"}))
        .send()
        .await
        .unwrap();
    let v: Value = res.json().await.unwrap();
    let member_token = v["token"].as_str().unwrap().to_string();

    let req = |method: reqwest::Method, path: &str| {
        s.client
            .request(method, format!("{}{path}", s.base))
            .header("Authorization", format!("Bearer {member_token}"))
    };

    // 空白名单按工作区角色兜底：可读项目文档
    assert_eq!(
        req(reqwest::Method::GET, &format!("/api/projects/{pid}/docs"))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );

    // owner 给另一个成员开白名单后，受限成员不在名单里应被拒绝
    let res = s
        .post(&format!("/api/projects/{pid}/access"))
        .json(&json!({"member_id": other.id.to_string(), "level": "read"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);
    let listed: Vec<Value> = s.json_get(&format!("/api/projects/{pid}/access")).await;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0]["level"], "read");

    assert_eq!(
        req(reqwest::Method::GET, &format!("/api/projects/{pid}/docs"))
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(
        req(reqwest::Method::GET, &format!("/api/issues/{}", issue.id))
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    // 白名单管理本身只对管理员开放
    assert_eq!(
        req(reqwest::Method::GET, &format!("/api/projects/{pid}/access"))
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    // 项目列表与任务列表按白名单过滤，不能在无权限项目下建任务
    let projects: Vec<Value> = req(reqwest::Method::GET, "/api/projects")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        projects.iter().all(|p| p["id"] != pid),
        "非名单成员的项目列表不应包含受限项目：{projects:?}"
    );
    let issues: Vec<Value> = req(reqwest::Method::GET, "/api/issues")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        issues.iter().all(|i| i["id"] != issue.id.to_string()),
        "非名单成员的任务列表不应包含受限项目下的任务：{issues:?}"
    );
    let res = req(reqwest::Method::POST, "/api/issues")
        .json(&json!({"title": "越权任务", "project_id": pid}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 403);
    let by_key = req(
        reqwest::Method::GET,
        &format!("/api/issues/by-key/{}-{}", project.key, issue.number),
    )
    .send()
    .await
    .unwrap();
    assert_eq!(by_key.status(), 403, "按短号查受限任务也要被拦住");

    // 授予白名单只读：可读但写被拒绝
    let res = s
        .post(&format!("/api/projects/{pid}/access"))
        .json(&json!({"member_id": member.id.to_string(), "level": "read"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);
    assert_eq!(
        req(reqwest::Method::GET, &format!("/api/projects/{pid}/docs"))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        req(reqwest::Method::GET, &format!("/api/issues/{}", issue.id))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        req(reqwest::Method::POST, &format!("/api/projects/{pid}/docs"))
            .json(&json!({"title": "无权文档", "body": "x"}))
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    let projects: Vec<Value> = req(reqwest::Method::GET, "/api/projects")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(projects.iter().any(|p| p["id"] == pid));
    let issues: Vec<Value> = req(reqwest::Method::GET, "/api/issues")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(issues.iter().any(|i| i["id"] == issue.id.to_string()));
    let res = req(reqwest::Method::POST, "/api/issues")
        .json(&json!({"title": "只读项目任务", "project_id": pid}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 403, "只读级别不能新建任务");

    // 升级为可写后可以建文档
    let res = s
        .post(&format!("/api/projects/{pid}/access"))
        .json(&json!({"member_id": member.id.to_string(), "level": "write"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);
    assert_eq!(
        req(reqwest::Method::POST, &format!("/api/projects/{pid}/docs"))
            .json(&json!({"title": "可写文档", "body": "内容"}))
            .send()
            .await
            .unwrap()
            .status(),
        201
    );
    let res = req(reqwest::Method::POST, "/api/issues")
        .json(&json!({"title": "可写项目任务", "project_id": pid}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201, "可写级别应能在项目下新建任务");

    // 撤销受限成员后，它不再在名单里
    let res = s
        .client
        .delete(format!(
            "{}/api/projects/{pid}/access/{}",
            s.base, member.id
        ))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 204);
    assert_eq!(
        req(reqwest::Method::GET, &format!("/api/projects/{pid}/docs"))
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    // 清空白名单后恢复按工作区角色兜底
    let res = s
        .client
        .delete(format!("{}/api/projects/{pid}/access/{}", s.base, other.id))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 204);
    assert_eq!(
        req(reqwest::Method::GET, &format!("/api/projects/{pid}/docs"))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
}

#[tokio::test]
async fn 成员智能体访问范围与派发权限() {
    let s = start("agent_access").await;
    let member = s
        .team
        .create_member(
            "受限成员",
            Some("member@example.com".into()),
            teamai_core::org::Role::Member,
        )
        .unwrap();
    let now = teamai_core::time::now_ms();
    let rt = teamai_core::agent::Runtime {
        id: teamai_core::ids::RuntimeId::new(),
        workspace_id: s.team.workspace().id,
        name: "离线远程".into(),
        kind: teamai_core::agent::RuntimeKind::Remote,
        host: "remote.test".into(),
        status: teamai_core::agent::RuntimeStatus::Offline,
        last_seen_at: now,
        created_at: now,
    };
    s.team.store().insert_runtime(&rt).unwrap();
    let mut selected = Agent::new(s.team.workspace().id, "小码", "mcode");
    selected.runtime_id = Some(rt.id);
    let selected = s.team.create_agent(selected).unwrap();
    let mut other = Agent::new(s.team.workspace().id, "小测", "mcode");
    other.runtime_id = Some(rt.id);
    let other = s.team.create_agent(other).unwrap();
    let issue = s.team.create_issue(NewIssue::new("派发测试")).unwrap();

    let res = s
        .post("/api/tokens")
        .json(&json!({"member_id": member.id.to_string(), "name": "test"}))
        .send()
        .await
        .unwrap();
    let payload: Value = res.json().await.unwrap();
    let token = payload["token"].as_str().unwrap().to_string();
    let req = |method: reqwest::Method, path: &str| {
        s.client
            .request(method, format!("{}{path}", s.base))
            .header("Authorization", format!("Bearer {token}"))
    };

    // owner 授权受限成员只能运行 selected
    let res = s
        .post(&format!("/api/members/{}/agent-access", member.id))
        .json(&json!({"agent_id": selected.id.to_string()}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);
    let listed: Vec<Value> = s
        .json_get(&format!("/api/members/{}/agent-access", member.id))
        .await;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0]["agent_id"], selected.id.to_string());
    // 白名单管理只对管理员开放
    let res = req(
        reqwest::Method::GET,
        &format!("/api/members/{}/agent-access", member.id),
    )
    .send()
    .await
    .unwrap();
    assert_eq!(res.status(), 403);
    let agents: Vec<Value> = req(reqwest::Method::GET, "/api/agents")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(agents.len(), 1, "智能体列表应按访问范围过滤：{agents:?}");
    assert_eq!(agents[0]["id"], selected.id.to_string());

    // 不在白名单内的智能体：403
    let res = req(
        reqwest::Method::POST,
        &format!("/api/issues/{}/dispatch", issue.id),
    )
    .json(&json!({"agent_id": other.id.to_string()}))
    .send()
    .await
    .unwrap();
    assert_eq!(res.status(), 403);

    // 白名单内的智能体通过权限门禁，落到远程运行时未连接的业务错误（400）
    let res = req(
        reqwest::Method::POST,
        &format!("/api/issues/{}/dispatch", issue.id),
    )
    .json(&json!({"agent_id": selected.id.to_string()}))
    .send()
    .await
    .unwrap();
    assert_eq!(res.status(), 400);
    let body: Value = res.json().await.unwrap();
    assert!(
        body["error"].as_str().unwrap_or("").contains("运行时"),
        "应当已经通过角色门禁：{body}"
    );

    // 移除授权后恢复兜底：非白名单内的 other 也不再被 403
    let res = s
        .client
        .delete(format!(
            "{}/api/members/{}/agent-access/{}",
            s.base, member.id, selected.id
        ))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 204);
    let agents: Vec<Value> = req(reqwest::Method::GET, "/api/agents")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(agents.len(), 2, "清空范围后恢复兜底：{agents:?}");
    let res = req(
        reqwest::Method::POST,
        &format!("/api/issues/{}/dispatch", issue.id),
    )
    .json(&json!({"agent_id": other.id.to_string()}))
    .send()
    .await
    .unwrap();
    assert_eq!(res.status(), 400);
}

#[tokio::test]
async fn 自动驾驶触发历史接口() {
    let s = start("autopilot_fires").await;
    let auto = s
        .team
        .create_autopilot(teamai_core::automation::Autopilot::new(
            s.team.workspace().id,
            "巡检",
            "检查构建",
        ))
        .unwrap();
    let res = s
        .post(&format!("/api/autopilots/{}/fire", auto.id))
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let fired: Value = res.json().await.unwrap();
    let issue_id = fired["issue_id"].as_str().unwrap().to_string();

    let fires: Vec<Value> = s
        .json_get(&format!("/api/autopilots/{}/fires?limit=5", auto.id))
        .await;
    assert_eq!(fires.len(), 1);
    assert_eq!(fires[0]["ok"], true);
    assert_eq!(fires[0]["issue_id"], issue_id);
    assert_eq!(fires[0]["autopilot_id"], auto.id.to_string());

    let missing = s
        .get(&format!(
            "/api/autopilots/{}/fires",
            teamai_core::ids::AutopilotId::new()
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), 404);
}

#[tokio::test]
async fn 工作区信息与重命名接口() {
    let s = start("workspace_update").await;
    let res = s
        .client
        .patch(format!("{}/api/workspace", s.base))
        .bearer_auth(TOKEN)
        .json(&json!({"name": "新团队", "slug": "new-team"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let ws: Value = res.json().await.unwrap();
    assert_eq!(ws["name"], "新团队");
    assert_eq!(ws["slug"], "new-team");
    let info: Value = s.json_get("/api/workspace").await;
    assert_eq!(info["workspace"]["name"], "新团队");
    assert_eq!(info["workspace"]["slug"], "new-team");

    // 短名冲突
    s.team.create_workspace("另一个", Some("other")).unwrap();
    let res = s
        .client
        .patch(format!("{}/api/workspace", s.base))
        .bearer_auth(TOKEN)
        .json(&json!({"slug": "other"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400);

    // 普通成员不能改工作区
    let member = s
        .team
        .create_member(
            "成员",
            Some("member@example.com".into()),
            teamai_core::org::Role::Member,
        )
        .unwrap();
    let res = s
        .post("/api/tokens")
        .json(&json!({"member_id": member.id.to_string(), "name": "test"}))
        .send()
        .await
        .unwrap();
    let payload: Value = res.json().await.unwrap();
    let token = payload["token"].as_str().unwrap().to_string();
    let res = s
        .client
        .patch(format!("{}/api/workspace", s.base))
        .header("Authorization", format!("Bearer {token}"))
        .json(&json!({"name": "不该能改"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 403);

    let res = s
        .client
        .patch(format!("{}/api/workspace", s.base))
        .bearer_auth(TOKEN)
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400);
}

#[tokio::test]
async fn 项目仓库配置与推断接口() {
    let s = start("project_repo").await;
    let res = s
        .post("/api/projects")
        .json(&json!({
            "name": " 后端 ",
            "key": "api",
            "description": "  服务端仓库  ",
            "repo_url": "https://github.com/acme/backend",
            "default_branch": "  "
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);
    let p: Value = res.json().await.unwrap();
    assert_eq!(p["name"], "后端");
    assert_eq!(p["key"], "API");
    assert_eq!(p["description"], "服务端仓库");
    assert_eq!(p["repo_url"], "https://github.com/acme/backend");
    assert_eq!(p["default_branch"], "main");
    assert_eq!(p["vcs"], "git_hub");
    let pid = p["id"].as_str().unwrap().to_string();

    let res = s
        .client
        .patch(format!("{}/api/projects/{pid}", s.base))
        .bearer_auth(TOKEN)
        .json(&json!({
            "repo_url": "https://gitlab.com/acme/backend",
            "default_branch": "develop",
            "description": "新说明"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let p: Value = res.json().await.unwrap();
    assert_eq!(p["vcs"], "git_lab");
    assert_eq!(p["default_branch"], "develop");
    assert_eq!(p["description"], "新说明");

    let res = s
        .client
        .patch(format!("{}/api/projects/{pid}", s.base))
        .bearer_auth(TOKEN)
        .json(&json!({"repo_url": null}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let p: Value = res.json().await.unwrap();
    assert!(p["repo_url"].is_null());
    assert_eq!(p["vcs"], "none");
}

#[tokio::test]
async fn 任务列表支持筛选未归属项目() {
    let s = start("issue-project-filter").await;
    let project = s.team.projects().unwrap().into_iter().next().unwrap();
    let mut with_project = NewIssue::new("挂项目任务");
    with_project.project_id = Some(project.id);
    s.team.create_issue(with_project).unwrap();
    s.team.create_issue(NewIssue::new("未归属任务")).unwrap();

    let res = s
        .client
        .get(format!("{}/api/issues", s.base))
        .bearer_auth(TOKEN)
        .query(&[("project", "none")])
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let body: Value = res.json().await.unwrap();
    let rows = body.as_array().unwrap();
    assert_eq!(rows.len(), 1, "{body}");
    assert_eq!(rows[0]["title"], "未归属任务");

    let res = s
        .client
        .get(format!("{}/api/issues", s.base))
        .bearer_auth(TOKEN)
        .query(&[("project", project.key.as_str())])
        .send()
        .await
        .unwrap();
    let body: Value = res.json().await.unwrap();
    let rows = body.as_array().unwrap();
    assert_eq!(rows.len(), 1, "{body}");
    assert_eq!(rows[0]["title"], "挂项目任务");
}

#[tokio::test]
async fn 任务列表支持筛选未挂小队() {
    let s = start("issue-squad-filter").await;
    let squad = s
        .team
        .create_squad(teamai_core::org::Squad::new(s.team.workspace().id, "前端"))
        .unwrap();
    let with_squad = s.team.create_issue(NewIssue::new("挂小队任务")).unwrap();
    s.team.assign_squad(with_squad.id, Some(squad.id)).unwrap();
    s.team.create_issue(NewIssue::new("未挂小队任务")).unwrap();

    let res = s
        .client
        .get(format!("{}/api/issues", s.base))
        .bearer_auth(TOKEN)
        .query(&[("squad", "none")])
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let body: Value = res.json().await.unwrap();
    let rows = body.as_array().unwrap();
    assert_eq!(rows.len(), 1, "{body}");
    assert_eq!(rows[0]["title"], "未挂小队任务");

    let res = s
        .client
        .get(format!("{}/api/issues", s.base))
        .bearer_auth(TOKEN)
        .query(&[("squad", "前端")])
        .send()
        .await
        .unwrap();
    let body: Value = res.json().await.unwrap();
    let rows = body.as_array().unwrap();
    assert_eq!(rows.len(), 1, "{body}");
    assert_eq!(rows[0]["title"], "挂小队任务");
}

#[tokio::test]
async fn 任务列表支持按截止日期区间筛选() {
    let s = start("issue-due-range").await;
    let mut early = NewIssue::new("早截止");
    early.due_at = Some(teamai_core::time::parse_date_ms("2030-01-01").unwrap());
    s.team.create_issue(early).unwrap();
    let mut late = NewIssue::new("晚截止");
    late.due_at = Some(teamai_core::time::parse_date_ms("2030-02-01").unwrap());
    s.team.create_issue(late).unwrap();
    s.team.create_issue(NewIssue::new("无截止")).unwrap();

    let res = s
        .client
        .get(format!("{}/api/issues", s.base))
        .bearer_auth(TOKEN)
        .query(&[("due_before", "2030-01-15")])
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let body: Value = res.json().await.unwrap();
    let rows = body.as_array().unwrap();
    assert_eq!(rows.len(), 1, "{body}");
    assert_eq!(rows[0]["title"], "早截止");

    let res = s
        .client
        .get(format!("{}/api/issues", s.base))
        .bearer_auth(TOKEN)
        .query(&[("due_after", "2030-01-15")])
        .send()
        .await
        .unwrap();
    let body: Value = res.json().await.unwrap();
    let rows = body.as_array().unwrap();
    assert_eq!(rows.len(), 1, "{body}");
    assert_eq!(rows[0]["title"], "晚截止");

    let res = s
        .client
        .get(format!("{}/api/issues", s.base))
        .bearer_auth(TOKEN)
        .query(&[("due_after", "2030-01-01"), ("due_before", "2030-01-01")])
        .send()
        .await
        .unwrap();
    let body: Value = res.json().await.unwrap();
    let rows = body.as_array().unwrap();
    assert_eq!(rows.len(), 1, "{body}");
    assert_eq!(rows[0]["title"], "早截止");

    let res = s
        .client
        .get(format!("{}/api/issues?due_before=bad", s.base))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400);

    let res = s
        .client
        .get(format!("{}/api/issues", s.base))
        .bearer_auth(TOKEN)
        .query(&[("created_before", "2100-01-01")])
        .send()
        .await
        .unwrap();
    let body: Value = res.json().await.unwrap();
    assert_eq!(body.as_array().unwrap().len(), 3, "{body}");
    let res = s
        .client
        .get(format!("{}/api/issues", s.base))
        .bearer_auth(TOKEN)
        .query(&[("created_after", "2100-01-01")])
        .send()
        .await
        .unwrap();
    let body: Value = res.json().await.unwrap();
    assert!(body.as_array().unwrap().is_empty(), "{body}");
    let res = s
        .client
        .get(format!("{}/api/issues", s.base))
        .bearer_auth(TOKEN)
        .query(&[("updated_after", "2000-01-01")])
        .send()
        .await
        .unwrap();
    let body: Value = res.json().await.unwrap();
    assert_eq!(body.as_array().unwrap().len(), 3, "{body}");
    let res = s
        .client
        .get(format!("{}/api/issues", s.base))
        .bearer_auth(TOKEN)
        .query(&[("updated_before", "2000-01-01")])
        .send()
        .await
        .unwrap();
    let body: Value = res.json().await.unwrap();
    assert!(body.as_array().unwrap().is_empty(), "{body}");
    let res = s
        .client
        .get(format!("{}/api/issues?created_after=bad", s.base))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400);
}

#[tokio::test]
async fn 任务列表支持筛选无截止与无预估任务() {
    let s = start("issue-no-due-estimate").await;
    let mut full = NewIssue::new("有截止有预估");
    full.due_at = Some(teamai_core::time::parse_date_ms("2030-01-01").unwrap());
    full.estimate = Some(5);
    s.team.create_issue(full).unwrap();
    s.team
        .create_issue(NewIssue::new("无截止无预估"))
        .unwrap();

    let res = s
        .client
        .get(format!("{}/api/issues", s.base))
        .bearer_auth(TOKEN)
        .query(&[("no_due", "1")])
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let body: Value = res.json().await.unwrap();
    let rows = body.as_array().unwrap();
    assert_eq!(rows.len(), 1, "{body}");
    assert_eq!(rows[0]["title"], "无截止无预估");

    let res = s
        .client
        .get(format!("{}/api/issues", s.base))
        .bearer_auth(TOKEN)
        .query(&[("no_estimate", "1")])
        .send()
        .await
        .unwrap();
    let body: Value = res.json().await.unwrap();
    let rows = body.as_array().unwrap();
    assert_eq!(rows.len(), 1, "{body}");
    assert_eq!(rows[0]["title"], "无截止无预估");
}

#[tokio::test]
async fn 成员列表支持按角色与类型过滤() {
    let s = start("member-list-filter").await;
    s.team
        .create_member("过滤访客", None, teamai_core::org::Role::Viewer)
        .unwrap();
    s.team
        .create_member("过滤管理员", None, teamai_core::org::Role::Admin)
        .unwrap();
    s.team
        .create_agent(teamai_core::agent::Agent::new(
            s.team.workspace().id,
            "过滤智能体",
            "mcode",
        ))
        .unwrap();

    let res = s
        .client
        .get(format!("{}/api/members", s.base))
        .bearer_auth(TOKEN)
        .query(&[("role", "viewer")])
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let body: Value = res.json().await.unwrap();
    let rows = body.as_array().unwrap();
    assert_eq!(rows.len(), 1, "{body}");
    assert_eq!(rows[0]["name"], "过滤访客");

    let res = s
        .client
        .get(format!("{}/api/members", s.base))
        .bearer_auth(TOKEN)
        .query(&[("kind", "agent")])
        .send()
        .await
        .unwrap();
    let body: Value = res.json().await.unwrap();
    let rows = body.as_array().unwrap();
    assert!(
        rows.iter().any(|m| m["name"] == "过滤智能体"),
        "{body}"
    );
    let res = s
        .client
        .get(format!("{}/api/members?role=bad", s.base))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400);
    let res = s
        .client
        .get(format!("{}/api/members?kind=bad", s.base))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400);
}

#[tokio::test]
async fn 智能体列表支持按启用状态过滤() {
    let s = start("agent-enabled-filter").await;
    let active = s
        .team
        .create_agent(teamai_core::agent::Agent::new(
            s.team.workspace().id,
            "启用号",
            "mcode",
        ))
        .unwrap();
    let disabled = s
        .team
        .create_agent(teamai_core::agent::Agent::new(
            s.team.workspace().id,
            "停用号",
            "mcode",
        ))
        .unwrap();
    s.team
        .set_agent_status(disabled.id, teamai_core::agent::AgentStatus::Disabled)
        .unwrap();

    let res = s
        .client
        .get(format!("{}/api/agents", s.base))
        .bearer_auth(TOKEN)
        .query(&[("enabled", "true")])
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let body: Value = res.json().await.unwrap();
    let rows = body.as_array().unwrap();
    assert_eq!(rows.len(), 1, "{body}");
    assert_eq!(rows[0]["id"], active.id.to_string());

    let res = s
        .client
        .get(format!("{}/api/agents", s.base))
        .bearer_auth(TOKEN)
        .query(&[("enabled", "false")])
        .send()
        .await
        .unwrap();
    let body: Value = res.json().await.unwrap();
    let rows = body.as_array().unwrap();
    assert_eq!(rows.len(), 1, "{body}");
    assert_eq!(rows[0]["id"], disabled.id.to_string());

    let res = s
        .client
        .get(format!("{}/api/agents?enabled=maybe", s.base))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400);
}

#[tokio::test]
async fn 任务列表支持筛选被阻塞任务() {
    use teamai_core::issue::RelationKind;

    let s = start("issue-blocked-filter").await;
    let blocker = s.team.create_issue(NewIssue::new("阻塞任务")).unwrap();
    let blocked = s.team.create_issue(NewIssue::new("被阻塞任务")).unwrap();
    s.team
        .add_issue_relation(blocker.id, blocked.id, RelationKind::Blocks)
        .unwrap();
    s.team.create_issue(NewIssue::new("自由任务")).unwrap();

    let res = s
        .client
        .get(format!("{}/api/issues", s.base))
        .bearer_auth(TOKEN)
        .query(&[("blocked", "1")])
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let body: Value = res.json().await.unwrap();
    let rows = body.as_array().unwrap();
    assert_eq!(rows.len(), 1, "{body}");
    assert_eq!(rows[0]["title"], "被阻塞任务");

    s.team
        .move_issue_to(
            blocker.id,
            teamai_core::workflow::StateCategory::Done,
        )
        .unwrap();
    let after: Vec<Value> = s.json_get("/api/issues?blocked=1").await;
    assert!(after.is_empty(), "阻塞任务完成后不应再算被阻塞：{after:?}");
}

#[tokio::test]
async fn 接口可切换当前工作区() {
    let s = start("workspace-switch").await;
    let original = s.team.workspace().clone();
    let res = s
        .client
        .post(format!("{}/api/workspaces", s.base))
        .bearer_auth(TOKEN)
        .json(&json!({"name": "团队B", "slug": "team-b"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);
    let created: Value = res.json().await.unwrap();
    assert_eq!(created["slug"], "team-b");

    let res = s
        .client
        .post(format!("{}/api/workspaces/switch", s.base))
        .bearer_auth(TOKEN)
        .json(&json!({"workspace": "team-b"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let switched: Value = res.json().await.unwrap();
    assert_eq!(switched["slug"], "team-b");
    assert_eq!(s.team.workspace().slug, "team-b");

    let res = s
        .client
        .get(format!("{}/api/workspace", s.base))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["workspace"]["slug"], "team-b");
    let issues: Vec<Value> = s.json_get("/api/issues").await;
    assert!(issues.is_empty(), "新工作区任务应隔离：{issues:?}");

    let res = s
        .client
        .post(format!("{}/api/workspaces/switch", s.base))
        .bearer_auth(TOKEN)
        .json(&json!({"workspace": original.id.to_string()}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    assert_eq!(s.team.workspace().id, original.id);

    let res = s
        .client
        .post(format!("{}/api/workspaces/switch", s.base))
        .bearer_auth(TOKEN)
        .json(&json!({"workspace": "nope"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 404);
    let res = s
        .client
        .post(format!("{}/api/workspaces/switch", s.base))
        .bearer_auth(TOKEN)
        .json(&json!({"workspace": "  "}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400);
}

#[tokio::test]
async fn 状态列可修改名称与颜色() {
    let s = start("state-edit").await;
    let states = s.team.states().unwrap();
    let todo = states
        .iter()
        .find(|s| s.category == teamai_core::workflow::StateCategory::Todo)
        .unwrap();
    let res = s
        .client
        .patch(format!("{}/api/states/{}", s.base, todo.id))
        .bearer_auth(TOKEN)
        .json(&json!({"name": "待处理", "color": "#123456"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["name"], "待处理");
    assert_eq!(body["color"], "#123456");
    let updated = s
        .team
        .states()
        .unwrap()
        .into_iter()
        .find(|st| st.id == todo.id)
        .unwrap();
    assert_eq!(updated.name, "待处理");
    assert_eq!(updated.color, "#123456");

    let res = s
        .client
        .post(format!("{}/api/states/{}/move", s.base, todo.id))
        .bearer_auth(TOKEN)
        .json(&json!({"direction": "up"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let moved: Vec<Value> = res.json().await.unwrap();
    assert_eq!(moved[0]["id"], todo.id.to_string(), "{moved:?}");
    assert_eq!(
        moved[0]["category"],
        json!("todo"),
        "移动不改状态类别：{moved:?}"
    );
    let res = s
        .client
        .post(format!("{}/api/states/{}/move", s.base, todo.id))
        .bearer_auth(TOKEN)
        .json(&json!({"direction": "up"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400);
    let res = s
        .client
        .post(format!("{}/api/states/{}/move", s.base, todo.id))
        .bearer_auth(TOKEN)
        .json(&json!({"direction": "sideways"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400);

    let res = s
        .client
        .patch(format!("{}/api/states/{}", s.base, todo.id))
        .bearer_auth(TOKEN)
        .json(&json!({"color": "red"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400);
    let existing = states
        .iter()
        .find(|st| st.category == teamai_core::workflow::StateCategory::Done)
        .unwrap();
    let res = s
        .client
        .patch(format!("{}/api/states/{}", s.base, todo.id))
        .bearer_auth(TOKEN)
        .json(&json!({"name": existing.name}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400);
}

#[tokio::test]
async fn 审计事件接口() {
    let s = start("audit").await;
    let issue = s
        .team
        .create_issue(NewIssue::new("审计任务"))
        .unwrap();
    let events: Vec<Value> = s.json_get("/api/events?limit=50").await;
    assert!(events.iter().any(|e| e["kind"]["type"] == "issue_created"));
    let issue_events: Vec<Value> = s
        .json_get(&format!("/api/events?issue={}", issue.id))
        .await;
    assert!(!issue_events.is_empty());
    assert!(issue_events
        .iter()
        .all(|e| e["issue_id"] == issue.id.to_string()));
    let issue_events_by_key: Vec<Value> = s
        .json_get(&format!("/api/events?issue=%23{}", issue.number))
        .await;
    assert!(!issue_events_by_key.is_empty());
    assert!(issue_events_by_key
        .iter()
        .all(|e| e["issue_id"] == issue.id.to_string()));

    let created_events: Vec<Value> = s
        .json_get("/api/events?limit=50&kind=issue_created")
        .await;
    assert!(!created_events.is_empty());
    assert!(created_events
        .iter()
        .all(|e| e["kind"]["type"] == "issue_created"));
    let multi_kind: Vec<Value> = s
        .json_get("/api/events?limit=50&kind=issue_created,comment_added")
        .await;
    assert!(!multi_kind.is_empty());
    assert!(multi_kind.iter().all(|e| {
        let kind = e["kind"]["type"].as_str().unwrap_or("");
        kind == "issue_created" || kind == "comment_added"
    }));
    let by_kind: Vec<Value> = s
        .json_get(&format!(
            "/api/events?issue={}&kind=comment_added",
            issue.id
        ))
        .await;
    assert!(by_kind.is_empty());

    // 审计接口仅 owner/admin 可读
    let member = s
        .team
        .create_member(
            "成员",
            Some("member@example.com".into()),
            teamai_core::org::Role::Member,
        )
        .unwrap();
    let res = s
        .post("/api/tokens")
        .json(&json!({"member_id": member.id.to_string(), "name": "test"}))
        .send()
        .await
        .unwrap();
    let payload: Value = res.json().await.unwrap();
    let token = payload["token"].as_str().unwrap().to_string();
    let res = s
        .client
        .get(format!("{}/api/events", s.base))
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 403);
}

#[tokio::test]
async fn 任务字段编辑接口() {
    let s = start("issue-edit").await;
    let issue = s.team.create_issue(NewIssue::new("旧标题")).unwrap();
    let url = format!("{}/api/issues/{}", s.base, issue.id);
    let res = s
        .client
        .patch(&url)
        .bearer_auth(TOKEN)
        .json(&json!({
            "title": "新标题",
            "body": "新正文",
            "priority": "high",
            "due_at": "2026-12-31",
            "estimate": 5
        }))
        .send()
        .await
        .unwrap();
    assert!(res.status().is_success(), "{}", res.status());
    let updated = s.team.issue(issue.id).unwrap();
    assert_eq!(updated.title, "新标题");
    assert_eq!(updated.body, "新正文");
    assert_eq!(updated.priority, teamai_core::issue::IssuePriority::High);
    assert_eq!(
        updated.due_at,
        teamai_core::time::parse_date_ms("2026-12-31")
    );
    assert_eq!(updated.estimate, Some(5));

    let res = s
        .client
        .patch(&url)
        .bearer_auth(TOKEN)
        .json(&json!({ "due_at": null, "estimate": null, "priority": "none" }))
        .send()
        .await
        .unwrap();
    assert!(res.status().is_success(), "{}", res.status());
    let updated = s.team.issue(issue.id).unwrap();
    assert!(updated.due_at.is_none());
    assert!(updated.estimate.is_none());
    assert_eq!(updated.priority, teamai_core::issue::IssuePriority::None);
}

#[tokio::test]
async fn 评论删除接口() {
    let s = start("comment-delete").await;
    let issue = s.team.create_issue(NewIssue::new("评论任务")).unwrap();
    let res = s
        .post(&format!("/api/issues/{}/comments", issue.id))
        .json(&json!({ "body": "待删除评论" }))
        .send()
        .await
        .unwrap();
    assert!(res.status().is_success(), "{}", res.status());
    let payload: Value = res.json().await.unwrap();
    let comment_id = payload["comment"]["id"].as_str().unwrap().to_string();
    assert_eq!(s.team.comments(issue.id, 10).unwrap().len(), 1);

    let res = s
        .client
        .patch(format!(
            "{}/api/issues/{}/comments/{}",
            s.base, issue.id, comment_id
        ))
        .bearer_auth(TOKEN)
        .json(&json!({ "body": "修改后的评论" }))
        .send()
        .await
        .unwrap();
    assert!(res.status().is_success(), "{}", res.status());
    let updated: Value = res.json().await.unwrap();
    assert_eq!(updated["body"], "修改后的评论");
    assert_eq!(
        s.team.comments(issue.id, 10).unwrap()[0].body,
        "修改后的评论"
    );
    let res = s
        .client
        .patch(format!(
            "{}/api/issues/{}/comments/{}",
            s.base, issue.id, comment_id
        ))
        .bearer_auth(TOKEN)
        .json(&json!({ "body": "   " }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400);

    let res = s
        .client
        .delete(format!(
            "{}/api/issues/{}/comments/{}",
            s.base, issue.id, comment_id
        ))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert!(res.status().is_success(), "{}", res.status());
    assert!(s.team.comments(issue.id, 10).unwrap().is_empty());

    let res = s
        .client
        .delete(format!(
            "{}/api/issues/{}/comments/{}",
            s.base, issue.id, comment_id
        ))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 404);
}

#[tokio::test]
async fn pr_webhook_同步合并请求状态() {
    use teamai_core::integration::{Integration, IntegrationKind, PullRequest, PullRequestStatus};
    use teamai_core::project::Project;

    let s = start("pr-webhook").await;
    let project = s
        .team
        .create_project(Project::new(s.team.workspace().id, "Webhook项目", "WHK"))
        .unwrap();
    let mut new = NewIssue::new("PR Webhook 任务");
    new.project_id = Some(project.id);
    let issue = s.team.create_issue(new).unwrap();
    let mut integration = Integration::new(
        s.team.workspace().id,
        IntegrationKind::GitHub,
        "GitHub 集成",
    );
    integration.config = json!({"webhook_secret": "pr-secret"});
    let integration = s.team.create_integration(integration).unwrap();
    let mut pr = PullRequest::new(
        issue.id,
        "github",
        7,
        "https://github.com/acme/repo/pull/7",
    );
    pr.integration_id = Some(integration.id);
    let pr = s.team.link_pull_request(pr).unwrap();

    let url = format!("{}/webhooks/pull-requests/WHK-1/7", s.base);
    let res = s
        .client
        .post(&url)
        .header("X-Teamai-Secret", "pr-secret")
        .json(&json!({"status": "merged"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["status"], "merged");
    assert_eq!(
        s.team.pull_request(issue.id, pr.id).unwrap().status,
        PullRequestStatus::Merged
    );

    // GitHub 风格 payload + query secret
    let res = s
        .client
        .post(&url)
        .query(&[("secret", "pr-secret")])
        .json(&json!({
            "action": "closed",
            "pull_request": {"state": "closed", "merged": false}
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    assert_eq!(
        s.team.pull_request(issue.id, pr.id).unwrap().status,
        PullRequestStatus::Closed
    );

    // 密钥错误
    let res = s
        .client
        .post(&url)
        .header("X-Teamai-Secret", "wrong")
        .json(&json!({"status": "merged"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 403);
    assert_eq!(
        s.team.pull_request(issue.id, pr.id).unwrap().status,
        PullRequestStatus::Closed
    );

    let gh_body = json!({
        "action": "closed",
        "pull_request": {"state": "open", "merged": false}
    })
    .to_string();
    let gh_sig = teamai_service::github_signature("pr-secret", &gh_body);
    let res = s
        .client
        .post(&url)
        .header("X-Hub-Signature-256", &gh_sig)
        .body(gh_body.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    assert_eq!(
        s.team.pull_request(issue.id, pr.id).unwrap().status,
        PullRequestStatus::Open
    );

    let res = s
        .client
        .post(&url)
        .header("X-Hub-Signature-256", "sha256=bad")
        .body(gh_body)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 403);
}

#[tokio::test]
async fn 任务列表筛选接口() {
    let s = start("issue-filter").await;
    let me = s.team.me().id;
    let a = s
        .team
        .create_issue(NewIssue {
            priority: teamai_core::issue::IssuePriority::High,
            assignee: Some(me),
            ..NewIssue::new("高优任务")
        })
        .unwrap();
    let b = s.team.create_issue(NewIssue::new("低优未指派")).unwrap();
    let label = s.team.create_label("紧急", "#ff0000").unwrap();
    s.team.add_label(a.id, label.id).unwrap();

    let by_priority: Vec<Value> = s.json_get("/api/issues?priority=high").await;
    assert_eq!(by_priority.len(), 1);
    assert_eq!(by_priority[0]["id"], a.id.to_string());

    let unassigned: Vec<Value> = s.json_get("/api/issues?assignee=none").await;
    assert_eq!(unassigned.len(), 1);
    assert_eq!(unassigned[0]["id"], b.id.to_string());

    let by_assignee: Vec<Value> = s
        .json_get(&format!("/api/issues?assignee={me}"))
        .await;
    assert_eq!(by_assignee.len(), 1);
    assert_eq!(by_assignee[0]["id"], a.id.to_string());

    let by_label: Vec<Value> = s
        .json_get(&format!("/api/issues?label={}", label.id))
        .await;
    assert_eq!(by_label.len(), 1);
    assert_eq!(by_label[0]["id"], a.id.to_string());
}

#[tokio::test]
async fn 任务列表筛选支持短码名字与我() {
    let s = start("issue-filter-names").await;
    let project = s
        .team
        .create_project(teamai_core::project::Project::new(
            s.team.workspace().id,
            "筛选项目",
            "FLT",
        ))
        .unwrap();
    let squad = s
        .team
        .create_squad(teamai_core::org::Squad::new(s.team.workspace().id, "前端组"))
        .unwrap();
    let mut new = NewIssue::new("被筛选的任务");
    new.project_id = Some(project.id);
    new.priority = teamai_core::issue::IssuePriority::High;
    new.assignee = Some(s.team.me().id);
    let a = s.team.create_issue(new).unwrap();
    let mut new = NewIssue::new("未指派任务");
    new.project_id = Some(project.id);
    new.squad_id = Some(squad.id);
    let b = s.team.create_issue(new).unwrap();
    let label = s.team.create_label("紧急", "#ff0000").unwrap();
    s.team.add_label(a.id, label.id).unwrap();

    let ids = |rows: Vec<Value>| -> Vec<String> {
        rows.into_iter()
            .map(|r| r["id"].as_str().unwrap().to_string())
            .collect()
    };
    for query in ["project=FLT", "project=筛选项目"] {
        let rows: Vec<Value> = s.json_get(&format!("/api/issues?{query}")).await;
        assert_eq!(ids(rows).len(), 2, "{query}");
    }
    let rows: Vec<Value> = s.json_get("/api/issues?state=todo").await;
    assert_eq!(ids(rows).len(), 2);
    let rows: Vec<Value> = s.json_get("/api/issues?assignee=我").await;
    assert_eq!(ids(rows), vec![a.id.to_string()]);
    let rows: Vec<Value> = s.json_get("/api/issues?assignee=none").await;
    assert_eq!(ids(rows), vec![b.id.to_string()]);
    let rows: Vec<Value> = s.json_get("/api/issues?label=紧急").await;
    assert_eq!(ids(rows), vec![a.id.to_string()]);
    let rows: Vec<Value> = s.json_get("/api/issues?squad=前端组").await;
    assert_eq!(ids(rows), vec![b.id.to_string()]);
    let rows: Vec<Value> = s
        .json_get("/api/issues?project=FLT&assignee=我&label=紧急&state=todo")
        .await;
    assert_eq!(ids(rows), vec![a.id.to_string()]);
}

#[tokio::test]
async fn 任务创建与更新支持易读值() {
    let s = start("issue-write-names").await;
    let project = s
        .team
        .create_project(teamai_core::project::Project::new(
            s.team.workspace().id,
            "易读项目",
            "FLT",
        ))
        .unwrap();
    let squad = s
        .team
        .create_squad(teamai_core::org::Squad::new(s.team.workspace().id, "前端组"))
        .unwrap();
    let label = s.team.create_label("紧急", "#ff0000").unwrap();

    let res = s
        .post("/api/issues")
        .json(&json!({
            "title": "通过短码创建",
            "project_id": "FLT",
            "state_id": "todo",
            "assignee": "我",
            "squad_id": "前端组",
            "labels": ["紧急"]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);
    let first: Value = res.json().await.unwrap();
    assert_eq!(first["project_id"], project.id.to_string());
    assert_eq!(first["assignee"], s.team.me().id.to_string());
    assert_eq!(first["squad_id"], squad.id.to_string());
    assert_eq!(first["labels"][0], label.id.to_string());
    let first_id = first["id"].as_str().unwrap().to_string();

    let res = s
        .post("/api/issues")
        .json(&json!({
            "title": "子任务",
            "project_id": "FLT",
            "parent": "FLT-1",
            "assignee": "我",
            "labels": ["紧急"]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);
    let child: Value = res.json().await.unwrap();
    assert_eq!(child["parent"], first_id);
    assert_eq!(child["labels"][0], label.id.to_string());
    let child_id = child["id"].as_str().unwrap();

    let res = s
        .post(&format!("/api/issues/{child_id}/move"))
        .json(&json!({"state_id": "in_progress"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let moved: Value = res.json().await.unwrap();
    let moved_state: teamai_core::ids::StateId =
        moved["state_id"].as_str().unwrap().parse().unwrap();
    assert_eq!(
        s.team.states().unwrap().into_iter().find(|st| st.id == moved_state).unwrap().category,
        teamai_core::workflow::StateCategory::InProgress
    );

    let res = s
        .patch(&format!("/api/issues/{child_id}"))
        .json(&json!({
            "assignee": "none",
            "squad_id": "前端组",
            "parent": "none"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let patched: Value = res.json().await.unwrap();
    assert!(patched["assignee"].is_null());
    assert_eq!(patched["squad_id"], squad.id.to_string());
    assert!(patched["parent"].is_null());

    let res = s
        .patch(&format!("/api/issues/{child_id}"))
        .json(&json!({"squad_id": "none"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let cleared: Value = res.json().await.unwrap();
    assert!(cleared["squad_id"].is_null());

    let dest = s
        .team
        .create_project(teamai_core::project::Project::new(
            s.team.workspace().id,
            "目标项目",
            "DST",
        ))
        .unwrap();
    let res = s
        .patch(&format!("/api/issues/{child_id}"))
        .json(&json!({"project_id": "DST"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let moved: Value = res.json().await.unwrap();
    assert_eq!(moved["project_id"], dest.id.to_string());
    assert_eq!(moved["number"], 1, "目标项目内重新编号");
    let res = s
        .patch(&format!("/api/issues/{child_id}"))
        .json(&json!({"project_id": null}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let cleared: Value = res.json().await.unwrap();
    assert!(cleared["project_id"].is_null());
    let _ = label;
}

#[tokio::test]
async fn 任务创建支持自动标题状态与自定义属性() {
    let s = start("issue-create-experience").await;
    let mut severity = teamai_core::property::IssueProperty::new(
        s.team.workspace().id,
        "严重度",
        teamai_core::property::PropertyType::Select,
    );
    severity.config = teamai_core::property::PropertyConfig {
        options: ["Critical", "Major"]
            .into_iter()
            .map(|name| teamai_core::property::PropertyOption {
                id: String::new(),
                name: name.into(),
                color: "#6b7280".into(),
            })
            .collect(),
    };
    let severity = s.team.create_property(severity).unwrap();

    let res = s
        .post("/api/issues")
        .json(&json!({"body": "快速创建自动标题"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);
    let auto: Value = res.json().await.unwrap();
    assert_eq!(auto["title"], "快速创建自动标题");
    assert_eq!(auto["body"], "", "短单行描述提升为标题后正文清空");

    let res = s
        .post("/api/issues")
        .json(&json!({
            "body": "## 详细标题\n\n正文保留",
            "state_id": "in_progress",
            "properties": {"严重度": "Major"},
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);
    let created: Value = res.json().await.unwrap();
    assert_eq!(created["title"], "详细标题");
    assert_eq!(created["body"], "## 详细标题\n\n正文保留");
    let state_id: teamai_core::ids::StateId =
        created["state_id"].as_str().unwrap().parse().unwrap();
    assert_eq!(
        s.team.state(state_id).unwrap().category,
        teamai_core::workflow::StateCategory::InProgress
    );
    assert_eq!(
        created["properties"][severity.id.to_string()],
        json!(severity.config.options[1].id),
        "选项名应在创建时规范化为选项编号"
    );

    let res = s
        .post("/api/issues")
        .json(&json!({"title": "坏属性", "properties": {"严重度": "不存在"}}))
        .send()
        .await
        .unwrap();
    assert!(!res.status().is_success(), "无效属性值应拒绝创建");
}

#[tokio::test]
async fn 附件上传列表下载与交付物版本接口() {
    let s = start("attachments").await;
    let issue = s
        .team
        .create_issue(NewIssue::new("附件接口任务"))
        .unwrap();

    let res = s
        .post(&format!("/api/issues/{}/attachments", issue.id))
        .query(&[("filename", "说明.txt"), ("content_type", "text/plain")])
        .body("任务说明正文")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);
    let manual: Value = res.json().await.unwrap();
    assert_eq!(manual["filename"], "说明.txt");
    assert_eq!(manual["content_type"], "text/plain");
    assert_eq!(manual["size_bytes"], "任务说明正文".len() as i64);
    assert!(manual["comment_id"].is_null());
    let manual_id = manual["id"].as_str().unwrap().to_string();
    assert!(manual["url"].as_str().unwrap().contains(&manual_id));

    let res = s
        .get(&format!("/api/attachments/{manual_id}/download"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    assert_eq!(
        res.headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("text/plain")
    );
    assert_eq!(res.bytes().await.unwrap().as_ref(), "任务说明正文".as_bytes());

    let res = s
        .post(&format!("/api/issues/{}/comments", issue.id))
        .json(&json!({"body": "报告第一版"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);
    let payload: Value = res.json().await.unwrap();
    let comment1 = payload["comment"]["id"].as_str().unwrap().to_string();
    let res = s
        .post(&format!("/api/issues/{}/attachments", issue.id))
        .query(&[
            ("filename", "report.md"),
            ("content_type", "text/markdown"),
            ("comment_id", comment1.as_str()),
        ])
        .body("# v1")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);

    let res = s
        .post(&format!("/api/issues/{}/comments", issue.id))
        .json(&json!({"body": "报告第二版"}))
        .send()
        .await
        .unwrap();
    let payload: Value = res.json().await.unwrap();
    let comment2 = payload["comment"]["id"].as_str().unwrap().to_string();
    let res = s
        .post(&format!("/api/issues/{}/attachments", issue.id))
        .query(&[
            ("filename", "report.md"),
            ("content_type", "text/markdown"),
            ("comment_id", comment2.as_str()),
        ])
        .body("# v2")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);

    let attachments: Vec<Value> = s
        .json_get(&format!("/api/issues/{}/attachments", issue.id))
        .await;
    assert_eq!(attachments.len(), 3);
    let files: Vec<Value> = s
        .json_get(&format!("/api/issues/{}/deliverables", issue.id))
        .await;
    assert_eq!(files.len(), 1);
    assert_eq!(files[0]["filename"], "report.md");
    assert_eq!(files[0]["category"], "document");
    assert_eq!(files[0]["latest_version"], 2);
    assert_eq!(files[0]["versions"].as_array().unwrap().len(), 2);
    assert_eq!(files[0]["latest"]["comment_id"], comment2);

    let res = s
        .client
        .delete(format!("{}/api/attachments/{manual_id}", s.base))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let res = s
        .get(&format!("/api/attachments/{manual_id}"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 404);
}

#[tokio::test]
async fn 聊天会话改名与删除接口() {
    let s = start("chat-rename-delete").await;
    let thread = s.team.create_thread("闲聊").unwrap();
    let res = s
        .patch(&format!("/api/chat/threads/{}", thread.id))
        .json(&json!({"title": "项目讨论"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let renamed: Value = res.json().await.unwrap();
    assert_eq!(renamed["title"], "项目讨论");
    assert_eq!(s.team.thread(thread.id).unwrap().title, "项目讨论");

    let res = s
        .client
        .delete(format!("{}/api/chat/threads/{}", s.base, thread.id))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 204);
    assert!(s.team.thread(thread.id).is_err());
}

#[tokio::test]
async fn 私聊接口自动回复且隐藏任务不出现在任务列表() {
    register_chat_provider();
    let s = start("direct-chat").await;
    let agent = s
        .team
        .create_agent(Agent::new(s.team.workspace().id, "小码", "httpchatfake"))
        .unwrap();
    let agent_member = s
        .team
        .store()
        .member_for_agent(agent.id)
        .unwrap()
        .unwrap()
        .id;

    let res = s
        .post("/api/chat/threads")
        .json(&json!({"agent_id": agent.id.to_string(), "title": "和小码的私聊"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);
    let created: Value = res.json().await.unwrap();
    assert_eq!(created["title"], "和小码的私聊");
    assert_eq!(created["owner"], s.team.me().id.to_string());
    assert_eq!(created["agent_id"], agent.id.to_string());
    let thread = created["id"].as_str().unwrap().to_string();

    let sent = s
        .post(&format!("/api/chat/threads/{thread}/messages"))
        .json(&json!({"body": "你好"}))
        .send()
        .await
        .unwrap();
    assert_eq!(sent.status(), 201);

    let messages = wait_until!(
        Duration::from_secs(10),
        "私聊应当收到智能体回复",
        async {
            let list: Vec<Value> = s
                .json_get::<Vec<Value>>(&format!("/api/chat/threads/{thread}/messages?limit=50"))
                .await;
            (list.len() >= 2).then_some(list)
        }
    );
    assert_eq!(messages.len(), 2, "{messages:?}");
    assert_eq!(messages[0]["body"], "你好");
    assert_eq!(messages[1]["body"], "这是 1:1 私聊回复");
    assert_eq!(messages[1]["author"], agent_member.to_string());
    // HTTP 列表里不能出现私聊的隐藏任务。
    let issues: Vec<Value> = s.json_get("/api/issues").await;
    assert!(issues.is_empty(), "私聊不应该创建用户可见任务：{issues:?}");

    // 慢速私聊：active_run 能查到运行，stop 接口能取消。
    let res = s
        .post("/api/chat/threads")
        .json(&json!({"agent_id": agent.id.to_string()}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);
    let slow: Value = res.json().await.unwrap();
    let slow_thread = slow["id"].as_str().unwrap().to_string();
    let sent = s
        .post(&format!("/api/chat/threads/{slow_thread}/messages"))
        .json(&json!({"body": "SLOW_CHAT_TEST 先别回复"}))
        .send()
        .await
        .unwrap();
    assert_eq!(sent.status(), 201);
    let active = wait_until!(
        Duration::from_secs(10),
        "私聊应有一条进行中的运行",
        async {
            let run: Option<Value> = s
                .json_get::<Option<Value>>(&format!(
                    "/api/chat/threads/{slow_thread}/active_run"
                ))
                .await;
            run.is_some().then_some(run)
        }
    );
    assert!(active.is_some());
    let stopped: Value = s
        .post(&format!("/api/chat/threads/{slow_thread}/stop"))
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(stopped["stopped"], true);
    let messages = wait_until!(
        Duration::from_secs(10),
        "停止后应当写回系统消息",
        async {
            let list: Vec<Value> = s
                .json_get::<Vec<Value>>(&format!(
                    "/api/chat/threads/{slow_thread}/messages?limit=50"
                ))
                .await;
            list.iter()
                .any(|m| m["body"] == "已停止回复")
                .then_some(list)
        }
    );
    assert!(messages.iter().any(|m| m["body"] == "已停止回复"));
}

#[tokio::test]
async fn 技能同步接口从仓库导入() {
    let s = start("skill-sync").await;
    let dir = s.team.repo().join(".teamai").join("skills");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("deploy.md"), "# 发布流程\n先跑测试\n").unwrap();
    let res = s
        .post("/api/skills/sync")
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let report: Value = res.json().await.unwrap();
    assert_eq!(report["created"], 1);
    let skills = s.team.skills().unwrap();
    assert_eq!(skills.len(), 1);
    assert_eq!(skills[0].name, "deploy");
    assert_eq!(skills[0].description, "发布流程");

    let local = s
        .team
        .create_skill(teamai_core::org::Skill::new(
            s.team.workspace().id,
            "local",
            "本地正文",
        ))
        .unwrap();
    s.team.set_skill_enabled(local.id, false).unwrap();
    let repo_skills: Vec<Value> = s.json_get("/api/skills?source=repo").await;
    assert_eq!(repo_skills.len(), 1);
    assert_eq!(repo_skills[0]["name"], "deploy");
    let local_skills: Vec<Value> = s.json_get("/api/skills?source=local").await;
    assert_eq!(local_skills.len(), 1);
    assert_eq!(local_skills[0]["name"], "local");
    let enabled: Vec<Value> = s.json_get("/api/skills?enabled=true").await;
    assert_eq!(enabled.len(), 1);
    assert_eq!(enabled[0]["name"], "deploy");
    let disabled: Vec<Value> = s.json_get("/api/skills?enabled=false").await;
    assert_eq!(disabled.len(), 1);
    assert_eq!(disabled[0]["name"], "local");
    let bad_enabled = s
        .client
        .get(format!("{}/api/skills?enabled=maybe", s.base))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(bad_enabled.status(), 400);
    let bad = s
        .client
        .get(format!("{}/api/skills?source=bad", s.base))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), 400);
}

#[tokio::test]
async fn 工作区列表创建与删除接口() {
    let s = start("workspaces").await;
    let listed: Vec<Value> = s.json_get("/api/workspaces").await;
    assert_eq!(listed.len(), 1);
    let info: Value = s.json_get("/api/workspace").await;
    assert!(info["repo"].is_string());
    assert_eq!(info["issue_count"], 0);
    assert_eq!(info["open_issues"], 0);
    assert_eq!(info["agent_count"], 0);
    assert_eq!(info["usage"]["total_tokens"], 0);
    assert!(info["states"].as_array().unwrap().len() >= 6);
    let res = s
        .post("/api/workspaces")
        .json(&json!({"name": "二队", "slug": "team-b"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);
    let created: Value = res.json().await.unwrap();
    assert_eq!(created["slug"], "team-b");
    let listed: Vec<Value> = s.json_get("/api/workspaces").await;
    assert_eq!(listed.len(), 2);

    let res = s
        .patch("/api/workspaces/team-b")
        .json(&json!({"name": "二队改", "slug": "team-b2"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let renamed: Value = res.json().await.unwrap();
    assert_eq!(renamed["name"], "二队改");
    assert_eq!(renamed["slug"], "team-b2");

    let res = s
        .client
        .delete(format!("{}/api/workspaces/team-b2", s.base))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 204);
    let listed: Vec<Value> = s.json_get("/api/workspaces").await;
    assert_eq!(listed.len(), 1);

    let current = s.team.workspace().id.to_string();
    let res = s
        .client
        .delete(format!("{}/api/workspaces/{current}", s.base))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400, "当前工作区不能删除");
}

#[tokio::test]
async fn 项目文档同步接口从仓库导入() {
    let s = start("project-doc-sync").await;
    let project = s.team.projects().unwrap().into_iter().next().unwrap();
    let dir = s.team.repo().join(".teamai").join("docs");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("spec.md"), "系统架构\n只读 SQLite\n").unwrap();
    let res = s
        .post(&format!("/api/projects/{}/docs/sync", project.id))
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let report: Value = res.json().await.unwrap();
    assert_eq!(report["created"], 1);
    let docs = s.team.project_docs(project.id).unwrap();
    assert_eq!(docs.len(), 1);
    assert_eq!(docs[0].title, "spec");
    assert_eq!(docs[0].source, teamai_core::project::DocSource::Repo);

    s.team
        .create_project_doc(teamai_core::project::ProjectDoc::new(
            project.id,
            "本地说明",
            "只在本地",
        ))
        .unwrap();
    let repo_docs: Vec<Value> = s
        .json_get(&format!(
            "/api/projects/{}/docs?source=repo",
            project.id
        ))
        .await;
    assert_eq!(repo_docs.len(), 1);
    assert_eq!(repo_docs[0]["title"], "spec");
    let local_docs: Vec<Value> = s
        .json_get(&format!(
            "/api/projects/{}/docs?source=local",
            project.id
        ))
        .await;
    assert_eq!(local_docs.len(), 1);
    assert_eq!(local_docs[0]["title"], "本地说明");
    let bad = s
        .client
        .get(format!(
            "{}/api/projects/{}/docs?source=bad",
            s.base, project.id
        ))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), 400);
}

#[tokio::test]
async fn 文档协同接口支持版本历史回滚与讨论() {
    let s = start("doc-collab").await;
    let project = s.team.projects().unwrap().into_iter().next().unwrap();
    let wang = s
        .team
        .create_member("小王", Some("wang@example.com".into()), teamai_core::org::Role::Member)
        .unwrap();
    let doc_url = format!("/api/projects/{}/docs", project.id);
    let res = s
        .post(&doc_url)
        .json(&json!({"title": "发布流程", "body": "1. 跑测试\n2. 发布"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);
    let doc: Value = res.json().await.unwrap();
    let did = doc["id"].as_str().unwrap().to_string();
    assert_eq!(doc["revision"], 1);

    let res = s
        .patch(&format!("{doc_url}/{did}"))
        .json(&json!({
            "body": "1. 跑全量测试\n2. 发布",
            "base_revision": 1,
            "message": "补充全量测试"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let edited: Value = res.json().await.unwrap();
    assert_eq!(edited["revision"], 2);
    let res = s
        .patch(&format!("{doc_url}/{did}"))
        .json(&json!({"body": "旧草稿", "base_revision": 1}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 409, "旧版本保存应返回冲突");

    let revisions: Vec<Value> = s
        .json_get(&format!("{doc_url}/{did}/revisions"))
        .await;
    assert_eq!(revisions.len(), 2);
    assert_eq!(revisions[0]["revision"], 2);
    assert_eq!(revisions[0]["note"], "补充全量测试");
    let res = s
        .post(&format!("{doc_url}/{did}/revisions/1/restore"))
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let restored: Value = res.json().await.unwrap();
    assert_eq!(restored["revision"], 3);
    assert_eq!(restored["body"], "1. 跑测试\n2. 发布");

    let comments_url = format!("{doc_url}/{did}/comments");
    let res = s
        .post(&comments_url)
        .json(&json!({"body": "@小王 请确认发布步骤", "quote": "跑全量测试"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);
    let root: Value = res.json().await.unwrap();
    let root_id = root["id"].as_str().unwrap().to_string();
    assert_eq!(root["quote"], "跑全量测试");
    let inbox = s.team.inbox_for(&wang, true, 20).unwrap();
    assert!(
        inbox
            .iter()
            .any(|item| item.kind == teamai_core::collab::InboxKind::Mentioned
                && item.title.contains("发布流程")),
        "被提及成员应收到文档通知，实际：{inbox:?}"
    );

    let res = s
        .post(&comments_url)
        .json(&json!({"body": "确认需要全量测试", "parent_id": root_id}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);
    let reply: Value = res.json().await.unwrap();
    let reply_id = reply["id"].as_str().unwrap().to_string();
    assert_eq!(reply["parent_id"], root_id);
    let comments: Vec<Value> = s.json_get(&comments_url).await;
    assert_eq!(comments.len(), 2);

    let comment_url = format!("{comments_url}/{root_id}");
    let res = s
        .patch(&comment_url)
        .json(&json!({"resolved": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    assert_eq!(res.json::<Value>().await.unwrap()["resolved"], true);
    let res = s
        .post(&comments_url)
        .json(&json!({"body": "已解决后还能回复吗", "parent_id": root_id}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400, "已解决讨论应拒绝新回复");

    let res = s
        .patch(&comment_url)
        .json(&json!({"resolved": false}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    assert_eq!(res.json::<Value>().await.unwrap()["resolved"], false);
    let reply_url = format!("{comments_url}/{reply_id}");
    let res = s
        .patch(&reply_url)
        .json(&json!({"body": "确认需要全量测试与回归"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    assert_eq!(
        res.json::<Value>().await.unwrap()["body"],
        "确认需要全量测试与回归"
    );
    let res = s
        .client
        .delete(format!("{}{comment_url}", s.base))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 204, "删除讨论根帖应成功");
    let comments: Vec<Value> = s.json_get(&comments_url).await;
    assert!(comments.is_empty(), "删除根帖应级联清理回复");
}

#[tokio::test]
async fn web工作台静态页面可免令牌访问且不暴露数据() {
    let s = start("web-workbench").await;
    let no_auth = |path: &str| {
        s.client
            .get(format!("{}{path}", s.base))
            .send()
    };

    let res = no_auth("/").await.unwrap();
    assert_eq!(res.status(), 200);
    assert!(
        res.headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.starts_with("text/html")),
        "首页应返回 HTML"
    );
    assert_eq!(
        res.headers()
            .get(reqwest::header::X_FRAME_OPTIONS)
            .and_then(|v| v.to_str().ok()),
        Some("DENY")
    );
    let csp = res
        .headers()
        .get(reqwest::header::CONTENT_SECURITY_POLICY)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    assert!(csp.contains("default-src 'self'"), "应带 CSP：{csp}");
    assert!(csp.contains("connect-src 'self' ws: wss:"), "CSP 应允许 WebSocket");
    let html = res.text().await.unwrap();
    assert!(html.contains("TeamAI"), "首页应包含工作台品牌");
    assert!(html.contains("/app.js"), "首页应引用内嵌脚本");
    assert!(!html.contains(TOKEN), "页面不应包含服务端令牌");

    let res = no_auth("/app.css").await.unwrap();
    assert_eq!(res.status(), 200);
    assert!(
        res.headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.starts_with("text/css"))
    );
    assert!(res.text().await.unwrap().contains("--accent"));

    let res = no_auth("/app.js").await.unwrap();
    assert_eq!(res.status(), 200);
    assert!(
        res.headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.starts_with("text/javascript"))
    );
    let js = res.text().await.unwrap();
    assert!(js.contains("TeamAI Web 工作台"));
    assert!(js.contains("/inbox/unread_count"));
    assert!(js.contains("data-form"));

    let res = no_auth("/manifest.webmanifest").await.unwrap();
    assert_eq!(res.status(), 200);
    let manifest: Value = res.json().await.unwrap();
    assert_eq!(manifest["start_url"], "/");
    assert_eq!(manifest["display"], "standalone");
    assert!(manifest["icons"][0]["src"].is_string());

    let res = no_auth("/sw.js").await.unwrap();
    assert_eq!(res.status(), 200);
    let sw = res.text().await.unwrap();
    assert!(sw.contains("teamai-web-v1"), "Service Worker 应有缓存版本");
    assert!(sw.contains("pathname.startsWith(\"/api/\")"), "Service Worker 应跳过 API");

    let res = no_auth("/icon.svg").await.unwrap();
    assert_eq!(res.status(), 200);
    assert!(
        res.headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.starts_with("image/svg+xml"))
    );
    assert!(res.text().await.unwrap().contains("<svg"));

    for path in ["/api/issues", "/api/workspace", "/api/inbox"] {
        let res = no_auth(path).await.unwrap();
        assert_eq!(res.status(), 401, "{path} 仍然需要令牌");
    }
}

#[tokio::test]
async fn webhook渠道推送与事件通知() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
    let hook = axum::Router::new().route(
        "/hook",
        axum::routing::post(move |axum::Json(payload): axum::Json<Value>| {
            let tx = tx.clone();
            async move {
                let _ = tx.send(payload);
                axum::http::StatusCode::OK
            }
        }),
    );
    let hook_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hook_addr = hook_listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(hook_listener, hook).await;
    });

    let s = start("webhook-notify").await;
    let hook_url = format!("http://{hook_addr}/hook");
    let mut channel = teamai_core::integration::Channel::new(
        s.team.workspace().id,
        teamai_core::integration::ChannelKind::Webhook,
        "构建通知",
    );
    channel.room = Some(hook_url.clone());
    channel.enabled = true;
    channel.config = json!({ "secret": "hook-secret" });
    let channel = s.team.create_channel(channel).unwrap();

    // 事件自动推送：建任务触发 IssueCreated
    s.team.create_issue(NewIssue::new("通知任务")).unwrap();
    let payload = tokio::time::timeout(Duration::from_secs(3), rx.recv())
        .await
        .expect("应收到事件 Webhook 推送")
        .unwrap();
    assert_eq!(payload["event"]["type"], "issue_created");
    assert_eq!(payload["channel"], "构建通知");
    assert!(payload["text"].as_str().unwrap().contains("通知任务"));

    // 手动推送接口
    let res = s
        .client
        .post(format!("{}/api/channels/{}/notify", s.base, channel.id))
        .bearer_auth(TOKEN)
        .json(&json!({ "text": "手动测试" }))
        .send()
        .await
        .unwrap();
    assert!(res.status().is_success(), "{}", res.status());
    let payload = tokio::time::timeout(Duration::from_secs(3), rx.recv())
        .await
        .expect("应收到手动 Webhook 推送")
        .unwrap();
    assert_eq!(payload["text"], "手动测试");
    assert!(payload["event"].is_null());

    // 非 Webhook 平台不支持通用出站
    let slack = teamai_core::integration::Channel::new(
        s.team.workspace().id,
        teamai_core::integration::ChannelKind::Slack,
        "Slack 群",
    );
    let slack = s.team.create_channel(slack).unwrap();
    let res = s
        .client
        .post(format!("{}/api/channels/{}/notify", s.base, slack.id))
        .bearer_auth(TOKEN)
        .json(&json!({ "text": "不支持" }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400);
    assert_eq!(rx.try_recv().ok().is_some(), false);
}

async fn start_hook_at(
    path: &'static str,
) -> (
    String,
    tokio::sync::mpsc::UnboundedReceiver<Value>,
) {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
    let hook = axum::Router::new().route(
        path,
        axum::routing::post(move |axum::Json(payload): axum::Json<Value>| {
            let tx = tx.clone();
            async move {
                let _ = tx.send(payload);
                axum::http::StatusCode::OK
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, hook).await;
    });
    (format!("http://{addr}"), rx)
}

async fn create_channel(
    s: &Served,
    kind: teamai_core::integration::ChannelKind,
    name: &str,
    room: Option<String>,
    config: Value,
) -> teamai_core::integration::Channel {
    let mut channel = teamai_core::integration::Channel::new(s.team.workspace().id, kind, name);
    channel.room = room;
    channel.config = config;
    s.team.create_channel(channel).unwrap()
}

async fn notify(
    s: &Served,
    channel: &teamai_core::integration::Channel,
    text: &str,
) -> reqwest::Response {
    s.client
        .post(format!("{}/api/channels/{}/notify", s.base, channel.id))
        .bearer_auth(TOKEN)
        .json(&json!({ "text": text }))
        .send()
        .await
        .unwrap()
}

#[tokio::test]
async fn slack入站验签与转任务() {
    use teamai_core::integration::ChannelKind;

    let s = start("slack-inbound").await;
    let mut channel = create_channel(
        &s,
        ChannelKind::Slack,
        "Slack 入站",
        None,
        json!({"signing_secret": "slack-secret"}),
    )
    .await;
    channel.enabled = true;
    let channel = s.team.update_channel(channel).unwrap();
    let url = format!("{}/webhooks/channels/{}/slack", s.base, channel.id);
    let ts = (teamai_core::time::now_ms() / 1000).to_string();

    let body = json!({"type": "url_verification", "challenge": "abc123"}).to_string();
    let sig = teamai_service::slack_signature("slack-secret", &ts, &body);
    let res = s
        .client
        .post(&url)
        .header("X-Slack-Request-Timestamp", &ts)
        .header("X-Slack-Signature", &sig)
        .body(body.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let payload: Value = res.json().await.unwrap();
    assert_eq!(payload["challenge"], "abc123");

    let body = json!({
        "type": "event_callback",
        "event_id": "Ev-duplicate-1",
        "event": {"type": "message", "text": "Slack 来的任务", "channel": "C1"}
    })
    .to_string();
    let sig = teamai_service::slack_signature("slack-secret", &ts, &body);
    let res = s
        .client
        .post(&url)
        .header("X-Slack-Request-Timestamp", &ts)
        .header("X-Slack-Signature", &sig)
        .body(body.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let payload: Value = res.json().await.unwrap();
    assert_eq!(payload["ignored"], false);
    assert_eq!(payload["title"], "Slack 来的任务");
    let issues = s.team.issues(&teamai_store::IssueFilter::default()).unwrap();
    assert!(issues.iter().any(|i| i.title == "Slack 来的任务"));

    let res = s
        .client
        .post(&url)
        .header("X-Slack-Request-Timestamp", &ts)
        .header("X-Slack-Signature", &sig)
        .body(body.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let payload: Value = res.json().await.unwrap();
    assert_eq!(payload["ignored"], true);
    assert_eq!(payload["reason"], "重复事件，已忽略");
    assert_eq!(
        s.team.issues(&teamai_store::IssueFilter::default()).unwrap().len(),
        issues.len()
    );

    let body = json!({
        "type": "event_callback",
        "event": {"type": "message", "bot_id": "B1", "text": "机器人消息"}
    })
    .to_string();
    let sig = teamai_service::slack_signature("slack-secret", &ts, &body);
    let res = s
        .client
        .post(&url)
        .header("X-Slack-Request-Timestamp", &ts)
        .header("X-Slack-Signature", &sig)
        .body(body.clone())
        .send()
        .await
        .unwrap();
    let payload: Value = res.json().await.unwrap();
    assert_eq!(payload["ignored"], true);
    assert_eq!(
        s.team.issues(&teamai_store::IssueFilter::default()).unwrap().len(),
        issues.len()
    );

    let res = s
        .client
        .post(&url)
        .header("X-Slack-Request-Timestamp", &ts)
        .header("X-Slack-Signature", "v0=bad")
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 403);
}

#[tokio::test]
async fn feishu入站校验与转任务() {
    use teamai_core::integration::ChannelKind;

    let s = start("feishu-inbound").await;
    let mut channel = create_channel(
        &s,
        ChannelKind::Feishu,
        "飞书入站",
        None,
        json!({"verification_token": "feishu-token"}),
    )
    .await;
    channel.enabled = true;
    let channel = s.team.update_channel(channel).unwrap();
    let url = format!("{}/webhooks/channels/{}/feishu", s.base, channel.id);

    let res = s
        .client
        .post(&url)
        .json(&json!({
            "type": "url_verification",
            "token": "feishu-token",
            "challenge": "xyz"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let payload: Value = res.json().await.unwrap();
    assert_eq!(payload["challenge"], "xyz");

    let res = s
        .client
        .post(&url)
        .json(&json!({
            "type": "url_verification",
            "token": "wrong",
            "challenge": "xyz"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 403);

    let content = json!({"text": "@_user_1 飞书来的任务"}).to_string();
    let body = json!({
        "schema": "2.0",
        "header": {
            "event_type": "im.message.receive_v1",
            "token": "feishu-token",
            "event_id": "fe-dup-1"
        },
        "event": {
            "sender": {"sender_type": "user"},
            "message": {"message_type": "text", "content": content}
        }
    });
    let res = s
        .client
        .post(&url)
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let payload: Value = res.json().await.unwrap();
    assert_eq!(payload["ignored"], false);
    assert_eq!(payload["title"], "飞书来的任务");
    let issues = s.team.issues(&teamai_store::IssueFilter::default()).unwrap();
    assert!(issues.iter().any(|i| i.title == "飞书来的任务"));

    let res = s
        .client
        .post(&url)
        .json(&body)
        .send()
        .await
        .unwrap();
    let payload: Value = res.json().await.unwrap();
    assert_eq!(payload["ignored"], true);
    assert_eq!(payload["reason"], "重复事件，已忽略");
    assert_eq!(
        s.team.issues(&teamai_store::IssueFilter::default()).unwrap().len(),
        issues.len()
    );

    let bot_body = json!({
        "schema": "2.0",
        "header": {"event_type": "im.message.receive_v1", "token": "feishu-token"},
        "event": {
            "sender": {"sender_type": "app"},
            "message": {"message_type": "text", "content": content}
        }
    });
    let res = s
        .client
        .post(&url)
        .json(&bot_body)
        .send()
        .await
        .unwrap();
    let payload: Value = res.json().await.unwrap();
    assert_eq!(payload["ignored"], true);
    assert_eq!(
        s.team.issues(&teamai_store::IssueFilter::default()).unwrap().len(),
        issues.len()
    );

    let image_body = json!({
        "schema": "2.0",
        "header": {"event_type": "im.message.receive_v1", "token": "feishu-token"},
        "event": {
            "sender": {"sender_type": "user"},
            "message": {"message_type": "image", "content": "{}"}
        }
    });
    let res = s
        .client
        .post(&url)
        .json(&image_body)
        .send()
        .await
        .unwrap();
    let payload: Value = res.json().await.unwrap();
    assert_eq!(payload["ignored"], true);
    assert_eq!(
        s.team.issues(&teamai_store::IssueFilter::default()).unwrap().len(),
        issues.len()
    );
}

#[tokio::test]
async fn dingtalk入站验签与转任务() {
    use teamai_core::integration::ChannelKind;

    let s = start("dingtalk-inbound").await;
    let mut channel = create_channel(
        &s,
        ChannelKind::DingTalk,
        "钉钉入站",
        None,
        json!({"signing_secret": "ding-secret"}),
    )
    .await;
    channel.enabled = true;
    let channel = s.team.update_channel(channel).unwrap();
    let url = format!("{}/webhooks/channels/{}/dingtalk", s.base, channel.id);
    let ts = teamai_core::time::now_ms().to_string();
    let body = json!({
        "msgtype": "text",
        "text": {"content": "钉钉来的任务"},
        "msgId": "ding-dup-1",
        "senderNick": "张三"
    })
    .to_string();
    let sig = teamai_service::dingtalk_signature("ding-secret", &ts);
    let res = s
        .client
        .post(&url)
        .header("timestamp", &ts)
        .header("sign", &sig)
        .body(body.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let payload: Value = res.json().await.unwrap();
    assert_eq!(payload["ignored"], false);
    assert_eq!(payload["title"], "钉钉来的任务");
    assert!(s
        .team
        .issues(&teamai_store::IssueFilter::default())
        .unwrap()
        .iter()
        .any(|i| i.title == "钉钉来的任务"));
    let count = s
        .team
        .issues(&teamai_store::IssueFilter::default())
        .unwrap()
        .len();
    let res = s
        .client
        .post(&url)
        .header("timestamp", &ts)
        .header("sign", &sig)
        .body(body)
        .send()
        .await
        .unwrap();
    let payload: Value = res.json().await.unwrap();
    assert_eq!(payload["ignored"], true);
    assert_eq!(payload["reason"], "重复事件，已忽略");
    assert_eq!(
        s.team
            .issues(&teamai_store::IssueFilter::default())
            .unwrap()
            .len(),
        count
    );

    let encoded = sig.replace('+', "%2B").replace('/', "%2F").replace('=', "%3D");
    let body = json!({
        "msgtype": "text",
        "text": {"content": "钉钉编码签名"}
    })
    .to_string();
    let res = s
        .client
        .post(&url)
        .header("timestamp", &ts)
        .header("sign", &encoded)
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let payload: Value = res.json().await.unwrap();
    assert_eq!(payload["ignored"], false);
    assert_eq!(payload["title"], "钉钉编码签名");

    let res = s
        .client
        .post(&url)
        .header("timestamp", &ts)
        .header("sign", "bad")
        .body(json!({"msgtype": "text", "text": {"content": "x"}}).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 403);

    let old_ts = (teamai_core::time::now_ms() - 1_000_000).to_string();
    let old_sig = teamai_service::dingtalk_signature("ding-secret", &old_ts);
    let res = s
        .client
        .post(&url)
        .header("timestamp", &old_ts)
        .header("sign", &old_sig)
        .body(json!({"msgtype": "text", "text": {"content": "x"}}).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 403);

    let count = s
        .team
        .issues(&teamai_store::IssueFilter::default())
        .unwrap()
        .len();
    let res = s
        .client
        .post(&url)
        .header("timestamp", &ts)
        .header("sign", &sig)
        .body(json!({"msgtype": "image", "text": {"content": "忽略"}}).to_string())
        .send()
        .await
        .unwrap();
    let payload: Value = res.json().await.unwrap();
    assert_eq!(payload["ignored"], true);
    assert_eq!(
        s.team
            .issues(&teamai_store::IssueFilter::default())
            .unwrap()
            .len(),
        count
    );
}

#[tokio::test]
async fn telegram入站校验与转任务() {
    use teamai_core::integration::ChannelKind;

    let s = start("telegram-inbound").await;
    let mut channel = create_channel(
        &s,
        ChannelKind::Telegram,
        "Telegram 入站",
        Some("1001".into()),
        json!({"webhook_secret": "tg-secret", "token": "bot-token"}),
    )
    .await;
    channel.enabled = true;
    let channel = s.team.update_channel(channel).unwrap();
    let url = format!("{}/webhooks/channels/{}/telegram", s.base, channel.id);

    let body = json!({
        "update_id": 1,
        "message": {
            "message_id": 10,
            "chat": {"id": 1001},
            "text": "Telegram 来的任务"
        }
    })
    .to_string();
    let res = s
        .client
        .post(&url)
        .header("X-Telegram-Bot-Api-Secret-Token", "tg-secret")
        .body(body.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let payload: Value = res.json().await.unwrap();
    assert_eq!(payload["ignored"], false);
    assert_eq!(payload["title"], "Telegram 来的任务");
    let count = s
        .team
        .issues(&teamai_store::IssueFilter::default())
        .unwrap()
        .len();
    assert_eq!(count, 1);

    let res = s
        .client
        .post(&url)
        .header("X-Telegram-Bot-Api-Secret-Token", "tg-secret")
        .body(body.clone())
        .send()
        .await
        .unwrap();
    let payload: Value = res.json().await.unwrap();
    assert_eq!(payload["ignored"], true);
    assert_eq!(payload["reason"], "重复事件，已忽略");
    assert_eq!(
        s.team
            .issues(&teamai_store::IssueFilter::default())
            .unwrap()
            .len(),
        count
    );

    let res = s
        .client
        .post(&url)
        .header("X-Telegram-Bot-Api-Secret-Token", "wrong")
        .body(body.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 403);

    let other_chat = json!({
        "message": {"chat": {"id": 9999}, "text": "别的会话"}
    })
    .to_string();
    let res = s
        .client
        .post(&url)
        .header("X-Telegram-Bot-Api-Secret-Token", "tg-secret")
        .body(other_chat)
        .send()
        .await
        .unwrap();
    let payload: Value = res.json().await.unwrap();
    assert_eq!(payload["ignored"], true);
    assert_eq!(
        s.team
            .issues(&teamai_store::IssueFilter::default())
            .unwrap()
            .len(),
        count
    );

    let photo = json!({
        "message": {"chat": {"id": 1001}, "photo": [{"file_id": "f1"}]}
    })
    .to_string();
    let res = s
        .client
        .post(&url)
        .header("X-Telegram-Bot-Api-Secret-Token", "tg-secret")
        .body(photo)
        .send()
        .await
        .unwrap();
    let payload: Value = res.json().await.unwrap();
    assert_eq!(payload["ignored"], true);
    assert_eq!(
        s.team
            .issues(&teamai_store::IssueFilter::default())
            .unwrap()
            .len(),
        count
    );
}

#[tokio::test]
async fn wecom入站校验与转任务() {
    use teamai_core::integration::ChannelKind;

    let s = start("wecom-inbound").await;
    let key = "abcdefghijklmnopqrstuvwxyz0123456789ABCDEFG";
    let mut channel = create_channel(
        &s,
        ChannelKind::WeCom,
        "企微入站",
        None,
        json!({
            "token": "wecom-token",
            "encoding_aes_key": key,
            "corpid": "corp1"
        }),
    )
    .await;
    channel.enabled = true;
    let channel = s.team.update_channel(channel).unwrap();
    let url = format!("{}/webhooks/channels/{}/wecom", s.base, channel.id);

    let timestamp = "1700000000";
    let nonce = "nonce1";
    let echostr = teamai_service::wecom_encrypt_payload(key, "corp1", "hello-echo").unwrap();
    let sig = teamai_service::wecom_signature("wecom-token", timestamp, nonce, &echostr);
    let res = s
        .client
        .get(&url)
        .query(&[
            ("msg_signature", sig.as_str()),
            ("timestamp", timestamp),
            ("nonce", nonce),
            ("echostr", echostr.as_str()),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    assert_eq!(res.text().await.unwrap(), "hello-echo");

    let inner = "<xml><ToUserName><![CDATA[corp1]]></ToUserName><FromUserName><![CDATA[zhangsan]]></FromUserName><MsgType><![CDATA[text]]></MsgType><Content><![CDATA[企微来的任务]]></Content><MsgId>1</MsgId></xml>";
    let encrypted = teamai_service::wecom_encrypt_payload(key, "corp1", inner).unwrap();
    let outer = format!(
        "<xml><ToUserName><![CDATA[corp1]]></ToUserName><Encrypt><![CDATA[{encrypted}]]></Encrypt><AgentID><![CDATA[1]]></AgentID></xml>"
    );
    let sig = teamai_service::wecom_signature("wecom-token", timestamp, nonce, &encrypted);
    let res = s
        .client
        .post(&url)
        .query(&[
            ("msg_signature", sig.as_str()),
            ("timestamp", timestamp),
            ("nonce", nonce),
        ])
        .body(outer.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    assert_eq!(res.text().await.unwrap(), "success");
    let issues = s.team.issues(&teamai_store::IssueFilter::default()).unwrap();
    assert!(issues.iter().any(|i| i.title == "企微来的任务"));

    let res = s
        .client
        .post(&url)
        .query(&[
            ("msg_signature", sig.as_str()),
            ("timestamp", timestamp),
            ("nonce", nonce),
        ])
        .body(outer.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    assert_eq!(
        s.team.issues(&teamai_store::IssueFilter::default()).unwrap().len(),
        issues.len()
    );

    let res = s
        .client
        .post(&url)
        .query(&[
            ("msg_signature", "bad"),
            ("timestamp", timestamp),
            ("nonce", nonce),
        ])
        .body(outer)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 403);
}

#[tokio::test]
async fn feishu加密事件入站() {
    use teamai_core::integration::ChannelKind;

    let s = start("feishu-encrypted").await;
    let mut channel = create_channel(
        &s,
        ChannelKind::Feishu,
        "飞书加密入站",
        None,
        json!({"verification_token": "ft", "encrypt_key": "enc-key"}),
    )
    .await;
    channel.enabled = true;
    let channel = s.team.update_channel(channel).unwrap();
    let url = format!("{}/webhooks/channels/{}/feishu", s.base, channel.id);

    let challenge_plain = json!({
        "type": "url_verification",
        "challenge": "enc-challenge",
        "token": "ft"
    })
    .to_string();
    let challenge_enc =
        teamai_service::feishu_encrypt_payload("enc-key", &challenge_plain).unwrap();
    let res = s
        .client
        .post(&url)
        .body(json!({"encrypt": challenge_enc}).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["challenge"], "enc-challenge");

    let event_plain = json!({
        "token": "ft",
        "header": {"event_type": "im.message.receive_v1"},
        "event": {
            "sender": {"sender_type": "user"},
            "message": {
                "message_type": "text",
                "content": json!({"text": "飞书加密来的任务"}).to_string()
            }
        }
    })
    .to_string();
    let event_enc = teamai_service::feishu_encrypt_payload("enc-key", &event_plain).unwrap();
    let outer = json!({"encrypt": event_enc}).to_string();
    let ts = "1700000000";
    let nonce = "feishu-nonce";
    let sig = teamai_service::feishu_event_signature("enc-key", ts, nonce, &outer);
    let res = s
        .client
        .post(&url)
        .header("X-Lark-Signature", &sig)
        .header("X-Lark-Request-Timestamp", ts)
        .header("X-Lark-Request-Nonce", nonce)
        .body(outer.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["ignored"], false);
    assert_eq!(body["title"], "飞书加密来的任务");
    assert!(s
        .team
        .issues(&teamai_store::IssueFilter::default())
        .unwrap()
        .iter()
        .any(|i| i.title == "飞书加密来的任务"));

    let res = s
        .client
        .post(&url)
        .header("X-Lark-Signature", "bad")
        .header("X-Lark-Request-Timestamp", ts)
        .header("X-Lark-Request-Nonce", nonce)
        .body(outer)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 403);
}

#[tokio::test]
async fn 任务列表支持逾期筛选() {
    let s = start("overdue-filter").await;
    let mut overdue = NewIssue::new("逾期任务");
    overdue.due_at = Some(teamai_core::time::parse_date_ms("2020-01-01").unwrap());
    let overdue = s.team.create_issue(overdue).unwrap();
    let mut future = NewIssue::new("未来任务");
    future.due_at = Some(teamai_core::time::parse_date_ms("2999-01-01").unwrap());
    s.team.create_issue(future).unwrap();
    let mut done = NewIssue::new("已完成逾期任务");
    done.due_at = Some(teamai_core::time::parse_date_ms("2020-01-01").unwrap());
    let done = s.team.create_issue(done).unwrap();
    s.team
        .move_issue_to(done.id, teamai_core::workflow::StateCategory::Done)
        .unwrap();

    let res = s
        .client
        .get(format!("{}/api/issues", s.base))
        .bearer_auth(TOKEN)
        .query(&[("overdue", "1")])
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let body: Value = res.json().await.unwrap();
    let issues = body.as_array().unwrap();
    assert_eq!(issues.len(), 1, "{body}");
    assert_eq!(issues[0]["id"], overdue.id.to_string());
}

#[tokio::test]
async fn 全局搜索覆盖项目智能体技能() {
    let s = start("search-extra").await;
    let ws = s.team.workspace().id;
    s.team
        .create_project(teamai_core::project::Project::new(ws, "登录项目", "LOGIN"))
        .unwrap();
    s.team
        .create_agent(teamai_core::agent::Agent::new(ws, "登录助手", "mcode"))
        .unwrap();
    s.team
        .create_skill(teamai_core::org::Skill::new(ws, "登录技能", "处理登录"))
        .unwrap();
    let res = s
        .client
        .get(format!("{}/api/search", s.base))
        .bearer_auth(TOKEN)
        .query(&[("q", "登录")])
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["total"], 3, "{body}");
    assert_eq!(body["projects"][0]["key"], "LOGIN");
    assert_eq!(body["projects"][0]["name"], "登录项目");
    assert_eq!(body["agents"][0]["name"], "登录助手");
    assert_eq!(body["skills"][0]["name"], "登录技能");
}

#[tokio::test]
async fn 任务列表支持排序() {
    use teamai_core::issue::IssuePriority;

    let s = start("issue-sort").await;
    let mut low = NewIssue::new("低优先");
    low.priority = IssuePriority::Low;
    s.team.create_issue(low).unwrap();
    let mut high = NewIssue::new("高优先");
    high.priority = IssuePriority::Urgent;
    s.team.create_issue(high).unwrap();
    let mut early = NewIssue::new("截止早");
    early.priority = IssuePriority::Medium;
    early.due_at = Some(teamai_core::time::parse_date_ms("2020-01-01").unwrap());
    s.team.create_issue(early).unwrap();
    let mut late = NewIssue::new("截止晚");
    late.priority = IssuePriority::High;
    late.due_at = Some(teamai_core::time::parse_date_ms("2030-01-01").unwrap());
    s.team.create_issue(late).unwrap();

    let res = s
        .client
        .get(format!("{}/api/issues", s.base))
        .bearer_auth(TOKEN)
        .query(&[("sort", "priority")])
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let body: Value = res.json().await.unwrap();
    let titles: Vec<&str> = body
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["title"].as_str().unwrap())
        .collect();
    assert_eq!(titles, vec!["高优先", "截止晚", "截止早", "低优先"]);

    let res = s
        .client
        .get(format!("{}/api/issues", s.base))
        .bearer_auth(TOKEN)
        .query(&[("sort", "due")])
        .send()
        .await
        .unwrap();
    let body: Value = res.json().await.unwrap();
    let titles: Vec<&str> = body
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["title"].as_str().unwrap())
        .collect();
    assert_eq!(&titles[..2], &["截止早", "截止晚"]);

    let res = s
        .client
        .get(format!("{}/api/issues", s.base))
        .bearer_auth(TOKEN)
        .query(&[("sort", "bad")])
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400);
}

#[tokio::test]
async fn 任务列表支持分页() {
    let s = start("issue-page").await;
    for title in ["一", "二", "三"] {
        s.team.create_issue(NewIssue::new(title)).unwrap();
    }
    let res = s
        .client
        .get(format!("{}/api/issues", s.base))
        .bearer_auth(TOKEN)
        .query(&[("limit", "1"), ("offset", "1")])
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let body: Value = res.json().await.unwrap();
    let issues = body.as_array().unwrap();
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0]["title"], "二");

    let res = s
        .client
        .get(format!("{}/api/issues", s.base))
        .bearer_auth(TOKEN)
        .query(&[("offset", "2")])
        .send()
        .await
        .unwrap();
    let body: Value = res.json().await.unwrap();
    let issues = body.as_array().unwrap();
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0]["title"], "三");
}

#[tokio::test]
async fn autopilot能轮换webhook密钥() {
    use teamai_core::automation::{Autopilot, TriggerKind};

    let s = start("autopilot-rotate-secret").await;
    let mut auto = Autopilot::new(s.team.workspace().id, "轮换密钥", "检查构建");
    auto.trigger = TriggerKind::Webhook;
    let auto = s.team.create_autopilot(auto).unwrap();
    let old = auto.webhook_secret.clone().unwrap();
    let res = s
        .client
        .post(format!(
            "{}/api/autopilots/{}/rotate-secret",
            s.base, auto.id
        ))
        .bearer_auth(TOKEN)
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let body: Value = res.json().await.unwrap();
    let new = body["webhook_secret"].as_str().unwrap();
    assert_ne!(new, old);
    let saved = s
        .team
        .autopilots()
        .unwrap()
        .into_iter()
        .find(|a| a.id == auto.id)
        .unwrap();
    assert_eq!(saved.webhook_secret.as_deref(), Some(new));

    let mut cron = Autopilot::new(s.team.workspace().id, "定时任务", "检查");
    cron.trigger = TriggerKind::Cron;
    cron.cron_expr = Some("0 9 * * *".into());
    let cron = s.team.create_autopilot(cron).unwrap();
    let res = s
        .client
        .post(format!(
            "{}/api/autopilots/{}/rotate-secret",
            s.base, cron.id
        ))
        .bearer_auth(TOKEN)
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400);
}

#[tokio::test]
async fn 收件箱支持按类型筛选() {
    use teamai_core::collab::{InboxItem, InboxKind};

    let s = start("inbox-kind").await;
    let ws = s.team.workspace().id;
    let me = s.team.me().id;
    let normal = InboxItem::new(ws, me, InboxKind::Assigned, "普通通知");
    let overdue = InboxItem::new(ws, me, InboxKind::Overdue, "逾期通知");
    s.team.store().insert_inbox(&normal).unwrap();
    s.team.store().insert_inbox(&overdue).unwrap();

    let res = s
        .client
        .get(format!("{}/api/inbox", s.base))
        .bearer_auth(TOKEN)
        .query(&[("kind", "overdue")])
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let body: Value = res.json().await.unwrap();
    let items = body.as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["title"], "逾期通知");
    assert_eq!(items[0]["kind"], "overdue");

    let res = s
        .client
        .get(format!("{}/api/inbox", s.base))
        .bearer_auth(TOKEN)
        .query(&[("kind", "assigned,overdue")])
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body.as_array().unwrap().len(), 2);

    let res = s
        .client
        .get(format!("{}/api/inbox/unread_count", s.base))
        .bearer_auth(TOKEN)
        .query(&[("kind", "assigned,overdue")])
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["count"], 2);
    let res = s
        .client
        .get(format!("{}/api/inbox/unread_count", s.base))
        .bearer_auth(TOKEN)
        .query(&[("kind", "overdue")])
        .send()
        .await
        .unwrap();
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["count"], 1);

    let res = s
        .client
        .post(format!("{}/api/inbox/read_all", s.base))
        .bearer_auth(TOKEN)
        .query(&[("kind", "overdue")])
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["marked"], 1);
    let unread: Vec<Value> = s.json_get("/api/inbox?unread_only=1").await;
    assert_eq!(unread.len(), 1);
    assert_eq!(unread[0]["title"], "普通通知");

    let res = s
        .client
        .post(format!("{}/api/inbox/read_all", s.base))
        .bearer_auth(TOKEN)
        .query(&[("kind", "assigned,overdue")])
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["marked"], 1);
    let unread: Vec<Value> = s.json_get("/api/inbox?unread_only=1").await;
    assert!(unread.is_empty());

    let res = s
        .client
        .get(format!("{}/api/inbox", s.base))
        .bearer_auth(TOKEN)
        .query(&[("kind", "bad-kind")])
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400);

    let res = s
        .client
        .post(format!("{}/api/inbox/read_all", s.base))
        .bearer_auth(TOKEN)
        .query(&[("kind", "bad-kind")])
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400);
}

#[tokio::test]
async fn 任务复制接口() {
    use teamai_core::issue::IssuePriority;

    let s = start("issue-clone").await;
    let mut new = NewIssue::new("原始任务");
    new.body = "复制正文".into();
    new.priority = IssuePriority::High;
    let original = s.team.create_issue(new).unwrap();
    let res = s
        .client
        .post(format!("{}/api/issues/{}/clone", s.base, original.id))
        .bearer_auth(TOKEN)
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);
    let body: Value = res.json().await.unwrap();
    assert_ne!(body["id"], original.id.to_string());
    assert_eq!(body["title"], "原始任务（副本）");
    assert_eq!(body["body"], "复制正文");
    assert_eq!(body["priority"], "high");

    let res = s
        .client
        .post(format!("{}/api/issues/{}/clone", s.base, original.id))
        .bearer_auth(TOKEN)
        .json(&json!({"title": "指定标题"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["title"], "指定标题");
}

#[tokio::test]
async fn 任务列表支持按创建人筛选() {
    use teamai_core::org::Role;

    let s = start("issue-creator-filter").await;
    let zhang = s
        .team
        .create_member("张三", None, Role::Member)
        .unwrap();
    s.team.create_issue(NewIssue::new("我创建的")).unwrap();
    let state_id = s
        .team
        .states()
        .unwrap()
        .into_iter()
        .find(|st| st.category == teamai_core::workflow::StateCategory::Todo)
        .unwrap()
        .id;
    let mut other = teamai_core::issue::Issue::new(
        s.team.workspace().id,
        None,
        0,
        "张三创建的",
        state_id,
    );
    other.creator = Some(zhang.id);
    s.team.store().insert_issue(&mut other).unwrap();

    let res = s
        .client
        .get(format!("{}/api/issues", s.base))
        .bearer_auth(TOKEN)
        .query(&[("creator", "我")])
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let body: Value = res.json().await.unwrap();
    let issues = body.as_array().unwrap();
    assert_eq!(issues.len(), 1, "{body}");
    assert_eq!(issues[0]["title"], "我创建的");

    let res = s
        .client
        .get(format!("{}/api/issues", s.base))
        .bearer_auth(TOKEN)
        .query(&[("creator", "张三")])
        .send()
        .await
        .unwrap();
    let body: Value = res.json().await.unwrap();
    let issues = body.as_array().unwrap();
    assert_eq!(issues.len(), 1, "{body}");
    assert_eq!(issues[0]["title"], "张三创建的");

    let res = s
        .client
        .get(format!("{}/api/issues", s.base))
        .bearer_auth(TOKEN)
        .query(&[("creator", "不存在")])
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400);
}

#[tokio::test]
async fn 任务列表支持按父任务筛选() {
    let s = start("issue-parent-filter").await;
    let parent = s.team.create_issue(NewIssue::new("父任务")).unwrap();
    let mut child = NewIssue::new("子任务");
    child.parent = Some(parent.id);
    s.team.create_issue(child).unwrap();
    s.team.create_issue(NewIssue::new("无关任务")).unwrap();

    let res = s
        .client
        .get(format!("{}/api/issues", s.base))
        .bearer_auth(TOKEN)
        .query(&[("parent", parent.id.to_string())])
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let body: Value = res.json().await.unwrap();
    let issues = body.as_array().unwrap();
    assert_eq!(issues.len(), 1, "{body}");
    assert_eq!(issues[0]["title"], "子任务");

    let res = s
        .client
        .get(format!("{}/api/issues", s.base))
        .bearer_auth(TOKEN)
        .query(&[("parent", "none")])
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let body: Value = res.json().await.unwrap();
    let roots = body.as_array().unwrap();
    assert_eq!(roots.len(), 2, "{body}");
    assert!(roots.iter().all(|i| i["title"] != "子任务"));

    let res = s
        .client
        .get(format!("{}/api/issues", s.base))
        .bearer_auth(TOKEN)
        .query(&[("parent", "不存在")])
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400);
}

#[tokio::test]
async fn 任务列表支持按多个标签筛选() {
    let s = start("issue-label-filter").await;
    let urgent = s.team.create_label("紧急", "#ff0000").unwrap();
    let backend = s.team.create_label("后端", "#00ff00").unwrap();
    s.team
        .create_issue(
            NewIssue::new("双标签任务")
                .label(urgent.id)
                .label(backend.id),
        )
        .unwrap();
    s.team
        .create_issue(NewIssue::new("单标签任务").label(urgent.id))
        .unwrap();

    let res = s
        .client
        .get(format!("{}/api/issues", s.base))
        .bearer_auth(TOKEN)
        .query(&[("label", "紧急,后端")])
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let body: Value = res.json().await.unwrap();
    let issues = body.as_array().unwrap();
    assert_eq!(issues.len(), 1, "{body}");
    assert_eq!(issues[0]["title"], "双标签任务");

    let res = s
        .client
        .get(format!("{}/api/issues", s.base))
        .bearer_auth(TOKEN)
        .query(&[("label", "紧急")])
        .send()
        .await
        .unwrap();
    let body: Value = res.json().await.unwrap();
    assert_eq!(body.as_array().unwrap().len(), 2);

    let res = s
        .client
        .get(format!("{}/api/issues", s.base))
        .bearer_auth(TOKEN)
        .query(&[("label", "紧急"), ("limit", "1")])
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    assert_eq!(
        res.headers()
            .get("x-total-count")
            .and_then(|v| v.to_str().ok()),
        Some("2")
    );
    let body: Value = res.json().await.unwrap();
    assert_eq!(body.as_array().unwrap().len(), 1);

    s.team.create_issue(NewIssue::new("无标签任务")).unwrap();
    let res = s
        .client
        .get(format!("{}/api/issues", s.base))
        .bearer_auth(TOKEN)
        .query(&[("unlabeled", "1")])
        .send()
        .await
        .unwrap();
    let body: Value = res.json().await.unwrap();
    let unlabeled = body.as_array().unwrap();
    assert_eq!(unlabeled.len(), 1, "{body}");
    assert_eq!(unlabeled[0]["title"], "无标签任务");
}

#[tokio::test]
async fn 全局搜索接口() {
    let s = start("search").await;
    let issue = s
        .team
        .create_issue(NewIssue::new("全局搜索登录"))
        .unwrap();
    let hot = s.team.create_label("热点", "#ff0000").unwrap();
    s.team.add_label(issue.id, hot.id).unwrap();
    s.team.comment(issue.id, "登录评论").unwrap();
    let project = s.team.projects().unwrap().into_iter().next().unwrap();
    s.team
        .create_project_doc(teamai_core::project::ProjectDoc::new(
            project.id,
            "登录配置",
            "OAuth 配置说明",
        ))
        .unwrap();
    let thread = s.team.create_thread("登录讨论").unwrap();
    s.team
        .send_message(thread.id, "登录失败排查")
        .unwrap();

    let res = s
        .client
        .get(format!("{}/api/search", s.base))
        .bearer_auth(TOKEN)
        .query(&[("q", "登录")])
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["total"], 4);
    assert_eq!(body["issues"][0]["issue"]["title"], "全局搜索登录");
    assert_eq!(body["docs"][0]["project_key"], project.key);
    assert_eq!(body["docs"][0]["doc"]["title"], "登录配置");
    assert_eq!(body["chat_messages"][0]["thread_title"], "登录讨论");
    assert_eq!(body["chat_messages"][0]["message"]["body"], "登录失败排查");
    assert_eq!(body["comments"][0]["issue_key"], "#1");
    assert_eq!(body["comments"][0]["issue_title"], "全局搜索登录");
    assert_eq!(body["comments"][0]["comment"]["body"], "登录评论");

    let res = s
        .client
        .get(format!("{}/api/search", s.base))
        .bearer_auth(TOKEN)
        .query(&[("q", "登录"), ("kind", "comments")])
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["total"], 1);
    assert!(body["issues"].as_array().unwrap().is_empty());
    assert_eq!(body["comments"].as_array().unwrap().len(), 1);

    let res = s
        .client
        .get(format!("{}/api/search", s.base))
        .bearer_auth(TOKEN)
        .query(&[("q", "登录"), ("kind", "issues,docs")])
        .send()
        .await
        .unwrap();
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["total"], 2);
    assert_eq!(body["issues"].as_array().unwrap().len(), 1);
    assert_eq!(body["docs"].as_array().unwrap().len(), 1);
    assert!(body["comments"].as_array().unwrap().is_empty());

    let res = s
        .client
        .get(format!("{}/api/search", s.base))
        .bearer_auth(TOKEN)
        .query(&[("q", "登录"), ("kind", "bad-kind")])
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400);

    let res = s
        .client
        .get(format!("{}/api/search", s.base))
        .bearer_auth(TOKEN)
        .query(&[("q", "#1"), ("kind", "issues")])
        .send()
        .await
        .unwrap();
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["total"], 1, "{body}");
    assert_eq!(body["issues"][0]["key"], "#1");

    let res = s
        .client
        .get(format!("{}/api/search", s.base))
        .bearer_auth(TOKEN)
        .query(&[("q", "热点"), ("kind", "issues")])
        .send()
        .await
        .unwrap();
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["total"], 1, "{body}");
    assert_eq!(body["issues"][0]["issue"]["title"], "全局搜索登录");

    let search_project = s
        .team
        .create_project(teamai_core::project::Project::new(
            s.team.workspace().id,
            "搜索用项目",
            "SRCH",
        ))
        .unwrap();
    let mut in_project = NewIssue::new("搜索项目任务");
    in_project.project_id = Some(search_project.id);
    s.team.create_issue(in_project).unwrap();
    let res = s
        .client
        .get(format!("{}/api/search", s.base))
        .bearer_auth(TOKEN)
        .query(&[("q", "搜索用项目"), ("kind", "issues")])
        .send()
        .await
        .unwrap();
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["total"], 1, "{body}");
    assert_eq!(body["issues"][0]["issue"]["title"], "搜索项目任务");

    let search_member = s
        .team
        .create_member(
            "全局搜索成员",
            None,
            teamai_core::org::Role::Member,
        )
        .unwrap();
    let mut member_issue = NewIssue::new("成员搜索任务");
    member_issue.assignee = Some(search_member.id);
    s.team.create_issue(member_issue).unwrap();
    let res = s
        .client
        .get(format!("{}/api/search", s.base))
        .bearer_auth(TOKEN)
        .query(&[("q", "全局搜索成员"), ("kind", "issues")])
        .send()
        .await
        .unwrap();
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["total"], 1, "{body}");
    assert_eq!(body["issues"][0]["issue"]["title"], "成员搜索任务");

    let res = s
        .client
        .get(format!("{}/api/search", s.base))
        .bearer_auth(TOKEN)
        .query(&[("q", " ")])
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400);
}

#[tokio::test]
async fn 多平台渠道出站格式() {
    use teamai_core::integration::ChannelKind as K;

    let s = start("channel-platform-formats").await;

    let (slack_base, mut slack_rx) = start_hook_at("/slack").await;
    let slack = create_channel(
        &s,
        K::Slack,
        "Slack",
        Some(format!("{slack_base}/slack")),
        json!({}),
    )
    .await;
    let res = notify(&s, &slack, "Slack 消息").await;
    assert!(res.status().is_success(), "{}", res.status());
    let payload = tokio::time::timeout(Duration::from_secs(3), slack_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(payload, json!({ "text": "Slack 消息" }));

    let (feishu_base, mut feishu_rx) = start_hook_at("/feishu").await;
    let feishu = create_channel(
        &s,
        K::Feishu,
        "飞书",
        Some(format!("{feishu_base}/feishu")),
        json!({ "secret": "feishu-secret" }),
    )
    .await;
    let res = notify(&s, &feishu, "飞书消息").await;
    assert!(res.status().is_success(), "{}", res.status());
    let payload = tokio::time::timeout(Duration::from_secs(3), feishu_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(payload["msg_type"], "text");
    assert_eq!(payload["content"]["text"], "飞书消息");
    assert!(payload["timestamp"].is_string());
    assert!(payload["sign"].is_string());

    let (dd_base, mut dd_rx) = start_hook_at("/dingtalk").await;
    let dingtalk = create_channel(
        &s,
        K::DingTalk,
        "钉钉",
        Some(format!("{dd_base}/dingtalk")),
        json!({ "secret": "dingtalk-secret" }),
    )
    .await;
    let res = notify(&s, &dingtalk, "钉钉消息").await;
    assert!(res.status().is_success(), "{}", res.status());
    let payload = tokio::time::timeout(Duration::from_secs(3), dd_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(payload["msgtype"], "text");
    assert_eq!(payload["text"]["content"], "钉钉消息");

    let (wc_base, mut wc_rx) = start_hook_at("/wecom").await;
    let wecom = create_channel(
        &s,
        K::WeCom,
        "企微",
        Some(format!("{wc_base}/wecom")),
        json!({}),
    )
    .await;
    let res = notify(&s, &wecom, "企微消息").await;
    assert!(res.status().is_success(), "{}", res.status());
    let payload = tokio::time::timeout(Duration::from_secs(3), wc_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(payload["msgtype"], "text");
    assert_eq!(payload["text"]["content"], "企微消息");

    let (tg_base, mut tg_rx) = start_hook_at("/botabc/sendMessage").await;
    let telegram = create_channel(
        &s,
        K::Telegram,
        "TG",
        Some("12345".into()),
        json!({ "token": "abc", "api_base": tg_base }),
    )
    .await;
    let res = notify(&s, &telegram, "TG 消息").await;
    assert!(res.status().is_success(), "{}", res.status());
    let payload = tokio::time::timeout(Duration::from_secs(3), tg_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(payload["chat_id"], "12345");
    assert_eq!(payload["text"], "TG 消息");

    // 微信没有官方群机器人出站
    let wechat = create_channel(&s, K::WeChat, "微信", Some("room".into()), json!({})).await;
    let res = notify(&s, &wechat, "不支持").await;
    assert_eq!(res.status(), 400);
}

#[tokio::test]
async fn 渠道入站webhook创建任务() {
    let s = start("channel-inbound").await;
    let mut channel = teamai_core::integration::Channel::new(
        s.team.workspace().id,
        teamai_core::integration::ChannelKind::Webhook,
        "入站消息",
    );
    channel.room = Some("https://example.com/out".into());
    channel.enabled = true;
    channel.config = json!({ "secret": "in-secret", "project": "MAIN" });
    let channel = s.team.create_channel(channel).unwrap();

    let hook_url = format!("{}/webhooks/channels/{}", s.base, channel.id);
    let res = s
        .client
        .post(&hook_url)
        .header("X-Teamai-Secret", "in-secret")
        .json(&json!({
            "event_id": "generic-ev-1",
            "text": "修登录\n复现步骤在这里"
        }))
        .send()
        .await
        .unwrap();
    assert!(res.status().is_success(), "{}", res.status());
    let payload: Value = res.json().await.unwrap();
    assert_eq!(payload["ok"], true);
    assert_eq!(payload["title"], "修登录");
    assert_eq!(payload["key"], "MAIN-1");
    let issue_id: IssueId = payload["issue_id"].as_str().unwrap().parse().unwrap();
    let issue = s.team.issue(issue_id).unwrap();
    assert_eq!(issue.title, "修登录");
    assert_eq!(issue.body, "修登录\n复现步骤在这里");
    assert!(payload["run_id"].is_null());

    let res = s
        .client
        .post(&hook_url)
        .header("X-Teamai-Secret", "in-secret")
        .json(&json!({
            "event_id": "generic-ev-1",
            "text": "修登录\n复现步骤在这里"
        }))
        .send()
        .await
        .unwrap();
    assert!(res.status().is_success());
    let payload: Value = res.json().await.unwrap();
    assert_eq!(payload["ignored"], true);
    assert_eq!(payload["reason"], "重复事件，已忽略");
    assert_eq!(
        s.team.issues(&teamai_store::IssueFilter::default()).unwrap().len(),
        1
    );

    // 错误密钥 / 缺密钥
    let res = s
        .client
        .post(&hook_url)
        .header("X-Teamai-Secret", "wrong")
        .json(&json!({"text": "不该创建"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 403);
    let res = s
        .client
        .post(&hook_url)
        .json(&json!({"text": "不该创建"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 403);

    // 空文本
    let res = s
        .client
        .post(&hook_url)
        .query(&[("secret", "in-secret")])
        .json(&json!({"text": "   "}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400);

    // 停用渠道
    let mut disabled = s.team.channel(channel.id).unwrap();
    disabled.enabled = false;
    s.team.update_channel(disabled).unwrap();
    let res = s
        .client
        .post(&hook_url)
        .header("X-Teamai-Secret", "in-secret")
        .json(&json!({"text": "停用后不该创建"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 403);

    // 非 Webhook 渠道拒绝入站
    let mut slack = teamai_core::integration::Channel::new(
        s.team.workspace().id,
        teamai_core::integration::ChannelKind::Slack,
        "Slack",
    );
    slack.enabled = true;
    slack.config = json!({ "secret": "in-secret" });
    let slack = s.team.create_channel(slack).unwrap();
    let res = s
        .client
        .post(format!("{}/webhooks/channels/{}", s.base, slack.id))
        .header("X-Teamai-Secret", "in-secret")
        .json(&json!({"text": "不支持"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400);

    // 配置了不存在的智能体：报错且不留下任务
    let mut bad_agent = teamai_core::integration::Channel::new(
        s.team.workspace().id,
        teamai_core::integration::ChannelKind::Webhook,
        "坏机器人配置",
    );
    bad_agent.enabled = true;
    bad_agent.config = json!({ "secret": "in-secret", "agent": "不存在" });
    let bad_agent = s.team.create_channel(bad_agent).unwrap();
    let res = s
        .client
        .post(format!("{}/webhooks/channels/{}", s.base, bad_agent.id))
        .header("X-Teamai-Secret", "in-secret")
        .json(&json!({"text": "不该留下任务"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400);
    assert_eq!(
        s.team
            .issues(&teamai_store::IssueFilter::default())
            .unwrap()
            .len(),
        1
    );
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

#[tokio::test]
async fn provider目录接口返回内置31个与协议标记() {
    let s = start("providers").await;
    let list: Vec<Value> = s.json_get("/api/providers").await;
    assert!(list.len() >= 31, "应至少返回 31 个内置预设：{}", list.len());
    let claude = list.iter().find(|p| p["name"] == "claude").unwrap();
    assert_eq!(claude["display_name"], "Claude Code");
    assert_eq!(claude["protocol"], "acp");
    assert_eq!(claude["builtin"], true);
    assert_eq!(claude["env_key"], "TEAMAI_PROVIDER_CLAUDE");
    let models = claude["models"].as_array().unwrap();
    assert_eq!(models.len(), 11);
    assert!(models.iter().any(|m| m["id"] == "claude-sonnet-4-6" && m["is_default"] == true));
    let qwen = list.iter().find(|p| p["name"] == "qwen").unwrap();
    assert_eq!(qwen["protocol"], "http");
    assert_eq!(qwen["builtin"], true);
}

#[tokio::test]
async fn 任务自定义属性接口与筛选排序() {
    let s = start("properties").await;

    let created = s
        .post("/api/properties")
        .json(&json!({
            "name": "Severity",
            "type": "select",
            "description": "优先级等级",
            "config": {
                "options": [
                    {"name": "Critical", "color": "#ff0000"},
                    {"name": "Major"}
                ]
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(created.status(), 201);
    let severity: Value = created.json().await.unwrap();
    let severity_id = severity["id"].as_str().unwrap().to_string();
    assert!(severity_id.starts_with("prp_"));
    assert_eq!(severity["type"], "select");
    assert_eq!(severity["config"]["options"][0]["name"], "Critical");
    assert_eq!(severity["config"]["options"][1]["color"], "#6b7280");
    assert!(!severity["config"]["options"][0]["id"].as_str().unwrap().is_empty());

    // 同名、保留字段名、未知类型、无选项的单选都拒绝。
    for body in [
        json!({"name": "severity", "type": "text"}),
        json!({"name": "Due Date", "type": "text"}),
        json!({"name": "Kind", "type": "unknown"}),
        json!({"name": "Empty", "type": "select", "config": {"options": []}}),
    ] {
        let res = s
            .post("/api/properties")
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 400, "{body}");
    }

    let score: Value = s
        .post("/api/properties")
        .json(&json!({"name": "Score", "type": "number"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let score_id = score["id"].as_str().unwrap().to_string();
    let ready: Value = s
        .post("/api/properties")
        .json(&json!({"name": "Ready", "type": "checkbox"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let ready_id = ready["id"].as_str().unwrap().to_string();

    let list: Value = s.json_get("/api/properties").await;
    assert_eq!(list["total"], 3);
    assert_eq!(list["properties"].as_array().unwrap().len(), 3);

    // 归档后默认目录不可见，include_archived 可读回；归档属性拒绝新值。
    let archived: Value = s
        .patch(&format!("/api/properties/{severity_id}"))
        .json(&json!({"archived": true}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(archived["archived"], true);
    assert_eq!(s.json_get::<Value>("/api/properties").await["total"], 2);
    assert_eq!(
        s.json_get::<Value>("/api/properties?include_archived=true").await["total"],
        3
    );
    let _: Value = s
        .patch(&format!("/api/properties/{severity_id}"))
        .json(&json!({"archived": false}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    let first: Value = s
        .post("/api/issues")
        .json(&json!({"title": "任务一"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let first_id = first["id"].as_str().unwrap().to_string();
    let second: Value = s
        .post("/api/issues")
        .json(&json!({"title": "任务二"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let second_id = second["id"].as_str().unwrap().to_string();

    // 按选项名写入会规范化成选项编号；非法成员/数字返回 400。
    let res = s
        .client
        .put(format!(
            "{}/api/issues/{first_id}/properties/{severity_id}",
            s.base
        ))
        .bearer_auth(TOKEN)
        .json(&json!({"value": "Critical"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let updated: Value = res.json().await.unwrap();
    let critical_id = severity["config"]["options"][0]["id"].as_str().unwrap();
    assert_eq!(updated["properties"][&severity_id], critical_id);

    let set_score = |issue: &str, value: Value| {
        s.client
            .put(format!(
                "{}/api/issues/{issue}/properties/{score_id}",
                s.base
            ))
            .bearer_auth(TOKEN)
            .json(&json!({"value": value}))
            .send()
    };
    assert_eq!(
        set_score(&first_id, json!("3")).await.unwrap().status(),
        400
    );
    assert_eq!(
        set_score(&first_id, json!(9)).await.unwrap().status(),
        200
    );
    assert_eq!(
        set_score(&second_id, json!(3)).await.unwrap().status(),
        200
    );
    let res = s
        .client
        .put(format!(
            "{}/api/issues/{second_id}/properties/{severity_id}",
            s.base
        ))
        .bearer_auth(TOKEN)
        .json(&json!({"value": "Major"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    assert_eq!(
        s.client
            .put(format!(
                "{}/api/issues/{second_id}/properties/{ready_id}",
                s.base
            ))
            .bearer_auth(TOKEN)
            .json(&json!({"value": "not-a-bool"}))
            .send()
            .await
            .unwrap()
            .status(),
        400
    );

    // 属性筛选：同属性内 OR、不同属性 AND；数字比较与 __none__。
    let filtered: Vec<Value> = s
        .get("/api/issues")
        .query(&[("properties", json!({"Score": [{"op": "gte", "value": "5"}]}).to_string())])
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0]["id"], first_id);

    let filtered: Vec<Value> = s
        .get("/api/issues")
        .query(&[(
            "properties",
            json!({"Severity": ["Critical", "Major"], "Ready": ["__none__"]}).to_string(),
        )])
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(filtered.len(), 2);

    let sorted: Vec<Value> = s
        .get("/api/issues?sort=property:Score")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        sorted.iter().map(|i| i["id"].as_str().unwrap()).collect::<Vec<_>>(),
        vec![second_id.as_str(), first_id.as_str()]
    );

    // 不可排序的类型、未知属性、错误配置都返回 400。
    assert_eq!(
        s.get("/api/issues?sort=property:Ready")
            .send()
            .await
            .unwrap()
            .status(),
        400
    );
    assert_eq!(
        s.get("/api/issues?sort=property:Missing")
            .send()
            .await
            .unwrap()
            .status(),
        400
    );
    assert_eq!(
        s.get("/api/issues")
            .query(&[("properties", json!({"Score": [{"op": "contains", "value": "1"}]}).to_string())])
            .send()
            .await
            .unwrap()
            .status(),
        400
    );

    // 清除属性值。
    let cleared: Value = s
        .client
        .delete(format!(
            "{}/api/issues/{first_id}/properties/{severity_id}",
            s.base
        ))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(cleared["properties"].get(&severity_id).is_none());
    let fetched: Value = s.json_get(&format!("/api/issues/{first_id}")).await;
    assert!(fetched["properties"].get(&severity_id).is_none());

    // 普通成员不能改属性定义，但可以设置任务属性值。
    let member = s
        .team
        .create_member(
            "成员",
            Some("prop-member@example.com".into()),
            teamai_core::org::Role::Member,
        )
        .unwrap();
    let token: Value = s
        .post("/api/tokens")
        .json(&json!({"member_id": member.id.to_string(), "name": "property"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let member_token = token["token"].as_str().unwrap();
    let req = |method: reqwest::Method, path: &str| {
        s.client
            .request(method, format!("{}{path}", s.base))
            .header("Authorization", format!("Bearer {member_token}"))
    };
    assert_eq!(
        req(reqwest::Method::POST, "/api/properties")
            .json(&json!({"name": "MemberProperty", "type": "text"}))
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(
        req(
            reqwest::Method::PUT,
            &format!("/api/issues/{first_id}/properties/{severity_id}"),
        )
        .json(&json!({"value": "Critical"}))
        .send()
        .await
        .unwrap()
        .status(),
        200
    );

    // 超过 20 个启用属性被拒绝（当前已有 3 个）。
    for index in 3..20 {
        let res = s
            .post("/api/properties")
            .json(&json!({"name": format!("Extra{index}"), "type": "text"}))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 201);
    }
    let res = s
        .post("/api/properties")
        .json(&json!({"name": "Extra20", "type": "text"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400);
}
