//! teamai-daemon 的命令行入口。
//!
//! 用法要足够直白：指向服务端、给令牌、说清楚能在本机跑哪些 provider。

use std::path::PathBuf;
use std::time::Duration;
use teamai_core::ids::RuntimeId;
use teamai_daemon::{DaemonConfig, run_with_shutdown};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

fn main() -> Result {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_target(false)
        .init();

    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args[0] == "-h" || args[0] == "--help" {
        print_help();
        return Ok(());
    }

    let cfg = parse(&args)?;
    let rt = tokio::runtime::Runtime::new()?;
    println!(
        "teamai-daemon 连 {}  · 名字「{}」· provider [{}]",
        cfg.server,
        cfg.name,
        cfg.providers.join("、")
    );
    println!("  repo {} · worktree {}", cfg.repo.display(), cfg.worktree_root.display());
    // ctrl-c 干净退出：先断开连接，服务端才能把这台机器标成离线
    rt.block_on(run_with_shutdown(cfg, async {
        let _ = tokio::signal::ctrl_c().await;
    }))?;
    Ok(())
}

fn parse(args: &[String]) -> Result<DaemonConfig> {
    let mut server = None;
    let mut token = std::env::var("TEAMAI_TOKEN").ok();
    let mut name = hostname();
    let mut host = hostname();
    let mut runtime_id = None;
    let mut providers = Vec::new();
    let mut repo = std::env::current_dir()?;
    let mut worktree_root = None;
    let mut permission_timeout = 600u64;

    let mut i = 0;
    while i < args.len() {
        let key = args[i].as_str();
        let value = || -> Result<String> {
            args.get(i + 1)
                .cloned()
                .ok_or_else(|| format!("{key} 需要一个值").into())
        };
        match key {
            "--server" => {
                server = Some(value()?);
                i += 2;
            }
            "--token" => {
                token = Some(value()?);
                i += 2;
            }
            "--name" => {
                name = value()?;
                i += 2;
            }
            "--host" => {
                host = value()?;
                i += 2;
            }
            "--runtime-id" => {
                runtime_id = Some(RuntimeId::parse(&value()?)?);
                i += 2;
            }
            "--provider" => {
                providers.push(value()?);
                i += 2;
            }
            "--repo" => {
                repo = PathBuf::from(value()?);
                i += 2;
            }
            "--worktree-root" => {
                worktree_root = Some(PathBuf::from(value()?));
                i += 2;
            }
            "--permission-timeout" => {
                permission_timeout = value()?.parse()?;
                i += 2;
            }
            other => return Err(format!("未知参数：{other}（用 --help 看用法）").into()),
        }
    }

    let server = server.ok_or("缺少 --server，例如 --server http://127.0.0.1:8787")?;
    let token = token.ok_or("缺少 --token，或设环境变量 TEAMAI_TOKEN")?;
    if providers.is_empty() {
        return Err("至少用一个 --provider 说明本机能跑什么（例如 --provider mcode）".into());
    }
    let worktree_root = worktree_root.unwrap_or_else(|| repo.join(".teamai").join("worktrees"));

    Ok(DaemonConfig {
        server,
        token,
        name,
        host,
        runtime_id,
        providers,
        repo,
        worktree_root,
        permission_timeout: Duration::from_secs(permission_timeout),
    })
}

fn hostname() -> String {
    std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .unwrap_or_else(|_| "remote".to_string())
}

fn print_help() {
    println!(
        r#"teamai-daemon —— 把本机接成 teamai 的远程 runtime

用法：teamai-daemon --server <URL> --provider <名字> [参数]

  --server <URL>            服务端地址，http:// 或 ws:// 都行
  --token <TOKEN>           访问令牌（也可用环境变量 TEAMAI_TOKEN）
  --provider <名字>         本机能跑的 provider，可重复；例如 mcode / codex
  --name <名字>             展示名，默认取主机名
  --host <标识>             主机标识，仅用于展示
  --runtime-id <rtm_xxx>    固定 runtime 编号，重连/重启复用同一条记录
  --repo <路径>             代码仓库，默认当前目录
  --worktree-root <路径>    worktree 目录，默认 <repo>/.teamai/worktrees
  --permission-timeout <秒> 等人工确认的上限，默认 600

自定义 provider 的命令仍走环境变量：TEAMAI_PROVIDER_<大写名>="..."。
"#
    );
}
