//! teamai-daemon：跑在另一台机器上的 runtime。
//!
//! 它只做三件事：
//! 1. 连上服务端的 `/runtime/ws`，登记自己能跑哪些 provider
//! 2. 收到 `StartRun` 就在本机起 ACP 会话（复用 `teamai-runner`），
//!    权限请求实时转给服务端、等人工答复
//! 3. 跑完把运行状态 + 全量日志回传，服务端据此让任务进「待评审」
//!
//! 两个刻意的取舍：
//! - **本地有一个内存库**：runner 需要写日志和事件，直接让它写服务端的库是不可能的
//!   （跨机器）。所以 daemon 用 `Store::open_in_memory()` 当草稿纸，
//!   结束时把整份日志打包回传。这样 `teamai-runner` 一行都不用改。
//! - **断开就重连、消息不丢**：所有出站消息先进队列，连接没了就攒着，
//!   连上以后按序补发。权限请求这类一问一答的消息因此也能跨断线。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::stream::SplitSink;
use futures_util::{SinkExt, StreamExt};
use teamai_acp::{PermissionDecision, ProviderSpec};
use teamai_core::agent::{Agent, RuntimeStatus};
use teamai_core::event::PermissionPrompt;
use teamai_core::exec::{Run, RunStatus};
use teamai_core::ids::{RunId, RuntimeId};
use teamai_core::issue::Issue;
use teamai_core::org::Workspace;
use teamai_core::time::now_ms;
use teamai_core::wire::{
    RunReport, RunRequest, RuntimeHello, RuntimeToServer, ServerToRuntime, WireDecision,
};
use teamai_core::workflow::{StateCategory, WorkflowState};
use teamai_runner::{PermissionFuture, RunSpec, Runner};
use teamai_store::Store;
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot, watch};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

/// 启动参数。
#[derive(Debug, Clone)]
pub struct DaemonConfig {
    /// 服务端地址，`ws://host:port` 或 `http://host:port`（末尾斜杠可有可无）
    pub server: String,
    pub token: String,
    /// 展示名，例如「构建机 2 号」
    pub name: String,
    /// 主机标识，仅用于展示
    pub host: String,
    /// 固定 runtime 编号，重连/重启都复用同一条记录；缺省由服务端新建
    pub runtime_id: Option<RuntimeId>,
    /// 本机能启动的 provider 名
    pub providers: Vec<String>,
    /// 本机代码仓库
    pub repo: PathBuf,
    /// worktree 落盘目录
    pub worktree_root: PathBuf,
    /// 等人工确认的上限
    pub permission_timeout: Duration,
}

type Stream = WebSocketStream<MaybeTlsStream<TcpStream>>;
type SinkHalf = SplitSink<Stream, Message>;
type SharedSink = Arc<tokio::sync::Mutex<Option<SinkHalf>>>;

/// 在飞的运行：取消通道与等答复的权限请求。
#[derive(Default)]
struct Inflight {
    cancels: Mutex<HashMap<RunId, watch::Sender<bool>>>,
    perms: Mutex<HashMap<String, oneshot::Sender<WireDecision>>>,
    active: AtomicUsize,
}

impl Inflight {
    fn track(&self, run_id: RunId, tx: watch::Sender<bool>) {
        self.cancels
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(run_id, tx);
    }

    fn cancel(&self, run_id: RunId) -> bool {
        let guard = self.cancels.lock().unwrap_or_else(|e| e.into_inner());
        guard.get(&run_id).map(|tx| tx.send(true).is_ok()).unwrap_or(false)
    }

    fn decide(&self, request_id: &str, decision: WireDecision) -> bool {
        let mut guard = self.perms.lock().unwrap_or_else(|e| e.into_inner());
        match guard.remove(request_id) {
            Some(tx) => tx.send(decision).is_ok(),
            None => false,
        }
    }
}

#[derive(Clone)]
struct Ctx {
    cfg: Arc<DaemonConfig>,
    store: Arc<Store>,
    out: mpsc::UnboundedSender<RuntimeToServer>,
    inflight: Arc<Inflight>,
}

/// 起一个 daemon，一直跑到进程被杀。
///
/// 内部自带重连：连不上或掉线就退避重试，退出循环的唯一方式是任务结束。
pub async fn run(cfg: DaemonConfig) -> std::io::Result<()> {
    run_with_shutdown(cfg, std::future::pending()).await
}

