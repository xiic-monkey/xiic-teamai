//! teamai-app 入口。
//!
//! 单进程结构：
//! - 主线程跑 gpui-kit GUI；
//! - 后台 tokio 运行时跑 service、runner（ACP 会话）与 Autopilot 调度。
//!
//! 两边通过 SQLite 与事件流交换，不共享内存状态。

use std::path::PathBuf;
use std::time::Duration;
use teamai_service::{Team, TeamConfig};

/// Autopilot 调度轮询间隔。
const SCHEDULER_INTERVAL: Duration = Duration::from_secs(30);

fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_target(false)
        .init();

    let raw: Vec<String> = std::env::args().skip(1).collect();
    let mut workspace_selector = None;
    let mut positional = Vec::new();
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == "--workspace" {
            i += 1;
            let value = raw
                .get(i)
                .ok_or("--workspace 需要一个工作区 slug 或编号")?;
            workspace_selector = Some(value.clone());
        } else {
            positional.push(raw[i].clone());
        }
        i += 1;
    }
    let db = positional
        .first()
        .map(PathBuf::from)
        .unwrap_or_else(default_db_path);
    let repo = positional
        .get(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));

    if let Some(parent) = db.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let config = TeamConfig {
        repo: repo.clone(),
        worktree_root: repo.join(".teamai").join("worktrees"),
        workspace_selector,
        ..Default::default()
    };

    let rt = tokio::runtime::Runtime::new()?;
    let team = Team::bootstrap(&db, config)?;
    tracing::info!(?db, ?repo, workspace = %team.workspace().name, "teamai-app 启动");

    // Autopilot 调度。用 `_stop` 保活：sender 一旦丢弃，循环就会退出。
    let (_stop, stop_rx) = tokio::sync::watch::channel(false);
    {
        let team = team.clone();
        rt.spawn(async move { team.scheduler_loop(SCHEDULER_INTERVAL, stop_rx).await });
    }
    // Webhook 事件推送：桌面端常驻本机进程也自动跟随关键事件。
    {
        rt.spawn(team.clone().notify_loop());
    }

    teamai_app::run(team, rt.handle().clone())
}

/// 默认数据库位置：`~/.teamai/teamai.db`。
fn default_db_path() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    PathBuf::from(home).join(".teamai").join("teamai.db")
}
