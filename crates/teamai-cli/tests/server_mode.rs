//! `--server` 模式与本机模式的行为一致性。
//!
//! 同一串命令分别跑在两个后端上，输出应当逐字相同；带随机 id 的地方
//! 先把 id 抹成占位符再比。除此以外还要比对两边的真实数据
//! （聊天会话与消息），确认不是「看着像」而是真的落库一致。
//!
//! 这组命令是目标里点名的：issue / comment / dispatch / inbox / chat。

use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use teamai_core::agent::Agent;
use teamai_service::{Team, TeamConfig};

const TOKEN: &str = "parity-token-1234";

/// 一次跑出来的结果：命令名 + 输出（已抹掉随机 id）。
#[derive(Debug)]
struct Run {
    label: String,
    output: String,
}

/// 后端：要么本机库，要么 HTTP 服务端。
enum Backend {
    Local {
        db: std::path::PathBuf,
        cwd: std::path::PathBuf,
    },
    Remote {
        base: String,
        cwd: std::path::PathBuf,
    },
}

impl Backend {
    fn run(&self, args: &[&str]) -> Run {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_teamai"));
        match self {
            Backend::Local { db, cwd } => {
                cmd.current_dir(cwd);
                cmd.arg("--db").arg(db);
            }
            Backend::Remote { base, cwd } => {
                cmd.current_dir(cwd);
                cmd.arg("--server").arg(base);
                cmd.arg("--token").arg(TOKEN);
            }
        }
        cmd.args(args);
        let out = cmd.output().expect("命令跑不起来");
        assert!(
            out.status.success(),
            "命令 {args:?} 失败：{}",
            String::from_utf8_lossy(&out.stderr)
        );
        Run {
            label: args.join(" "),
            output: String::from_utf8(out.stdout).expect("输出不是 UTF-8"),
        }
    }
}

/// 把输出里的随机 id 换成占位符，两边才能逐字比较。
fn scrub(text: &str, ids: &[String]) -> String {
    let mut out = text.to_string();
    for id in ids {
        if !id.is_empty() {
            out = out.replace(id.as_str(), "<id>");
        }
    }
    out
}