/// 可被外部叫停的版本：测试与 `ctrl-c` 都用它。
///
/// 停止时会主动放掉连接，服务端那边才会看到「这台机器离线了」；
/// 否则后台的心跳任务会让 socket 一直活着，界面上的在线状态就成了假的。
pub async fn run_with_shutdown<F>(cfg: DaemonConfig, shutdown: F) -> std::io::Result<()>
where
    F: std::future::Future<Output = ()>,
{
    let store = Arc::new(Store::open_in_memory().map_err(to_io)?);
    let (out, out_rx) = mpsc::unbounded_channel();
    let sink: SharedSink = Arc::new(tokio::sync::Mutex::new(None));

    let ctx = Ctx {
        cfg: Arc::new(cfg),
        store,
        out: out.clone(),
        inflight: Arc::new(Inflight::default()),
    };

    let writer_task = tokio::spawn(writer(out_rx, sink.clone()));
    let heartbeat_task = tokio::spawn(heartbeat(out));
    let mut shutdown = std::pin::pin!(shutdown);

    let mut backoff = 2u64;
    loop {
        let outcome = tokio::select! {
            _ = &mut shutdown => {
                tracing::info!("收到停止信号，断开服务端");
                break;
            }
            r = connect_once(&ctx, &sink) => r,
        };

        match outcome {
            Ok(()) => {
                tracing::warn!("与服务端的连接结束，准备重连");
                backoff = 2;
            }
            Err(e) => tracing::warn!(error = %e, "连不上服务端，{backoff} 秒后重试"),
        }

        tokio::select! {
            _ = &mut shutdown => {
                tracing::info!("收到停止信号，断开服务端");
                break;
            }
            _ = tokio::time::sleep(Duration::from_secs(backoff)) => {}
        }
        backoff = (backoff * 2).min(10);
    }

    // 收摊：停掉心跳与写出口，连接随之关闭
    heartbeat_task.abort();
    writer_task.abort();
    Ok(())
}

/// 一次连接的生命周期：注册 → 读消息 → 断开时清掉出口。
async fn connect_once(ctx: &Ctx, sink: &SharedSink) -> Result<(), String> {
    let url = runtime_url(&ctx.cfg.server, &ctx.cfg.token);
    let (ws, _resp) = tokio_tungstenite::connect_async(&url)
        .await
        .map_err(|e| e.to_string())?;
    let (sink_half, mut stream) = ws.split();
    *sink.lock().await = Some(sink_half);

    let _ = ctx.out.send(RuntimeToServer::Register(RuntimeHello {
        runtime_id: ctx.cfg.runtime_id,
        name: ctx.cfg.name.clone(),
        host: ctx.cfg.host.clone(),
        providers: ctx.cfg.providers.clone(),
    }));
    tracing::info!(server = %ctx.cfg.server, "已连接服务端");

    while let Some(frame) = stream.next().await {
        match frame {
            Ok(Message::Text(text)) => {
                match serde_json::from_str::<ServerToRuntime>(text.as_str()) {
                    Ok(ServerToRuntime::StartRun(req)) => spawn_run(ctx, req),
                    Ok(ServerToRuntime::CancelRun { run_id }) => {
                        if !ctx.inflight.cancel(run_id) {
                            tracing::warn!(run = %run_id, "要取消的运行不在本机");
                        }
                    }
                    Ok(ServerToRuntime::PermissionDecision {
                        request_id,
                        decision,
                    }) => {
                        if !ctx.inflight.decide(&request_id, decision) {
                            tracing::warn!(request = %request_id, "权限回答没有对应的请求");
                        }
                    }
                    Err(e) => tracing::warn!(error = %e, "服务端消息解析失败"),
                }
            }
            Ok(Message::Close(_)) => break,
            Ok(_) => {}
            Err(e) => {
                tracing::warn!(error = %e, "读取服务端消息失败");
                break;
            }
        }
    }

    *sink.lock().await = None;
    Ok(())
}

pub fn runtime_url(server: &str, token: &str) -> String {
    let base = server.trim_end_matches('/');
    // 允许直接写 http(s)://，省得用户自己换算成 ws(s)://
    let base = if let Some(rest) = base.strip_prefix("http://") {
        format!("ws://{rest}")
    } else if let Some(rest) = base.strip_prefix("https://") {
        format!("wss://{rest}")
    } else {
        base.to_string()
    };
    format!("{base}/runtime/ws?token={token}")
}

// ---------------------------------------------------------------- 出站队列

