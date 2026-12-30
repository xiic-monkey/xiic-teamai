//! 运行中追加消息：Agent 正在跑时再 `@` 它，消息先排队；
//! 当前运行成功后自动排下一轮，并把追加内容带进提示词。

use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Duration;
use teamai_core::agent::Agent;
use teamai_core::exec::RunStatus;
use teamai_service::{NewIssue, Team, TeamConfig};

static PROMPT_OUT: OnceLock<PathBuf> = OnceLock::new();

fn register_provider() -> &'static PathBuf {
    PROMPT_OUT.get_or_init(|| {
        let script = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../teamai-acp/tests/fixtures/fake_agent.py"
        );
        let dir = std::env::temp_dir().join(format!(
            "teamai-followup-env-{}-{}",
            std::process::id(),
            teamai_core::time::now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let prompt_out = dir.join("prompt.txt");
        // SAFETY: 这个测试二进制只跑这一组夹具，值在 Once 内设置一次。
        unsafe {
            std::env::set_var(
                "TEAMAI_PROVIDER_P0FOLLOWFAKE",
                format!("python3 '{script}'"),
            );
            std::env::set_var("FAKE_AGENT_SLEEP_SECS", "0.8");
            std::env::set_var("FAKE_AGENT_PROMPT_OUT", &prompt_out);
        }
        prompt_out
    })
}

#[tokio::test]
async fn 运行中提及会排队并在成功后自动接力() {
    let prompt_out = register_provider();
    let base = std::env::temp_dir().join(format!(
        "teamai-followup-{}-{}",
        std::process::id(),
        teamai_core::time::now_ms()
    ));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let team = Team::bootstrap(
        base.join("t.db"),
        TeamConfig {
            repo: base.clone(),
            worktree_root: base.join("worktrees"),
            retry_base_backoff: Duration::from_secs(60),
            ..Default::default()
        },
    )
    .unwrap();
    let agent = team
        .create_agent(Agent::new(
            team.workspace().id,
            "小码",
            "p0followfake",
        ))
        .unwrap();
    let issue = team.create_issue(NewIssue::new("会话式任务")).unwrap();
    // 先塞三条历史评论，让交接上下文里不会自动包含后面的追加评论，
    // 这样才能验证追加消息真的被单独拼进了提示词。
    for i in 1..=3 {
        team.comment(issue.id, format!("历史评论 {i}")).unwrap();
    }

    let first_run = team.dispatch(issue.id, agent.id).unwrap();
    // 等第一次运行真的跑起来，再把追加消息发出去。
    for _ in 0..200 {
        if team
            .store()
            .get_run(first_run)
            .unwrap()
            .is_some_and(|r| r.status == RunStatus::Running)
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let comment = team
        .comment(issue.id, "@小码 追加：补一个回归测试")
        .unwrap();
    let report = team.relay_mentions_report(issue.id, &comment).unwrap();
    assert!(report.dispatched.is_empty(), "当前运行还没结束，不该再并发派一条");
    assert_eq!(report.queued, vec!["小码"], "追加消息应当进入排队");
    let pending = team.store().pending_followups(issue.id, agent.id).unwrap();
    assert_eq!(pending.len(), 1, "应当有一条排队追加消息");
    assert_eq!(pending[0].body, "@小码 追加：补一个回归测试");

    // 同一条评论被重复处理时不能排两次。
    let again = team.relay_mentions_report(issue.id, &comment).unwrap();
    assert!(again.dispatched.is_empty() && again.queued.is_empty());
    assert_eq!(
        team.store().pending_followups(issue.id, agent.id).unwrap().len(),
        1
    );

    // 等第一次成功后自动排出的第二次运行也成功。
    let mut runs = Vec::new();
    for _ in 0..400 {
        tokio::time::sleep(Duration::from_millis(25)).await;
        runs = team.runs(issue.id, 10).unwrap();
        if runs.len() == 2 && runs.iter().all(|r| r.status.is_terminal()) {
            break;
        }
    }
    assert_eq!(runs.len(), 2, "追加消息应当自动再开一条运行：{runs:?}");
    assert!(
        runs.iter().all(|r| r.status == RunStatus::Succeeded),
        "两次运行都应当成功：{:?}",
        runs.iter().map(|r| &r.error).collect::<Vec<_>>()
    );
    assert!(
        team.store()
            .pending_followups(issue.id, agent.id)
            .unwrap()
            .is_empty(),
        "成功运行后追加消息应当被兑现"
    );

    let prompt = std::fs::read_to_string(prompt_out).unwrap();
    assert!(
        prompt.contains("【运行中追加的指令】") && prompt.contains("追加：补一个回归测试"),
        "追加消息要带进下一轮提示词：{prompt}"
    );

    let _ = std::fs::remove_dir_all(&base);
}