/// 从输出里抠出一个 id：`已建会话 thr_xxx · 标题` → `thr_xxx`。
fn pick_id(text: &str) -> Option<String> {
    text.split_whitespace()
        .find(|w| w.contains('_') && w.split('_').count() == 2)
        .map(|w| w.to_string())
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

/// 跑一条命令，顺带把输出里的 id 记下来。
fn take(backend: &Backend, args: &[&str], runs: &mut Vec<Run>, ids: &mut Vec<String>) {
    let run = backend.run(args);
    if let Some(id) = pick_id(&run.output) {
        ids.push(id);
    }
    runs.push(run);
}

/// 跑一串命令，返回 (输出列表, 抠出来的 id 列表)。
fn drive(backend: &Backend) -> (Vec<Run>, Vec<String>) {
    let mut runs = Vec::new();
    let mut ids = Vec::new();

    take(backend, &["issue", "new", "任务甲", "--body", "正文甲"], &mut runs, &mut ids);
    take(backend, &["issue", "ls"], &mut runs, &mut ids);
    take(backend, &["issue", "comment", "1", "评论乙"], &mut runs, &mut ids);
    take(backend, &["issue", "show", "1"], &mut runs, &mut ids);
    take(backend, &["chat", "new", "会话丙"], &mut runs, &mut ids);

    // 聊天要用上一条命令给的会话 id
    let thread = ids.last().cloned().unwrap_or_default();
    let send_args = vec!["chat", "send", thread.as_str(), "消息丁"];
    take(backend, &send_args, &mut runs, &mut ids);

    take(backend, &["inbox", "--unread"], &mut runs, &mut ids);
    take(backend, &["usage"], &mut runs, &mut ids);
    take(backend, &["issue", "dispatch", "1", "--agent", "小码"], &mut runs, &mut ids);

    (runs, ids)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn 本地与远程后端给出同样的结果() {
    let dir = std::env::temp_dir().join(format!("teamai-parity-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let repo = dir.join("repo");
    make_repo(&repo);

    // ---- 本机侧：命令行自己开库
    // 智能体两边都用接口建好（`agent new` 是本机命令，远程模式下不可用），
    // 这样两边跑的命令序列才能完全一样。
    let local_db = dir.join("local.db");
    let local_team = Team::bootstrap(
        &local_db,
        TeamConfig {
            repo: repo.clone(),
            worktree_root: dir.join("local-worktrees"),
            ..Default::default()
        },
    )
    .unwrap();
    local_team
        .create_agent(Agent::new(local_team.workspace().id, "小码", "mcode"))
        .unwrap();

    let local = Backend::Local {
        db: local_db.clone(),
        cwd: repo.clone(),
    };

    // ---- 远程侧：测试进程里开库并起服务
    let remote_db = dir.join("remote.db");
    let team = Team::bootstrap(
        &remote_db,
        TeamConfig {
            repo: repo.clone(),
            worktree_root: dir.join("server-worktrees"),
            permission_timeout: Duration::from_secs(10),
            ..Default::default()
        },
    )
    .unwrap();
    // 远程模式下 `agent new` 是本机命令，所以服务端这边直接建一个同名智能体
    team.create_agent(Agent::new(team.workspace().id, "小码", "mcode"))
        .unwrap();

    let router = teamai_server::app(team.clone(), TOKEN);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let remote = Backend::Remote {
        base: format!("http://{addr}"),
        cwd: repo.clone(),
    };

    // ---- 两边跑同一串命令
    let (local_runs, local_ids) = drive(&local);
    let (remote_runs, remote_ids) = drive(&remote);

    assert_eq!(
        local_runs.len(),
        remote_runs.len(),
        "两边跑的命令条数应当一样"
    );
    for (l, r) in local_runs.iter().zip(remote_runs.iter()) {
        assert_eq!(
            scrub(&l.label, &local_ids),
            scrub(&r.label, &remote_ids),
            "命令顺序应当一致"
        );
        let ls = scrub(&l.output, &local_ids);
        let rs = scrub(&r.output, &remote_ids);
        assert_eq!(
            ls, rs,
            "命令「{}」两种后端输出不一致\n本机：\n{ls}\n远程：\n{rs}",
            l.label
        );
    }

    // ---- 再比真实数据：两边的会话与消息应当一模一样
    let local_threads = local_team.threads().unwrap();
    let remote_threads = team.threads().unwrap();
    assert_eq!(local_threads.len(), 1, "本机应当有一个会话");
    assert_eq!(remote_threads.len(), 1, "服务端应当有一个会话");
    assert_eq!(local_threads[0].title, remote_threads[0].title);

    let local_msgs = local_team.messages(local_threads[0].id, 50).unwrap();
    let remote_msgs = team.messages(remote_threads[0].id, 50).unwrap();
    assert_eq!(local_msgs.len(), remote_msgs.len(), "消息条数应当一致");
    assert_eq!(local_msgs[0].body, remote_msgs[0].body);

    // 任务与评论也要一致
    let local_issues = local_team
        .issues(&teamai_store::IssueFilter::default())
        .unwrap();
    let remote_issues = team
        .issues(&teamai_store::IssueFilter::default())
        .unwrap();
    assert_eq!(local_issues.len(), remote_issues.len());
    assert_eq!(local_issues[0].title, remote_issues[0].title);
    assert_eq!(local_issues[0].body, remote_issues[0].body);

    let local_comments = local_team.comments(local_issues[0].id, 20).unwrap();
    let remote_comments = team.comments(remote_issues[0].id, 20).unwrap();
    assert_eq!(local_comments.len(), remote_comments.len());
    assert_eq!(local_comments[0].body, remote_comments[0].body);

    // 派活：两边都应当留下运行记录
    let local_runs = local_team.runs(local_issues[0].id, 10).unwrap();
    let remote_runs = team.runs(remote_issues[0].id, 10).unwrap();
    assert!(!local_runs.is_empty(), "本机应当有运行记录");
    assert!(!remote_runs.is_empty(), "服务端应当有运行记录");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 远程模式下不能用本机专属命令，报错要说清楚是哪个命令。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn 远程模式拒绝本机专属命令并说明原因() {
    let dir = std::env::temp_dir().join(format!("teamai-parity-err-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let repo = dir.join("repo");
    make_repo(&repo);

    let team = Team::bootstrap(
        &dir.join("remote.db"),
        TeamConfig {
            repo: repo.clone(),
            worktree_root: dir.join("wt"),
            ..Default::default()
        },
    )
    .unwrap();
    let router = teamai_server::app(Arc::clone(&team), TOKEN);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    let out = Command::new(env!("CARGO_BIN_EXE_teamai"))
        .current_dir(&repo)
        .arg("--server")
        .arg(format!("http://{addr}"))
        .arg("--token")
        .arg(TOKEN)
        .arg("agent")
        .arg("new")
        .arg("小码")
        .output()
        .unwrap();
    assert!(!out.status.success(), "本机专属命令在远程模式下应当失败");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("agent") && err.contains("--server"),
        "报错要说清楚是哪个命令、怎么改：{err}"
    );

    // 令牌不对也要被挡住
    let out = Command::new(env!("CARGO_BIN_EXE_teamai"))
        .current_dir(&repo)
        .arg("--server")
        .arg(format!("http://{addr}"))
        .arg("--token")
        .arg("wrong-token")
        .arg("issue")
        .arg("ls")
        .output()
        .unwrap();
    assert!(!out.status.success(), "错误令牌应当被拒绝");

    let _ = std::fs::remove_dir_all(&dir);
}
