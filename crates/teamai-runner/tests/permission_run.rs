//! Runner 的权限链路测试：人工确认挂起 → 回复 → Agent 继续。
//!
//! 用 `teamai-acp` 的夹具 agent（会主动发一次权限请求）跑完整流程。
//! runner 只管运行本身，任务状态由 service 负责，所以这里断言的是
//! 运行状态与事件，不是任务状态。

use std::process::Command;
use std::sync::Arc;
use std::time::Duration;
use teamai_acp::{PermissionDecision, ProviderSpec};
use teamai_core::agent::Agent;
use teamai_core::event::EventKind;
use teamai_core::exec::{Run, RunStatus};
use teamai_core::issue::Issue;
use teamai_core::org::Workspace;
use teamai_core::workflow::default_states;
use teamai_runner::{PermissionFuture, RunSpec, Runner};
use teamai_store::Store;

fn fake_provider() -> ProviderSpec {
    let script = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../teamai-acp/tests/fixtures/fake_agent.py"
    );
    ProviderSpec::new("fake", format!("python3 '{script}'"))
}

/// 造一个只有一个空提交的空仓库，供 worktree 使用。
fn make_repo(dir: &std::path::Path) {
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

struct Fixture {
    store: Arc<Store>,
    spec: RunSpec,
}

fn setup(name: &str, provider: ProviderSpec, timeout: Duration) -> Fixture {
    let base = std::env::temp_dir().join(format!("teamai-runner-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let repo = base.join("repo");
    let worktrees = base.join("worktrees");
    make_repo(&repo);

    let store = Arc::new(Store::open(base.join("t.db")).unwrap());
    let ws = Workspace::new("权限测试");
    store.insert_workspace(&ws).unwrap();
    let states = default_states(ws.id);
    for s in &states {
        store.insert_state(s).unwrap();
    }
    let agent = Agent::new(ws.id, "小码", "fake");
    store.insert_agent(&agent).unwrap();
    let mut issue = Issue::new(ws.id, None, 0, "权限测试", states[2].id);
    issue.body = "触发权限请求".into();
    store.insert_issue(&mut issue).unwrap();

    let mut run = Run::new(ws.id, issue.id, agent.id);
    store.insert_run(&run).unwrap();
    run.transition(RunStatus::Running);
    store.update_run(&run).unwrap();

    let spec = RunSpec {
        handoff: None,
        run_id: run.id,
        workspace_id: ws.id,
        issue_id: issue.id,
        branch_key: format!("TEAM-{}", issue.number),
        title: issue.title.clone(),
        body: issue.body.clone(),
        docs: Vec::new(),
        skills: Vec::new(),
        squad: None,
        system_prompt: None,
        provider,
        model: None,
        thinking_level: None,
        mcp_config: None,
        repo,
        worktree_root: worktrees,
        permission_timeout: timeout,
        run_timeout: None,
        resume_session: None,
        cancel: None,
    };
    Fixture { store, spec }
}

fn resolved_decisions(store: &Store, run_id: teamai_core::ids::RunId) -> Vec<bool> {
    store
        .events_for_run(run_id)
        .unwrap()
        .into_iter()
        .filter_map(|e| match &e.kind {
            EventKind::PermissionResolved { approved, .. } => Some(*approved),
            _ => None,
        })
        .collect()
}

/// 批准：Agent 挂起等确认，回复后继续跑完。
#[tokio::test]
async fn 批准后_agent_继续并记录已批准() {
    let fx = setup("approve", fake_provider(), Duration::from_secs(30));
    let run_id = fx.spec.run_id;
    let runner = Runner::new(fx.store.clone());

    let result = runner
        .run(fx.spec, move |prompt| -> (i64, PermissionFuture) {
            let options = prompt.options.clone();
            (
                1,
                Box::pin(async move {
                    // 模拟用户过了一会儿才点「允许一次」
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    let allow = options
                        .iter()
                        .find(|o| o.kind == teamai_core::event::PermissionChoiceKind::AllowOnce)
                        .unwrap()
                        .id
                        .clone();
                    PermissionDecision::Select(allow)
                }),
            )
        })
        .await
        .expect("运行应当成功");

    assert_eq!(result.stop_reason, "end_turn");
    assert_eq!(result.run.status, RunStatus::Succeeded);
    assert_eq!(
        result.run.session_id.as_deref(),
        Some("sess-fake-0001"),
        "运行要保存 ACP 会话编号，供后续运行续接"
    );

    let events = fx.store.events_for_run(run_id).unwrap();
    assert!(
        events
            .iter()
            .any(|e| matches!(e.kind, EventKind::PermissionRequested { .. })),
        "应当记录权限请求事件"
    );
    assert_eq!(resolved_decisions(&fx.store, run_id), vec![true], "批准应记为 approved=true");

    // 权限也进运行日志，UI 回看时不会丢
    let logs = fx.store.list_logs(run_id, 0, 200).unwrap();
    assert!(logs.iter().any(|l| l.kind == teamai_core::exec::RunLogKind::Permission));
}

/// 拒绝：ACP 里「拒绝一次」也是选项，必须记成拒绝而不是批准。
#[tokio::test]
async fn 拒绝后记录为未批准() {
    let fx = setup("reject", fake_provider(), Duration::from_secs(30));
    let run_id = fx.spec.run_id;
    let runner = Runner::new(fx.store.clone());

    runner
        .run(fx.spec, move |prompt| -> (i64, PermissionFuture) {
            let options = prompt.options.clone();
            (
                1,
                Box::pin(async move {
                    let reject = options
                        .iter()
                        .find(|o| o.kind == teamai_core::event::PermissionChoiceKind::RejectOnce)
                        .unwrap()
                        .id
                        .clone();
                    PermissionDecision::Select(reject)
                }),
            )
        })
        .await
        .expect("运行应当能收尾");

    assert_eq!(
        resolved_decisions(&fx.store, run_id),
        vec![false],
        "拒绝应记为 approved=false"
    );
}

/// Agent 在等确认时自己挂掉：不能把运行永久挂住。
#[tokio::test]
async fn agent_等待权限时退出_运行能收尾() {
    let mut provider = fake_provider();
    provider
        .env
        .push(("FAKE_AGENT_DIE_AFTER_REQUEST".into(), "1".into()));
    let fx = setup("dies", provider, Duration::from_millis(500));
    let run_id = fx.spec.run_id;
    let runner = Runner::new(fx.store.clone());

    // 永远不回复权限请求，模拟「用户一直没点，Agent 却先挂了」
    let run = runner.run(fx.spec, |_prompt| -> (i64, PermissionFuture) {
        (1, Box::pin(std::future::pending()))
    });

    let result = tokio::time::timeout(Duration::from_secs(10), run)
        .await
        .expect("Agent 退出后运行必须收尾，不能永久挂起");

    let outcome = result.expect("应当以取消收尾，而不是报错或挂住");
    assert_eq!(outcome.run.status, RunStatus::Cancelled, "没人确认权限时应取消");
    assert!(outcome.run.ended_at.is_some(), "收尾必须落 ended_at");
    assert_ne!(outcome.stop_reason, "end_turn");

    let events = fx.store.events_for_run(run_id).unwrap();
    assert!(
        events
            .iter()
            .any(|e| matches!(e.kind, EventKind::PermissionRequested { .. })),
        "权限请求事件应当已经落库"
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e.kind, EventKind::RunFinished { .. })),
        "必须广播收尾事件"
    );
}

/// 运行级超时：Agent 迟迟不返回时按失败收尾，不能永久占着「执行中」。
#[tokio::test]
async fn 运行超时会停止并标记失败() {
    let mut provider = fake_provider();
    provider
        .env
        .push(("FAKE_AGENT_SLEEP_SECS".into(), "2".into()));
    let mut fx = setup("run-timeout", provider, Duration::from_secs(30));
    fx.spec.run_timeout = Some(Duration::from_millis(200));
    let run_id = fx.spec.run_id;
    let runner = Runner::new(fx.store.clone());

    let result = tokio::time::timeout(
        Duration::from_secs(10),
        runner.run(fx.spec, |_prompt| -> (i64, PermissionFuture) {
            (1, Box::pin(std::future::pending()))
        }),
    )
    .await
    .expect("超时必须在限定时间内收尾");

    let outcome = result.expect("超时应当落到运行结果上，而不是 runner 报错");
    assert_eq!(outcome.run.status, RunStatus::Failed, "超时按失败处理");
    assert_eq!(outcome.stop_reason, "timeout");
    assert!(
        outcome
            .error
            .as_deref()
            .is_some_and(|e| e.contains("超时")),
        "错误信息要说明超时：{:?}",
        outcome.error
    );
    assert!(outcome.run.ended_at.is_some(), "收尾必须落 ended_at");

    let events = fx.store.events_for_run(run_id).unwrap();
    assert!(
        events.iter().any(|e| matches!(
            &e.kind,
            EventKind::System { message } if message.contains("超时")
        )),
        "应当给出一条例外提示，方便回看"
    );
}

/// 工作区里没人管的时候，运行不能停在活跃态。
#[tokio::test]
async fn 成功运行后不再计入活跃运行() {
    let fx = setup("active", fake_provider(), Duration::from_secs(30));
    let agent_id = fx.store.get_run(fx.spec.run_id).unwrap().unwrap().agent_id;
    let runner = Runner::new(fx.store.clone());

    runner
        .run(fx.spec, |prompt| -> (i64, PermissionFuture) {
            let options = prompt.options.clone();
            (
                1,
                Box::pin(async move {
                    let allow = options
                        .iter()
                        .find(|o| o.kind == teamai_core::event::PermissionChoiceKind::AllowOnce)
                        .unwrap()
                        .id
                        .clone();
                    PermissionDecision::Select(allow)
                }),
            )
        })
        .await
        .unwrap();

    assert_eq!(fx.store.active_run_count(agent_id).unwrap(), 0);
}

/// Agent 一启动就退出：必须记为失败（不是取消），而且错误信息要能看懂。
///
/// 这里用 `/bin/false`：进程能起来、立刻退出，走的是最难处理的那条路。
#[tokio::test]
async fn agent_启动后立刻退出_记为失败并给出可读原因() {
    let fx = setup(
        "exited",
        ProviderSpec::new("dead", "/bin/false"),
        Duration::from_secs(5),
    );
    let runner = Runner::new(fx.store.clone());
    let outcome = runner
        .run(fx.spec, |_| {
            (1, Box::pin(async { PermissionDecision::Cancel }))
        })
        .await
        .expect("runner 自身不该报错：Agent 失败要体现在 outcome 里");

    assert_eq!(
        outcome.run.status,
        RunStatus::Failed,
        "Agent 崩了是失败，不是取消：取消只能由人触发"
    );
    let err = outcome.run.error.unwrap_or_default();
    assert!(
        !err.contains("task "),
        "不该把 tokio 内部的「task N was cancelled」直接抛给用户：{err}"
    );
    assert!(!err.is_empty(), "失败必须有原因，不能留空");
}
