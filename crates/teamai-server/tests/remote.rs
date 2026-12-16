//! 多机 runtime 端到端：服务端与 daemon 各跑各的，中间只靠线协议。
//!
//! 这是目标里最关键的验收：daemon 注册 → 服务端派发 → daemon 用 fake agent
//! 跑完 → 结果回传 → 任务自动进「待评审」→ 收件箱收到评审通知，
//! 并且权限请求是经服务端 HTTP 接口回复才放行的。
//!
//! 「同机不同进程」在这里等价成「同进程不同任务」：两边本来就是两个独立的
//! 运行时（各带一套内存库），差别只在 TCP 上多绕一圈，而那一圈是真的。

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use serde_json::{Value, json};
use teamai_core::agent::Agent;
use teamai_daemon::DaemonConfig;
use teamai_service::{Team, TeamConfig};

const TOKEN: &str = "remote-token-1234";

struct Env {
    base: String,
    client: reqwest::Client,
}

impl Env {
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
        assert!(res.status().is_success(), "GET {path} → {}", res.status());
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

macro_rules! wait_until {
    ($limit:expr, $what:literal, $fut:expr) => {{
        let deadline = tokio::time::Instant::now() + $limit;
        loop {
            if let Some(v) = $fut.await {
                break v;
            }
            assert!(tokio::time::Instant::now() < deadline, "超时：{}", $what);
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }};
}

#[tokio::test]
async fn 远程_daemon_接活跑完并把任务推进待评审() {
    // daemon 进程内解析 provider 仍走环境变量
    let script = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../teamai-acp/tests/fixtures/fake_agent.py"
    );
    // SAFETY: 同一进程内只有本测试用这个变量，值固定
    unsafe {
        std::env::set_var("TEAMAI_PROVIDER_HTTPFAKE", format!("python3 '{script}'"));
    }

    let dir = std::env::temp_dir().join(format!("teamai-remote-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let repo = dir.join("repo");
    make_repo(&repo);

    let config = TeamConfig {
        workspace_name: "多机测试".into(),
        user_name: "我".into(),
        repo: repo.clone(),
        worktree_root: dir.join("server-worktrees"),
        permission_timeout: Duration::from_secs(30),
        ..Default::default()
    };
    let team = Team::bootstrap(dir.join("server.db"), config).unwrap();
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
    let env = Env {
        base: format!("http://{addr}"),
        client,
    };

    // daemon：连服务端，声明自己能跑 httpfake
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let daemon = tokio::spawn(teamai_daemon::run_with_shutdown(
        DaemonConfig {
        server: env.base.clone(),
        token: TOKEN.into(),
        name: "测试机".into(),
        host: "test-host".into(),
        runtime_id: None,
        providers: vec!["httpfake".into()],
        repo: repo.clone(),
        worktree_root: dir.join("daemon-worktrees"),
        permission_timeout: Duration::from_secs(30),
        },
        async {
            let _ = stop_rx.await;
        },
    ));

    // 等它登记成功
    let runtime = wait_until!(Duration::from_secs(20), "daemon 应当注册成功", async {
        let list: Vec<Value> = env.json_get("/api/runtimes").await;
        list.into_iter()
            .find(|r| r["connected"] == true && r["kind"] == "remote")
    });
    let runtime_id = runtime["id"].as_str().unwrap().to_string();
    assert_eq!(runtime["name"], "测试机");

    // 服务端建一个跑 httpfake、并绑定到这台远程 runtime 的智能体
    let mut bound = Agent::new(team.workspace().id, "远程小码", "httpfake");
    bound.runtime_id = Some(runtime_id.parse().unwrap());
    let agent = team.create_agent(bound).unwrap();

    let created: Value = env
        .post("/api/issues")
        .json(&json!({"title": "远程跑一次", "body": "由另一台机器执行"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let issue_id = created["id"].as_str().unwrap().to_string();

    // 不显式传 runtime_id：按智能体绑定的远程 runtime 自动派发
    let res = env
        .post(&format!("/api/issues/{issue_id}/dispatch"))
        .json(&json!({
            "agent_id": agent.id.to_string(),
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 202, "远程派发应当立刻返回");
    let dispatched: Value = res.json().await.unwrap();
    let run_id = dispatched["run_id"].as_str().unwrap().to_string();
    assert_eq!(dispatched["runtime"], json!(runtime_id));

    // daemon 上的 Agent 请求权限 → 服务端应当把它挂出来
    let pending = wait_until!(Duration::from_secs(30), "远程权限请求应当出现在 /api/permissions", async {
        let items: Vec<Value> = env.json_get("/api/permissions").await;
        items.into_iter().find(|p| p["run_id"] == json!(run_id))
    });
    let entry = pending["entry_id"].as_i64().unwrap();

    // 关键：走服务端的 HTTP 接口回复，远程运行才会继续
    let res = env
        .post(&format!("/api/permissions/{entry}/decide"))
        .json(&json!({ "option_id": "allow-once" }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);

    // 结果回传后任务进「待评审」
    let states: Vec<Value> = env.json_get("/api/states").await;
    let in_review = states
        .iter()
        .find(|s| s["category"] == "in_review")
        .expect("应当有「待评审」列")
        .clone();
    wait_until!(Duration::from_secs(40), "远程运行完成后任务应进入待评审", async {
        let issue: Value = env.json_get(&format!("/api/issues/{issue_id}")).await;
        (issue["state_id"] == in_review["id"]).then_some(())
    });

    // 运行记录与日志都从远程回传过来了
    let runs: Vec<Value> = env.json_get(&format!("/api/issues/{issue_id}/runs")).await;
    let run = runs.first().expect("应当有运行记录");
    assert_eq!(run["status"], "succeeded", "远程运行应当成功：{run}");
    assert_eq!(
        run["runtime_id"],
        json!(runtime_id),
        "运行记录的 runtime_id 应当指回那台机器"
    );

    let logs: Vec<Value> = env.json_get(&format!("/api/runs/{run_id}/logs")).await;
    assert!(!logs.is_empty(), "远程日志应当回传：{logs:?}");
    assert!(
        logs.iter().any(|l| l["kind"] == "permission"),
        "权限环节也要进日志"
    );

    let inbox: Vec<Value> = env.json_get("/api/inbox?unread_only=1").await;
    assert!(
        inbox.iter().any(|i| i["kind"] == "review_requested"),
        "应当收到评审通知：{inbox:?}"
    );

    // daemon 掉线后服务端要标离线，别让界面一直以为它能接活
    let _ = stop_tx.send(());
    tokio::time::timeout(Duration::from_secs(10), daemon)
        .await
        .expect("daemon 应当能在 10 秒内停下")
        .unwrap()
        .unwrap();
    wait_until!(Duration::from_secs(20), "daemon 断开后 runtime 应标离线", async {
        let list: Vec<Value> = env.json_get("/api/runtimes").await;
        let rt = list.iter().find(|r| r["id"] == json!(runtime_id))?;
        (rt["connected"] == false).then_some(())
    });
}

#[tokio::test]
async fn 派到不存在的_runtime_被拒绝且不留无效运行() {
    let dir = std::env::temp_dir().join(format!("teamai-remote-bad-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let repo = dir.join("repo");
    make_repo(&repo);

    let config = TeamConfig {
        workspace_name: "多机测试".into(),
        user_name: "我".into(),
        repo,
        worktree_root: dir.join("wt"),
        ..Default::default()
    };
    let team = Team::bootstrap(dir.join("t.db"), config).unwrap();
    let router = teamai_server::app(team.clone(), TOKEN);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let env = Env {
        base: format!("http://{addr}"),
        client,
    };

    let agent = team
        .create_agent(Agent::new(team.workspace().id, "小码", "mcode"))
        .unwrap();
    let created: Value = env
        .post("/api/issues")
        .json(&json!({"title": "派不出去的任务"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let issue_id = created["id"].as_str().unwrap().to_string();

    let res = env
        .post(&format!("/api/issues/{issue_id}/dispatch"))
        .json(&json!({
            "agent_id": agent.id.to_string(),
            "runtime_id": teamai_core::ids::RuntimeId::new().to_string(),
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400, "未连接的 runtime 不该接受派活");

    // 任务不能因为一次失败的派发就被推到「执行中」
    let issue: Value = env.json_get(&format!("/api/issues/{issue_id}")).await;
    let states: Vec<Value> = env.json_get("/api/states").await;
    let category = states
        .iter()
        .find(|s| s["id"] == issue["state_id"])
        .map(|s| s["category"].as_str().unwrap().to_string());
    assert_ne!(category.as_deref(), Some("in_progress"));

    let runs: Vec<Value> = env.json_get(&format!("/api/issues/{issue_id}/runs")).await;
    assert!(runs.is_empty(), "不该留下无效的运行记录");
}