/// 唯一的写出口。连接断了就把消息攒在本地 deque 里，连上后按序补发。
async fn writer(mut rx: mpsc::UnboundedReceiver<RuntimeToServer>, sink: SharedSink) {
    let mut pending: std::collections::VecDeque<RuntimeToServer> =
        std::collections::VecDeque::new();
    loop {
        if pending.is_empty() {
            match rx.recv().await {
                Some(msg) => pending.push_back(msg),
                None => break,
            }
        }

        while let Some(msg) = pending.pop_front() {
            let Ok(text) = serde_json::to_string(&msg) else {
                continue;
            };
            let mut guard = sink.lock().await;
            let sent = match guard.as_mut() {
                Some(s) => s.send(Message::Text(text.into())).await.is_ok(),
                None => false,
            };
            if !sent {
                *guard = None;
                drop(guard);
                pending.push_front(msg);
                break;
            }
        }

        if !pending.is_empty() {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
}

async fn heartbeat(out: mpsc::UnboundedSender<RuntimeToServer>) {
    let mut ticker = tokio::time::interval(Duration::from_secs(20));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticker.tick().await;
        if out.send(RuntimeToServer::Heartbeat { at: now_ms() }).is_err() {
            break;
        }
    }
}

// ---------------------------------------------------------------- 跑一次

fn spawn_run(ctx: &Ctx, req: RunRequest) {
    let ctx = ctx.clone();
    if ctx.inflight.active.fetch_add(1, Ordering::SeqCst) == 0 {
        let _ = ctx.out.send(RuntimeToServer::Status {
            status: RuntimeStatus::Busy,
        });
    }
    tokio::spawn(async move {
        execute(ctx.clone(), req).await;
        if ctx.inflight.active.fetch_sub(1, Ordering::SeqCst) == 1 {
            let _ = ctx.out.send(RuntimeToServer::Status {
                status: RuntimeStatus::Online,
            });
        }
    });
}

async fn execute(ctx: Ctx, req: RunRequest) {
    let run_id = req.run_id;
    let started = std::time::Instant::now();

    if let Err(e) = seed(&ctx.store, &req) {
        tracing::error!(error = %e, run = %run_id, "本地草稿库初始化失败");
        report(&ctx, failure(&req, format!("daemon 本地准备失败：{e}")));
        return;
    }

    let Some(provider) = ProviderSpec::resolve(&req.provider) else {
        report(
            &ctx,
            failure(&req, format!("本机没有 provider「{}」的启动配置", req.provider)),
        );
        return;
    };

    let (cancel_tx, cancel_rx) = watch::channel(false);
    ctx.inflight.track(run_id, cancel_tx);

    let spec = RunSpec {
        run_id,
        workspace_id: req.workspace_id,
        issue_id: req.issue_id,
        branch_key: req.branch_key.clone(),
        title: req.title.clone(),
        body: req.body.clone(),
        handoff: req.handoff.clone(),
        skills: req.skills.clone(),
        docs: req.docs.clone(),
        squad: req.squad.clone(),
        system_prompt: req.system_prompt.clone(),
        provider,
        model: req.model.clone(),
        thinking_level: req.thinking_level.clone(),
        mcp_config: req.mcp_config.clone(),
        repo: ctx.cfg.repo.clone(),
        worktree_root: ctx.cfg.worktree_root.clone(),
        permission_timeout: Duration::from_secs(req.permission_timeout_secs),
        run_timeout: (req.run_timeout_secs > 0)
            .then(|| Duration::from_secs(req.run_timeout_secs)),
        resume_session: req.resume_session.clone(),
        cancel: Some(cancel_rx),
    };

    // 权限：转给服务端，等那边的人点完再回来。
    // request_id 加运行前缀，避免两个会话的 ACP 编号撞车（它们每会话都从 1 开始）。
    let out = ctx.out.clone();
    let inflight = ctx.inflight.clone();
    let prefix = run_id.to_string();
    let hook = move |prompt: &PermissionPrompt| -> (i64, PermissionFuture) {
        let request_id = format!("{prefix}:{}", prompt.request_id);
        let (tx, rx) = oneshot::channel();
        inflight
            .perms
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(request_id.clone(), tx);
        let forwarded = PermissionPrompt {
            entry_id: 0, // 服务端会重新发号
            request_id,
            ..prompt.clone()
        };
        let _ = out.send(RuntimeToServer::PermissionAsked {
            prompt: forwarded,
        });
        (
            0,
            Box::pin(async move {
                match rx.await {
                    Ok(WireDecision::Select { option_id }) => PermissionDecision::Select(option_id),
                    _ => PermissionDecision::Cancel,
                }
            }),
        )
    };

    let runner = Runner::new(ctx.store.clone());
    let outcome = runner.run(spec, hook).await;

    let run = match outcome {
        Ok(o) => o.run,
        Err(e) => {
            let msg = e.to_string();
            tracing::warn!(run = %run_id, error = %msg, "运行失败");
            let mut run = ctx
                .store
                .get_run(run_id)
                .ok()
                .flatten()
                .unwrap_or_else(|| Run::new(req.workspace_id, req.issue_id, req.agent_id));
            if !run.status.is_terminal() {
                run.transition(RunStatus::Failed);
            }
            run.error = Some(msg);
            let _ = ctx.store.update_run(&run);
            run
        }
    };

    let logs = ctx.store.list_logs(run_id, 0, 50_000).unwrap_or_default();
    tracing::info!(
        run = %run_id,
        status = %run.status.label(),
        logs = logs.len(),
        ms = started.elapsed().as_millis(),
        "运行收尾，回传服务端"
    );
    ctx.inflight
        .cancels
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&run_id);
    report(&ctx, RunReport { run, logs });
}

