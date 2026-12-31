//! store 的端到端读写测试：schema、CRUD、事件流、外键级联。

use teamai_core::agent::Agent;
use teamai_core::automation::{Autopilot, ChatMessage, ChatThread, TriggerKind};
use teamai_core::collab::{InboxItem, InboxKind};
use teamai_core::event::{DomainEvent, EventKind};
use teamai_core::exec::{Review, ReviewVerdict, Run, RunLogKind, RunStatus};
use teamai_core::ids::*;
use teamai_core::integration::{Channel, ChannelKind};
use teamai_core::issue::{Activity, ActivityKind, Comment, Issue, IssuePriority, Label};
use teamai_core::issue_view::{
    IssueView, IssueViewScopeType, IssueViewScopeVariant, IssueViewVisibility,
};
use teamai_core::org::{Member, Role, Skill, Squad, Workspace};
use teamai_core::project::{Project, ProjectDoc};
use teamai_core::usage::Usage;
use teamai_core::workflow::{StateCategory, default_states};
use teamai_store::{IssueFilter, Store};

fn seed(store: &Store) -> (Workspace, Vec<teamai_core::workflow::WorkflowState>) {
    let ws = Workspace::new("测试团队");
    store.insert_workspace(&ws).unwrap();
    let states = default_states(ws.id);
    for s in &states {
        store.insert_state(s).unwrap();
    }
    (ws, states)
}

#[test]
fn workspace_with_default_states_round_trips() {
    let store = Store::open_in_memory().unwrap();
    let (ws, states) = seed(&store);

    let loaded = store.get_workspace(ws.id).unwrap().unwrap();
    assert_eq!(loaded.name, "测试团队");
    assert_eq!(loaded.slug, ws.slug);

    let loaded_states = store.list_states(ws.id).unwrap();
    assert_eq!(loaded_states.len(), 6);
    assert_eq!(loaded_states[0].category, StateCategory::Backlog);
    assert_eq!(loaded_states[5].category, StateCategory::Cancelled);
    assert_eq!(states.len(), 6);

    // 按短名查
    assert!(store.get_workspace_by_slug(&ws.slug).unwrap().is_some());
}

#[test]
fn issue_number_is_allocated_per_project() {
    let store = Store::open_in_memory().unwrap();
    let (ws, states) = seed(&store);
    let project = Project::new(ws.id, "主项目", "team");
    store.insert_project(&project).unwrap();

    let todo = states[1].id;
    for expected in 1..=3 {
        let mut issue = Issue::new(ws.id, Some(project.id), 0, format!("任务 {expected}"), todo);
        store.insert_issue(&mut issue).unwrap();
        assert_eq!(issue.number, expected);
        assert_eq!(project.issue_key(issue.number), format!("TEAM-{expected}"));
    }

    // 没有项目的任务走 workspace 维度编号，与项目内编号互不影响
    let mut free = Issue::new(ws.id, None, 0, "无项目任务", todo);
    store.insert_issue(&mut free).unwrap();
    assert_eq!(free.number, 1);
}

#[test]
fn issue_short_id_survives_database_round_trip() {
    let store = Store::open_in_memory().unwrap();
    let (ws, states) = seed(&store);
    let mut issue = Issue::new(ws.id, None, 0, "往返测试", states[1].id);
    store.insert_issue(&mut issue).unwrap();

    let loaded = store.get_issue(issue.id).unwrap().unwrap();
    // 短 ID 写库再读回必须还是同一个，不能变成随机新 ID
    assert_eq!(loaded.id, issue.id);
    assert_eq!(loaded.id.to_string(), issue.id.to_string());
    assert_eq!(loaded.state_id, issue.state_id);
}

