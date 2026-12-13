//! 异进程端到端：服务端在测试进程里，daemon 是**真的另一个进程**。
//!
//! 前面 `teamai-server/tests/remote.rs` 跑的是「同进程不同任务」，
//! 那已经覆盖了线协议；这里再补一层：daemon 二进制自己解析参数、自己起
//! tokio 运行时、自己处理信号。这样「把这台机器接进看板」这件事，
//! 从命令行到服务端是完整可用的，而不只是库层面能跑。
//!
//! 流程：daemon 注册 → 服务端派活 → daemon 用 fake agent 跑完 →
//! 权限请求经 HTTP 回复才放行 → 结果回传 → 任务进「待评审」→
//! 收件箱收到评审通知 → 停掉 daemon，服务端把它标成离线。

use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use serde_json::{Value, json};
use teamai_core::agent::Agent;
use teamai_core::ids::RuntimeId;
use teamai_service::{Team, TeamConfig};

const TOKEN: &str = "cross-process-token";

struct Env {
    base: String,
    client: reqwest::Client,
}

impl Env {
    fn get(&self, path: &str) -> reqwest::RequestBuilder {
        self.client.get(format!("{}{path}", self.base)).bearer_auth(TOKEN)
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

/// 停掉 daemon：给 SIGINT（等价于 ctrl-c），让它自己断连接、干净退出。
///
/// 不用 SIGKILL——强杀会留下没收拾干净的子进程，也测不到「优雅退出」这条路径。
fn stop_daemon(child: &mut Child) {
    let pid = child.id();
    let _ = Command::new("kill").arg("-INT").arg(pid.to_string()).output();
}

/// 等子进程退出，最多 10 秒。
fn wait_exit(child: &mut Child) -> Option<std::process::ExitStatus> {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) => {
                if std::time::Instant::now() > deadline {
                    return None;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(_) => return None,
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn daemon_作为独立进程接活跑完并把任务推进待评审() {
    let script = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../teamai-acp/tests/fixtures/fake_agent.py"
    );

    let dir = std::env::temp_dir().join(format!("teamai-xproc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let repo = dir.join("repo");
    make_repo(&repo);

    // ---- 服务端
    let team = Team::bootstrap(
        dir.join("server.db"),
        TeamConfig {
            repo: repo.clone(),
            worktree_root: dir.join("server-worktrees"),
            permission_timeout: Duration::from_secs(30),
            ..Default::default()
        },
    )
    .unwrap();
    let router = teamai_server::app(team.clone(), TOKEN);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn({
        let router = router.clone();
        async move {
            let _ = axum::serve(listener, router).await;
        }
    });

    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(30))
        .build()
        .unwrap();
    let env = Env {
        base: format!("http://{addr}"),
        client,
    };

    // ---- daemon：真的另一个进程
    // 固定 runtime 编号：重连之后还应当是同一条记录，而不是多出一台机器
    let runtime_id = RuntimeId::new();
    // 接口里的 id 是 UUID 形态（serde 透明序列化），短形态只用于人看
    let runtime_key = runtime_id.as_uuid().to_string();
    let mut daemon = Command::new(env!("CARGO_BIN_EXE_teamai-daemon"))
        .current_dir(&repo)
        .arg("--server")
        .arg(env.base.clone())
        .arg("--token")
        .arg(TOKEN)
        .arg("--provider")
        .arg("httpfake")
        .arg("--name")
        .arg("异进程机")
        .arg("--host")
        .arg("xproc-host")
        .arg("--runtime-id")
        .arg(runtime_id.to_string())
        .arg("--repo")
        .arg(&repo)
        .arg("--worktree-root")
        .arg(dir.join("daemon-worktrees"))
        .env("TEAMAI_PROVIDER_HTTPFAKE", format!("python3 {script}"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("daemon 起不来");

    // 注册成功
    let runtime = wait_until!(Duration::from_secs(30), "daemon 应当注册成功", async {
        let list: Vec<Value> = env.json_get("/api/runtimes").await;
        list.into_iter()
            .find(|r| r["connected"] == true && r["kind"] == "remote")
    });
    assert_eq!(runtime["id"], json!(runtime_key), "runtime 编号应当用命令行给的");
    assert_eq!(runtime["name"], "异进程机");

    // 服务端建一个跑 httpfake 的智能体
    let agent = team
        .create_agent(Agent::new(team.workspace().id, "远程小码", "httpfake"))
        .unwrap();

    let created: Value = env
        .post("/api/issues")
        .json(&json!({"title": "异进程跑一次", "body": "daemon 是另一个进程"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let issue_id = created["id"].as_str().unwrap().to_string();

    // 派到那台「机器」
    let res = env
        .post(&format!("/api/issues/{issue_id}/dispatch"))
        .json(&json!({"agent_id": agent.id.to_string(), "runtime_id": runtime_key}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 202, "远程派发应当立刻返回");
    let dispatched: Value = res.json().await.unwrap();
    let run_id = dispatched["run_id"].as_str().unwrap().to_string();

    // 权限请求必须经服务端 HTTP 回复，远程运行才继续
    let pending = wait_until!(Duration::from_secs(30), "权限请求应当出现在 /api/permissions", async {
        let items: Vec<Value> = env.json_get("/api/permissions").await;
        items.into_iter().find(|p| p["run_id"] == json!(run_id))
    });
    let entry = pending["entry_id"].as_i64().unwrap();
    let res = env
        .post(&format!("/api/permissions/{entry}/decide"))
        .json(&json!({"option_id": "allow-once"}))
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
    wait_until!(Duration::from_secs(40), "任务应当进入待评审", async {
        let issue: Value = env.json_get(&format!("/api/issues/{issue_id}")).await;
        (issue["state_id"] == in_review["id"]).then_some(())
    });

    // 运行记录与日志都回传了
    let runs: Vec<Value> = env.json_get(&format!("/api/issues/{issue_id}/runs")).await;
    let run = runs.first().expect("应当有运行记录");
    assert_eq!(run["status"], "succeeded", "远程运行应当成功：{run}");
    assert_eq!(run["runtime_id"], json!(runtime_key));

    let logs: Vec<Value> = env.json_get(&format!("/api/runs/{run_id}/logs")).await;
    assert!(!logs.is_empty(), "日志应当回传");
    assert!(
        logs.iter().any(|l| l["kind"] == "permission"),
        "权限环节也要进日志"
    );

    let inbox: Vec<Value> = env.json_get("/api/inbox?unread_only=1").await;
    assert!(
        inbox.iter().any(|i| i["kind"] == "review_requested"),
        "应当收到评审通知：{inbox:?}"
    );

    // ---- 断线重连：把服务端的连接掐掉，daemon 应当自己连回来
    server.abort();
    tokio::time::sleep(Duration::from_millis(500)).await;
    let listener = tokio::net::TcpListener::bind(addr).await.unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router.clone()).await;
    });
    wait_until!(Duration::from_secs(30), "daemon 应当自己重连", async {
        let list: Vec<Value> = env.json_get("/api/runtimes").await;
        let rt = list.iter().find(|r| r["id"] == json!(runtime_key))?;
        (rt["connected"] == true).then_some(())
    });

    // 停掉 daemon：SIGINT 优雅退出，服务端应当把它标成离线
    stop_daemon(&mut daemon);
    let status = wait_exit(&mut daemon);
    assert!(status.is_some(), "daemon 应当在 10 秒内退出");
    if let Some(mut err) = daemon.stderr.take() {
        use std::io::Read;
        let mut text = String::new();
        let _ = err.read_to_string(&mut text);
        assert!(
            !text.contains("panic"),
            "daemon 不该 panic：{text}"
        );
    }

    wait_until!(Duration::from_secs(20), "daemon 退出后 runtime 应标离线", async {
        let list: Vec<Value> = env.json_get("/api/runtimes").await;
        let rt = list.iter().find(|r| r["id"] == json!(runtime_key))?;
        (rt["connected"] == false).then_some(())
    });

    let _ = std::fs::remove_dir_all(&dir);
}