fn report(ctx: &Ctx, report: RunReport) {
    let _ = ctx.out.send(RuntimeToServer::RunReport(report));
}

/// 构造一条「没跑起来」的结果，服务端照样能收尾。
fn failure(req: &RunRequest, why: String) -> RunReport {
    let mut run = Run::new(req.workspace_id, req.issue_id, req.agent_id);
    run.id = req.run_id;
    run.transition(RunStatus::Failed);
    run.error = Some(why);
    RunReport { run, logs: Vec::new() }
}

/// 本地草稿库里补齐外键要求的那几行。
///
/// runner 只需要 runs / run_logs 两张表，但库开着外键约束，
/// 所以工作区、状态列、任务、智能体都得有占位记录。
fn seed(store: &Store, req: &RunRequest) -> Result<(), String> {
    let exists = |e: teamai_store::StoreError| e.to_string();

    if store
        .get_workspace(req.workspace_id)
        .map_err(exists)?
        .is_none()
    {
        let ws = Workspace {
            id: req.workspace_id,
            ..Workspace::new("远程工作区")
        };
        store.insert_workspace(&ws).map_err(exists)?;
    }

    let state = WorkflowState::new(req.workspace_id, "远程执行", StateCategory::InProgress, 0);
    store.insert_state(&state).map_err(exists)?;

    let mut issue = Issue::new(req.workspace_id, None, 0, req.title.clone(), state.id);
    issue.id = req.issue_id;
    issue.body = req.body.clone();
    store.insert_issue(&mut issue).map_err(exists)?;

    let mut agent = Agent::new(req.workspace_id, "远程智能体", req.provider.clone());
    agent.id = req.agent_id;
    store.insert_agent(&agent).map_err(exists)?;

    let mut run = Run::new(req.workspace_id, req.issue_id, req.agent_id);
    run.id = req.run_id;
    run.branch = Some(req.branch_key.clone());
    store.insert_run(&run).map_err(exists)?;
    Ok(())
}

fn to_io(e: teamai_store::StoreError) -> std::io::Error {
    std::io::Error::other(e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_url_accepts_http_and_ws() {
        assert_eq!(
            runtime_url("http://h:1/", "t"),
            "ws://h:1/runtime/ws?token=t"
        );
        assert_eq!(
            runtime_url("ws://h:1", "t"),
            "ws://h:1/runtime/ws?token=t"
        );
        assert_eq!(
            runtime_url("https://h", "t"),
            "wss://h/runtime/ws?token=t"
        );
    }

    #[test]
    fn inflight_tracks_cancel_and_decisions() {
        let f = Inflight::default();
        assert!(!f.cancel(RunId::new()), "不认识的在飞运行不能取消");
        assert!(!f.decide("nope", WireDecision::Cancel));

        let run_id = RunId::new();
        let (tx, rx) = watch::channel(false);
        f.track(run_id, tx);
        assert!(f.cancel(run_id));
        assert!(*rx.borrow());

        let (ptx, mut prx) = oneshot::channel();
        f.perms.lock().unwrap().insert("req-1".into(), ptx);
        assert!(f.decide(
            "req-1",
            WireDecision::Select {
                option_id: "allow-once".into()
            }
        ));
        let got = prx.try_recv().unwrap();
        assert_eq!(
            got,
            WireDecision::Select {
                option_id: "allow-once".into()
            }
        );
        assert!(
            !f.decide("req-1", WireDecision::Cancel),
            "同一条请求只能答一次"
        );
    }
}