#[test]
fn issue_labels_and_relations() {
    let store = Store::open_in_memory().unwrap();
    let (ws, states) = seed(&store);
    let label = Label::new(ws.id, "bug", "#e5484d");
    store.insert_label(&label).unwrap();

    let mut a = Issue::new(ws.id, None, 0, "A", states[1].id);
    let mut b = Issue::new(ws.id, None, 0, "B", states[1].id);
    store.insert_issue(&mut a).unwrap();
    store.insert_issue(&mut b).unwrap();

    store.add_issue_label(a.id, label.id).unwrap();
    assert_eq!(store.list_issue_labels(a.id).unwrap(), vec![label.id]);

    store
        .add_relation(a.id, b.id, teamai_core::issue::RelationKind::Blocks)
        .unwrap();
    // 双向：a 阻塞 b，b 被 a 阻塞
    assert_eq!(
        store.list_relations(a.id).unwrap().len(),
        1
    );
    assert_eq!(store.blockers_of(b.id).unwrap(), vec![a.id]);

    store
        .remove_relation(a.id, b.id, teamai_core::issue::RelationKind::Blocks)
        .unwrap();
    assert!(store.list_relations(a.id).unwrap().is_empty());
    assert!(store.blockers_of(b.id).unwrap().is_empty());
}

