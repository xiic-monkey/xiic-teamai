//! 1:1 私有 Chat：不建用户可见任务、消息直接触发智能体回复、
//! 会话续接、隐藏任务不泄露、停止回复。

use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Duration;
use teamai_core::agent::Agent;
use teamai_core::exec::{Run, RunLogEntry, RunLogKind, RunStatus};
use teamai_core::ids::ChatThreadId;
use teamai_core::wire::RunReport;
use teamai_service::{NewIssue, Team, TeamConfig};

static FILES: OnceLock<(PathBuf, PathBuf)> = OnceLock::new();

fn register_provider() -> &'static (PathBuf, PathBuf) {
    FILES.get_or_init(|| {
        let script = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../teamai-acp/tests/fixtures/fake_chat_agent.py"
        );
        let dir = std::env::temp_dir().join(format!(
            "teamai-direct-chat-env-{}-{}",
            std::process::id(),
            teamai_core::time::now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let prompt_out = dir.join("prompt.txt");
        let load_out = dir.join("load.txt");
        // SAFETY: 这个测试二进制只跑这组直聊夹具，值在 Once 内设置一次。
        unsafe {
            std::env::set_var(
                "TEAMAI_PROVIDER_P0CHATFAKE",
                format!("python3 '{script}'"),
            );
            std::env::set_var("FAKE_CHAT_REPLY", "收到，这是私聊回复");
            std::env::set_var("FAKE_CHAT_PROMPT_OUT", &prompt_out);
            std::env::set_var("FAKE_CHAT_LOAD_OUT", &load_out);
        }
        (prompt_out, load_out)
    })
}

async fn wait_messages(
    team: &Team,
    thread: ChatThreadId,
    want: usize,
) -> Vec<teamai_core::automation::ChatMessage> {
    let mut messages = Vec::new();
    for _ in 0..300 {
        tokio::time::sleep(Duration::from_millis(20)).await;
        messages = team.messages(thread, 50).unwrap();
        if messages.len() >= want {
            break;
        }
    }
    messages
}

#[tokio::test]
async fn 私聊自动回复_续接会话_隐藏任务且可停止() {
    let (prompt_out, load_out) = register_provider();
    let base = std::env::temp_dir().join(format!(
        "teamai-direct-chat-{}-{}",
        std::process::id(),
        teamai_core::time::now_ms()
    ));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    // 非 git 目录：Worktree 会退化为直接在目录里跑，测试不依赖 git。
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
        .create_agent(Agent::new(team.workspace().id, "小码", "p0chatfake"))
        .unwrap();
    let agent_member = team
        .store()
        .member_for_agent(agent.id)
        .unwrap()
        .expect("智能体应当有对应成员");

    let first_visible = team.create_issue(NewIssue::new("可见任务甲")).unwrap();
    let thread = team
        .create_direct_thread(agent.id, Some("和小码的私聊"), None)
        .unwrap();
    let second_visible = team.create_issue(NewIssue::new("可见任务乙")).unwrap();
    assert_eq!(first_visible.number, 1);
    assert_eq!(second_visible.number, 2, "隐藏任务不能占用用户任务编号");
    assert!(thread.is_direct());
    assert_eq!(thread.owner, Some(team.me().id));
    assert_eq!(thread.agent_id, Some(agent.id));
    let hidden_id = thread.issue_id.expect("私聊应当有隐藏任务");
    let hidden = team.store().get_issue(hidden_id).unwrap().unwrap();
    assert!(hidden.hidden);
    assert_eq!(hidden.number, 0);
    assert!(
        team.issues(&teamai_store::IssueFilter::default())
            .unwrap()
            .iter()
            .all(|i| i.id != hidden_id),
        "隐藏任务不能出现在任务列表"
    );
    assert!(
        team.issue_by_key("#0").unwrap().is_none(),
        "隐藏任务不能通过 KEY 查到"
    );
    assert_eq!(
        team.claim_ready_issues(),
        0,
        "私聊隐藏任务不能被自动认领派活"
    );
    let search = team
        .search_filtered("私聊", 20, Some("issues,comments"))
        .unwrap();
    assert!(
        search.issues.is_empty() && search.comments.is_empty(),
        "隐藏任务不能出现在任务或评论搜索"
    );

    // 第一条消息自动触发回复，不创建可见任务。
    team.send_message(thread.id, "你好").unwrap();
    let messages = wait_messages(&team, thread.id, 2).await;
    assert_eq!(messages.len(), 2, "应当有用户消息和一条智能体回复：{messages:?}");
    assert_eq!(messages[0].body, "你好");
    assert_eq!(messages[1].body, "收到，这是私聊回复");
    assert_eq!(messages[1].author, Some(agent_member.id));
    let runs = team.runs(hidden_id, 10).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].status, RunStatus::Succeeded, "{:?}", runs[0].error);
    assert_eq!(runs[0].session_id.as_deref(), Some("sess-chat-0001"));
    let first_prompt = std::fs::read_to_string(prompt_out).unwrap();
    assert!(first_prompt.contains("你好"), "提示词要包含当前消息：{first_prompt}");

    // 第二条消息续接上次会话，并把上一轮回复带进上下文。
    team.send_message(thread.id, "继续").unwrap();
    let messages = wait_messages(&team, thread.id, 4).await;
    assert_eq!(messages.len(), 4, "第二轮应当再产生一问一答：{messages:?}");
    assert_eq!(messages[1].body, "收到，这是私聊回复");
    assert_eq!(messages[2].body, "继续");
    assert_eq!(messages[3].body, "收到，这是私聊回复");
    let runs = team.runs(hidden_id, 10).unwrap();
    assert_eq!(runs.len(), 2, "第二次应当新开一条运行：{runs:?}");
    assert!(
        runs.iter().all(|r| r.status == RunStatus::Succeeded),
        "两次运行都应当成功：{:?}",
        runs.iter().map(|r| &r.error).collect::<Vec<_>>()
    );
    let loaded = std::fs::read_to_string(load_out).expect("第二轮应当续接 ACP 会话");
    assert_eq!(loaded, "sess-chat-0001");
    let second_prompt = std::fs::read_to_string(prompt_out).unwrap();
    assert!(
        second_prompt.contains("收到，这是私聊回复") && second_prompt.contains("继续"),
        "第二轮提示词要带上前一轮回复和当前消息：{second_prompt}"
    );

    // 私聊事件只属于拥有者，不进入工作区审计流。
    let raw_events = team
        .store()
        .recent_events(team.workspace().id, 200)
        .unwrap();
    assert!(
        raw_events
            .iter()
            .any(|e| e.private_to == Some(team.me().id)),
        "私聊运行事件应当带上 private_to 标记"
    );
    assert!(
        team.recent_events(200)
            .unwrap()
            .iter()
            .all(|e| e.private_to.is_none()),
        "私聊事件不能出现在工作区审计流"
    );
    assert!(
        team.usage_by_issue(20)
            .unwrap()
            .iter()
            .all(|u| u.issue_id != hidden_id),
        "隐藏任务不能出现在任务用量排行"
    );

    // 远程 runtime 回传的日志同样要写回私聊，而不是走任务评审通知。
    let remote_thread = team
        .create_direct_thread(agent.id, Some("远程私聊"), None)
        .unwrap();
    let remote_hidden = remote_thread.issue_id.unwrap();
    let mut remote_run = Run::new(team.workspace().id, remote_hidden, agent.id);
    remote_run.status = RunStatus::Running;
    team.store().insert_run(&remote_run).unwrap();
    let mut finished = remote_run.clone();
    finished.status = RunStatus::Succeeded;
    finished.ended_at = Some(teamai_core::time::now_ms());
    team.apply_run_report(RunReport {
        run: finished,
        logs: vec![RunLogEntry::new(
            remote_run.id,
            1,
            RunLogKind::Text,
            serde_json::json!({"text": "远程私聊回复"}),
        )],
    })
    .unwrap();
    let remote_messages = team.messages(remote_thread.id, 10).unwrap();
    assert_eq!(remote_messages.len(), 1);
    assert_eq!(remote_messages[0].body, "远程私聊回复");
    assert_eq!(remote_messages[0].author, Some(agent_member.id));
    assert!(
        team.inbox(false, 100)
            .unwrap()
            .iter()
            .all(|item| item.issue_id != Some(remote_hidden)),
        "私聊回复不应给任务收件箱发评审请求"
    );
    team.delete_thread(remote_thread.id).unwrap();

    // 用慢速标记验证停止回复：运行中的私聊可以被取消，并写回一条系统消息。
    let slow = team.create_direct_thread(agent.id, Some("慢速私聊"), None).unwrap();
    team.send_message(slow.id, "SLOW_CHAT_TEST 先别回复").unwrap();
    let mut active = None;
    for _ in 0..200 {
        tokio::time::sleep(Duration::from_millis(20)).await;
        active = team.thread_active_run(slow.id).unwrap();
        if active.is_some() {
            break;
        }
    }
    assert!(active.is_some(), "慢速私聊应当处于回复中");
    assert!(team.stop_thread(slow.id).unwrap(), "应当找到并取消进行中的回复");
    let messages = wait_messages(&team, slow.id, 2).await;
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[1].body, "已停止回复");
    let slow_hidden = slow.issue_id.unwrap();
    let mut slow_runs = Vec::new();
    for _ in 0..200 {
        tokio::time::sleep(Duration::from_millis(20)).await;
        slow_runs = team.runs(slow_hidden, 10).unwrap();
        if slow_runs.iter().any(|r| r.status.is_terminal()) {
            break;
        }
    }
    assert!(
        slow_runs.iter().any(|r| r.status == RunStatus::Cancelled),
        "停止后运行应当记为取消：{slow_runs:?}"
    );

    // 删除私聊会连带清理隐藏任务。
    team.delete_thread(slow.id).unwrap();
    assert!(team.store().get_issue(slow_hidden).unwrap().is_none());
    team.delete_thread(thread.id).unwrap();
    assert!(team.store().get_issue(hidden_id).unwrap().is_none());
    assert!(team.thread(thread.id).is_err());

    let _ = std::fs::remove_dir_all(&base);
}