#[test]
fn issue_filter_by_state_and_search() {
    let store = Store::open_in_memory().unwrap();
    let (ws, states) = seed(&store);

    let mut a = Issue::new(ws.id, None, 0, "修复登录崩溃", states[1].id);
    a.priority = IssuePriority::High;
    store.insert_issue(&mut a).unwrap();
    let mut b = Issue::new(ws.id, None, 0, "写文档", states[2].id);
    store.insert_issue(&mut b).unwrap();
    let mut c = Issue::new(ws.id, None, 0, "已完成的登录优化", states[4].id);
    store.insert_issue(&mut c).unwrap();

    let by_state = store
        .list_issues(
            ws.id,
            &IssueFilter {
                state_ids: vec![states[1].id],
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(by_state.len(), 1);
    assert_eq!(by_state[0].id, a.id);
    assert_eq!(by_state[0].priority, IssuePriority::High);

    let by_search = store
        .list_issues(
            ws.id,
            &IssueFilter {
                search: Some("登录".into()),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(by_search.len(), 2);

    let open_only = store
        .list_issues(
            ws.id,
            &IssueFilter {
                open_only: true,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(open_only.len(), 2);
    assert_eq!(store.count_issues(ws.id, &IssueFilter::default()).unwrap(), 3);
}

#[test]
fn comments_and_activities() {
    let store = Store::open_in_memory().unwrap();
    let (ws, states) = seed(&store);
    let author = Member::human(ws.id, "alice", None, Role::Member);
    store.insert_member(&author).unwrap();

    let mut issue = Issue::new(ws.id, None, 0, "讨论", states[1].id);
    store.insert_issue(&mut issue).unwrap();

    let comment = Comment::new(issue.id, Some(author.id), "@alice 看看");
    store.insert_comment(&comment).unwrap();
    let comments = store.list_comments(issue.id, 10).unwrap();
    assert_eq!(comments.len(), 1);
    assert_eq!(comments[0].author, Some(author.id));

    let act = Activity::new(
        issue.id,
        Some(author.id),
        ActivityKind::StateChanged {
            from: states[1].id,
            to: states[2].id,
        },
    );
    store.insert_activity(&act).unwrap();
    let acts = store.list_activities(issue.id, 10).unwrap();
    assert_eq!(acts.len(), 1);
    assert_eq!(acts[0].kind.summary(|_| "x".into()), "状态 x → x");
}

#[test]
fn events_are_persisted_and_broadcast() {
    let store = Store::open_in_memory().unwrap();
    let (ws, states) = seed(&store);
    let mut rx = store.subscribe();

    let mut issue = Issue::new(ws.id, None, 0, "事件", states[1].id);
    store.insert_issue(&mut issue).unwrap();

    let published = store
        .publish(
            DomainEvent::new(
                ws.id,
                EventKind::IssueCreated {
                    issue: issue.id,
                    title: "事件".into(),
                },
            )
            .with_issue(issue.id),
        )
        .unwrap();
    assert!(published.seq > 0);

    // 广播到订阅者
    let got = rx.try_recv().unwrap();
    assert_eq!(got.seq, published.seq);
    assert_eq!(got.issue_id, Some(issue.id));

    // 落盘可查
    let recent = store.recent_events(ws.id, 10).unwrap();
    assert_eq!(recent.len(), 1);
    assert_eq!(recent[0].seq, published.seq);
    let by_issue = store.events_for_issue(issue.id, 10).unwrap();
    assert_eq!(by_issue.len(), 1);
}

#[test]
fn deleting_workspace_cascades() {
    let store = Store::open_in_memory().unwrap();
    let (ws, states) = seed(&store);
    let agent = Agent::new(ws.id, "小码", "mcode");
    store.insert_agent(&agent).unwrap();
    let mut issue = Issue::new(ws.id, None, 0, "会被级联删掉", states[1].id);
    store.insert_issue(&mut issue).unwrap();
    let run = Run::new(ws.id, issue.id, agent.id);
    store.insert_run(&run).unwrap();

    assert!(store.delete_workspace(ws.id).unwrap());
    assert!(store.get_workspace(ws.id).unwrap().is_none());
    assert!(store.list_states(ws.id).unwrap().is_empty());
    assert!(store.list_agents(ws.id).unwrap().is_empty());
    assert!(store.get_issue(issue.id).unwrap().is_none());
    assert!(store.get_run(run.id).unwrap().is_none());
}

#[test]
fn state_with_issues_cannot_be_deleted() {
    let store = Store::open_in_memory().unwrap();
    let (ws, states) = seed(&store);
    let mut issue = Issue::new(ws.id, None, 0, "占位", states[1].id);
    store.insert_issue(&mut issue).unwrap();

    assert!(!store.delete_state(states[1].id).unwrap());
    // 空列可以删
    let empty = teamai_core::workflow::WorkflowState::new(
        ws.id,
        "额外列",
        StateCategory::Todo,
        99,
    );
    store.insert_state(&empty).unwrap();
    assert!(store.delete_state(empty.id).unwrap());
}

#[test]
fn run_logs_get_monotonic_seq() {
    let store = Store::open_in_memory().unwrap();
    let (ws, states) = seed(&store);
    let agent = Agent::new(ws.id, "小码", "mcode");
    store.insert_agent(&agent).unwrap();
    let mut issue = Issue::new(ws.id, None, 0, "跑一下", states[2].id);
    store.insert_issue(&mut issue).unwrap();
    let mut run = Run::new(ws.id, issue.id, agent.id);
    store.insert_run(&run).unwrap();

    for i in 1..=3 {
        let seq = store
            .append_log(
                run.id,
                RunLogKind::Text,
                &serde_json::json!({ "text": format!("第 {i} 段") }),
            )
            .unwrap();
        assert_eq!(seq, i);
    }

    let logs = store.list_logs(run.id, 0, 100).unwrap();
    assert_eq!(logs.len(), 3);
    assert_eq!(logs[0].text(), Some("第 1 段"));
    // 增量读
    let tail = store.list_logs(run.id, 2, 100).unwrap();
    assert_eq!(tail.len(), 1);

    run.transition(RunStatus::Running);
    run.usage = Usage {
        input_tokens: 100,
        output_tokens: 5,
        ..Default::default()
    };
    store.update_run(&run).unwrap();
    let loaded = store.get_run(run.id).unwrap().unwrap();
    assert_eq!(loaded.status, RunStatus::Running);
    assert_eq!(loaded.usage.total_tokens(), 105);
    assert_eq!(store.active_run_count(agent.id).unwrap(), 1);
}

#[test]
fn orphan_runs_are_failed_on_restart() {
    let store = Store::open_in_memory().unwrap();
    let (ws, states) = seed(&store);
    let agent = Agent::new(ws.id, "小码", "mcode");
    store.insert_agent(&agent).unwrap();
    let mut issue = Issue::new(ws.id, None, 0, "半路重启", states[2].id);
    store.insert_issue(&mut issue).unwrap();
    let mut run = Run::new(ws.id, issue.id, agent.id);
    run.transition(RunStatus::Running);
    store.insert_run(&run).unwrap();

    assert_eq!(store.fail_orphan_runs("进程重启").unwrap(), 1);
    let loaded = store.get_run(run.id).unwrap().unwrap();
    assert_eq!(loaded.status, RunStatus::Failed);
    assert_eq!(loaded.error.as_deref(), Some("进程重启"));
}

#[test]
fn reviews_track_latest_verdict() {
    let store = Store::open_in_memory().unwrap();
    let (ws, states) = seed(&store);
    let reviewer = Member::human(ws.id, "bob", None, Role::Admin);
    store.insert_member(&reviewer).unwrap();
    let mut issue = Issue::new(ws.id, None, 0, "等评审", states[3].id);
    store.insert_issue(&mut issue).unwrap();

    let first = Review::new(
        issue.id,
        None,
        Some(reviewer.id),
        ReviewVerdict::ChangesRequested,
        "再改改",
    );
    store.insert_review(&first).unwrap();
    let second = Review::new(
        issue.id,
        None,
        Some(reviewer.id),
        ReviewVerdict::Approved,
        "好了",
    );
    store.insert_review(&second).unwrap();

    assert_eq!(store.list_reviews(issue.id).unwrap().len(), 2);
    assert_eq!(
        store.latest_review(issue.id).unwrap().unwrap().verdict,
        ReviewVerdict::Approved
    );
}

#[test]
fn inbox_unread_counting() {
    let store = Store::open_in_memory().unwrap();
    let (ws, _) = seed(&store);
    let me = Member::human(ws.id, "me", None, Role::Owner);
    store.insert_member(&me).unwrap();

    let item = InboxItem::new(ws.id, me.id, InboxKind::Assigned, "新任务");
    store.insert_inbox(&item).unwrap();
    assert_eq!(store.unread_count(me.id).unwrap(), 1);

    store.mark_inbox_read(item.id).unwrap();
    assert_eq!(store.unread_count(me.id).unwrap(), 0);
    assert_eq!(store.list_inbox(me.id, false, 10).unwrap().len(), 1);
    assert!(store.list_inbox(me.id, true, 10).unwrap().is_empty());
}

#[test]
fn autopilot_due_and_fires() {
    let store = Store::open_in_memory().unwrap();
    let (ws, _) = seed(&store);
    let mut auto = Autopilot::new(ws.id, "每日巡检", "看看有没有坏构建");
    auto.trigger = TriggerKind::Cron;
    auto.cron_expr = Some("0 9 * * *".into());
    auto.next_run_at = Some(1_000);
    store.insert_autopilot(&auto).unwrap();

    assert!(store.due_autopilots(999).unwrap().is_empty());
    assert_eq!(store.due_autopilots(1_000).unwrap().len(), 1);

    store
        .record_autopilot_fire(&teamai_core::automation::AutopilotFire {
            autopilot_id: auto.id,
            issue_id: None,
            at: 1_000,
            ok: true,
            detail: None,
        })
        .unwrap();
    assert_eq!(store.list_autopilot_fires(auto.id, 10).unwrap().len(), 1);
}

#[test]
fn org_side_tables() {
    let store = Store::open_in_memory().unwrap();
    let (ws, _) = seed(&store);

    let agent = Agent::new(ws.id, "小码", "mcode");
    store.insert_agent(&agent).unwrap();
    let agent_member = Member::agent(ws.id, agent.id, "小码");
    store.insert_member(&agent_member).unwrap();
    // agent_id 唯一
    assert!(store.insert_member(&Member::agent(ws.id, agent.id, "重复")).is_err());
    assert_eq!(
        store.member_for_agent(agent.id).unwrap().unwrap().id,
        agent_member.id
    );

    let squad = Squad::new(ws.id, "前端组");
    store.insert_squad(&squad).unwrap();
    store.add_squad_member(squad.id, agent_member.id).unwrap();
    assert_eq!(store.list_squad_members(squad.id).unwrap(), vec![agent_member.id]);
    assert_eq!(store.squads_of_member(agent_member.id).unwrap(), vec![squad.id]);

    let skill = Skill::new(ws.id, "评审清单", "1. 看测试");
    store.insert_skill(&skill).unwrap();
    assert_eq!(store.list_skills(ws.id).unwrap()[0].body, "1. 看测试");

    let project = Project::new(ws.id, "文档项目", "doc");
    store.insert_project(&project).unwrap();
    let doc = ProjectDoc::new(project.id, "架构", "分层说明");
    store.insert_project_doc(&doc).unwrap();
    assert_eq!(store.list_project_docs(doc.project_id).unwrap().len(), 1);

    let mut channel = Channel::new(ws.id, ChannelKind::Feishu, "研发群");
    channel.room = Some("oc_xxx".into());
    store.insert_channel(&channel).unwrap();
    assert_eq!(store.list_channels(ws.id).unwrap()[0].kind, ChannelKind::Feishu);

    let mut thread = ChatThread::new(ws.id, "讨论群");
    thread.participants = vec![agent_member.id];
    store.insert_thread(&thread).unwrap();
    store
        .insert_chat_message(&ChatMessage::new(thread.id, Some(agent_member.id), "在"))
        .unwrap();
    assert_eq!(store.list_chat_messages(thread.id, 10).unwrap().len(), 1);
    assert_eq!(store.list_threads(ws.id).unwrap()[0].participants.len(), 1);
}

#[test]
fn runtime_detection_prunes_stale_apps() {
    let store = Store::open_in_memory().unwrap();
    let (ws, _) = seed(&store);
    let rt = store.ensure_local_runtime(ws.id).unwrap();
    // 幂等：第二次拿到同一个
    assert_eq!(store.ensure_local_runtime(ws.id).unwrap().id, rt.id);

    for provider in ["mcode", "codex-acp"] {
        store
            .upsert_runtime_app(&teamai_core::agent::RuntimeApp {
                runtime_id: rt.id,
                provider: provider.into(),
                version: "1.0".into(),
                path: None,
                detected_at: 1,
            })
            .unwrap();
    }
    assert_eq!(store.list_runtime_apps(rt.id).unwrap().len(), 2);

    store.prune_runtime_apps(rt.id, &["mcode".into()]).unwrap();
    let left = store.list_runtime_apps(rt.id).unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].provider, "mcode");
}

#[test]
fn workspace_usage_aggregates_runs() {
    let store = Store::open_in_memory().unwrap();
    let (ws, states) = seed(&store);
    let agent = Agent::new(ws.id, "小码", "mcode");
    store.insert_agent(&agent).unwrap();
    let mut issue = Issue::new(ws.id, None, 0, "用量", states[2].id);
    store.insert_issue(&mut issue).unwrap();

    for tokens in [100, 250] {
        let mut run = Run::new(ws.id, issue.id, agent.id);
        run.usage = Usage {
            input_tokens: tokens,
            output_tokens: 0,
            ..Default::default()
        };
        store.insert_run(&run).unwrap();
    }
    assert_eq!(store.workspace_usage(ws.id).unwrap().input_tokens, 350);
}

#[test]
fn duplicate_project_key_is_rejected() {
    let store = Store::open_in_memory().unwrap();
    let (ws, _) = seed(&store);
    store
        .insert_project(&Project::new(ws.id, "A", "team"))
        .unwrap();
    assert!(store.insert_project(&Project::new(ws.id, "B", "team")).is_err());
}

#[test]
fn member_id_and_agent_id_are_distinct_types() {
    // 编译期保证：MemberId 不能当 AgentId 用
    let ws = WorkspaceId::new();
    let m = Member::human(ws, "x", None, Role::Owner);
    let a = Agent::new(ws, "y", "mcode");
    assert_ne!(m.id.to_string(), a.id.to_string());
    assert!(m.id.to_string().starts_with("mbr_"));
    assert!(a.id.to_string().starts_with("agt_"));
}

#[test]
fn issue_views_round_trip_revision_and_project_cascade() {
    let store = Store::open_in_memory().unwrap();
    let (ws, _states) = seed(&store);
    let owner = Member::human(ws.id, "owner", None, Role::Owner);
    let other = Member::human(ws.id, "other", None, Role::Member);
    store.insert_member(&owner).unwrap();
    store.insert_member(&other).unwrap();
    let project = Project::new(ws.id, "巡检项目", "VIEW");
    store.insert_project(&project).unwrap();

    let mut shared = IssueView::new(
        ws.id,
        owner.id,
        "项目视图",
        IssueViewScopeType::Project,
        Some(project.id),
    );
    shared.scope_variant = Some(IssueViewScopeVariant::Agents);
    shared.visibility = IssueViewVisibility::Workspace;
    shared.query = serde_json::json!({"overdue": true});
    shared.display = serde_json::json!({"viewMode": "gantt"});
    store.insert_issue_view(&shared).unwrap();
    let loaded = store.get_issue_view(shared.id).unwrap().unwrap();
    assert_eq!(loaded.scope_type, IssueViewScopeType::Project);
    assert_eq!(loaded.scope_id, Some(project.id));
    assert_eq!(loaded.scope_variant, Some(IssueViewScopeVariant::Agents));
    assert_eq!(loaded.visibility, IssueViewVisibility::Workspace);
    assert_eq!(loaded.query["overdue"], true);
    assert_eq!(loaded.display["viewMode"], "gantt");

    let mut private = IssueView::new(
        ws.id,
        owner.id,
        "私有视图",
        IssueViewScopeType::Workspace,
        None,
    );
    private.visibility = IssueViewVisibility::Private;
    store.insert_issue_view(&private).unwrap();

    assert_eq!(store.count_issue_views_by_owner(ws.id, owner.id).unwrap(), 2);
    assert_eq!(
        store.list_issue_views_for_user(ws.id, other.id).unwrap().len(),
        1
    );
    assert_eq!(store.list_issue_views(ws.id).unwrap().len(), 2);

    let mut updated = shared.clone();
    updated.name = "改名后的项目视图".into();
    updated.revision = 2;
    updated.updated_at += 1;
    assert!(store.update_issue_view(&updated, 1).unwrap());
    assert_eq!(store.get_issue_view(shared.id).unwrap().unwrap().revision, 2);
    assert!(!store.update_issue_view(&updated, 1).unwrap());

    assert!(store.delete_issue_view(private.id).unwrap());
    assert!(!store.delete_issue_view(private.id).unwrap());
    assert!(store.delete_project(project.id).unwrap());
    assert!(store.get_issue_view(shared.id).unwrap().is_none());
}

#[test]
fn issue_stage_round_trips_and_blocks_higher_stages() {
    let store = Store::open_in_memory().unwrap();
    let (ws, states) = seed(&store);
    let todo = states[1].id;
    let done = states
        .iter()
        .find(|s| s.category == StateCategory::Done)
        .unwrap()
        .id;

    let mut parent = Issue::new(ws.id, None, 0, "父任务", todo);
    store.insert_issue(&mut parent).unwrap();
    let mut stage1 = Issue::new(ws.id, None, 0, "阶段一", todo);
    stage1.parent = Some(parent.id);
    stage1.stage = Some(1);
    let mut stage2 = Issue::new(ws.id, None, 0, "阶段二", todo);
    stage2.parent = Some(parent.id);
    stage2.stage = Some(2);
    let mut loose = Issue::new(ws.id, None, 0, "未分阶段", todo);
    loose.parent = Some(parent.id);
    for issue in [&mut stage1, &mut stage2, &mut loose] {
        store.insert_issue(issue).unwrap();
    }
    let mut top = Issue::new(ws.id, None, 0, "顶层任务", todo);
    top.stage = Some(2);
    store.insert_issue(&mut top).unwrap();

    assert_eq!(store.get_issue(stage2.id).unwrap().unwrap().stage, Some(2));
    // 同一父任务下按阶段升序，未分阶段排最后。
    let children: Vec<IssueId> = store
        .list_child_issues(parent.id)
        .unwrap()
        .into_iter()
        .map(|issue| issue.id)
        .collect();
    assert_eq!(children, vec![stage1.id, stage2.id, loose.id]);

    let blocked = store
        .list_issues(
            ws.id,
            &IssueFilter {
                blocked: true,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(
        blocked.iter().map(|issue| issue.id).collect::<Vec<_>>(),
        vec![stage2.id],
        "只有低阶段未完成的更高阶段子任务被隐式阻塞，顶层阶段值惰性"
    );

    stage1.state_id = done;
    store.update_issue(&stage1).unwrap();
    let blocked = store
        .list_issues(
            ws.id,
            &IssueFilter {
                blocked: true,
                ..Default::default()
            },
        )
        .unwrap();
    assert!(blocked.is_empty());

    stage2.stage = None;
    store.update_issue(&stage2).unwrap();
    assert_eq!(store.get_issue(stage2.id).unwrap().unwrap().stage, None);
}
