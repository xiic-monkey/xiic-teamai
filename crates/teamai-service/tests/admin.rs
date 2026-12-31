//! 管理类写操作（项目 / 智能体 / 小队 / 技能 / 标签 / Autopilot）的端到端验证。
//!
//! 桌面端的设置页靠这些接口增删改配置，CLI 也共用同一套语义，
//! 所以这里把边界都钉住：改完要落库、停用要生效、删掉要真的少一个。

use std::sync::Arc;
use std::time::Duration;
use serde_json::json;
use teamai_core::agent::{Agent, AgentStatus};
use teamai_core::automation::{Autopilot, TriggerKind};
use teamai_core::ids::{MemberId, SquadId};
use teamai_core::org::{Skill, Squad};
use teamai_core::project::{Project, ProjectDoc};
use teamai_service::{NewIssue, ServiceError, Team, TeamConfig};

fn fixture(name: &str) -> Arc<Team> {
    let dir = std::env::temp_dir().join(format!(
        "teamai-admin-{name}-{}-{}",
        std::process::id(),
        teamai_core::time::now_ms()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    Team::bootstrap(
        dir.join("t.db"),
        TeamConfig {
            repo: dir.clone(),
            worktree_root: dir.join("worktrees"),
            retry_base_backoff: Duration::from_secs(60),
            ..Default::default()
        },
    )
    .unwrap()
}

#[test]
fn 任务标签可挂载移除且校验归属() {
    let team = fixture("issue_labels");
    let label = team.create_label("紧急", "#f00").unwrap();
    let issue = team.create_issue(NewIssue::new("带标签")).unwrap();

    let updated = team.add_label(issue.id, label.id).unwrap();
    assert_eq!(updated.labels, vec![label.id]);
    assert_eq!(team.issue(issue.id).unwrap().labels, vec![label.id]);
    let updated = team.remove_label(issue.id, label.id).unwrap();
    assert!(updated.labels.is_empty());
    assert!(team.add_label(issue.id, teamai_core::ids::LabelId::new()).is_err());
    assert!(team.remove_label(issue.id, teamai_core::ids::LabelId::new()).is_err());
}

// ---------------------------------------------------------------- 智能体

#[test]
fn 智能体改名改并发会落库() {
    let team = fixture("agent-update");
    let agent = team
        .create_agent(Agent::new(team.workspace().id, "小码", "mcode"))
        .unwrap();

    let mut edited = agent.clone();
    edited.name = "小码改名".into();
    edited.max_concurrency = 3;
    edited.model = Some("some-model".into());
    edited.thinking_level = Some(" high ".into());
    edited.mcp_config = Some(json!({
        "mcpServers": {
            "local": {"command": "echo", "args": ["hi"]}
        }
    }));
    team.update_agent(edited).unwrap();

    let after = team
        .agents()
        .unwrap()
        .into_iter()
        .find(|a| a.id == agent.id)
        .unwrap();
    assert_eq!(after.name, "小码改名");
    assert_eq!(after.max_concurrency, 3);
    assert_eq!(after.model.as_deref(), Some("some-model"));
    assert_eq!(after.thinking_level.as_deref(), Some("high"));
    assert_eq!(
        after.mcp_config.as_ref().unwrap()["mcpServers"]["local"]["command"],
        "echo"
    );
}

#[test]
fn 智能体非法mcp配置会被拒绝() {
    let team = fixture("agent-mcp-invalid");
    let mut invalid = Agent::new(team.workspace().id, "坏配置", "mcode");
    invalid.mcp_config = Some(json!({
        "mcpServers": {"x": {"transport": "stdio"}}
    }));
    let err = team.create_agent(invalid).unwrap_err().to_string();
    assert!(err.contains("缺少 command"), "{err}");

    let mut valid = Agent::new(team.workspace().id, "好配置", "mcode");
    valid.mcp_config = Some(json!({
        "mcpServers": {"local": {"command": "echo"}}
    }));
    let saved = team.create_agent(valid).unwrap();
    let mut bad_update = saved.clone();
    bad_update.mcp_config = Some(json!({"mcpServers": []}));
    let err = team.update_agent(bad_update).unwrap_err().to_string();
    assert!(err.contains("必须是对象"), "{err}");

    let mut cleared = saved;
    cleared.mcp_config = None;
    team.update_agent(cleared).unwrap();
    let after = team
        .agents()
        .unwrap()
        .into_iter()
        .find(|a| a.name == "好配置")
        .unwrap();
    assert!(after.mcp_config.is_none());
}

#[test]
fn 智能体停用启用会改状态() {
    let team = fixture("agent-status");
    let agent = team
        .create_agent(Agent::new(team.workspace().id, "小码", "mcode"))
        .unwrap();

    let disabled = team.set_agent_status(agent.id, AgentStatus::Disabled).unwrap();
    assert_eq!(disabled.status, AgentStatus::Disabled);

    let enabled = team.set_agent_status(agent.id, AgentStatus::Idle).unwrap();
    assert_eq!(enabled.status, AgentStatus::Idle);
}

#[test]
fn 删智能体会连带删掉它的成员() {
    let team = fixture("agent-delete");
    let agent = team
        .create_agent(Agent::new(team.workspace().id, "小码", "mcode"))
        .unwrap();

    team.delete_agent(agent.id).unwrap();

    assert!(team.agents().unwrap().iter().all(|a| a.id != agent.id));
    // 成员也不能留个空壳，否则侧边栏会显示一个没有主人的名字
    assert!(
        team.members()
            .unwrap()
            .iter()
            .all(|m| m.agent_id != Some(agent.id))
    );
}

// ---------------------------------------------------------------- 项目

#[test]
fn 项目短码会被大写且不能重名() {
    let team = fixture("project-key");
    let project = team
        .create_project(Project::new(team.workspace().id, "项目一", "team"))
        .unwrap();
    assert_eq!(project.key, "TEAM");

    let dup = team.create_project(Project::new(team.workspace().id, "项目二", "team"));
    assert!(dup.is_err(), "短码重复应当被拒绝");
}

#[test]
fn 改项目保留编号不变() {
    let team = fixture("project-update");
    let project = team
        .create_project(Project::new(team.workspace().id, "项目一", "team"))
        .unwrap();

    let mut edited = project.clone();
    edited.name = "项目一改".into();
    team.update_project(edited).unwrap();

    let after = team.project(project.id).unwrap();
    assert_eq!(after.name, "项目一改");
    assert_eq!(after.key, project.key);
}

// ---------------------------------------------------------------- 技能

#[test]
fn 技能停用后不进提示词() {
    let team = fixture("skill-toggle");
    let skill = team
        .create_skill(Skill::new(team.workspace().id, "写码", "只用 Rust"))
        .unwrap();

    // 默认启用，提示词里应该有
    let rendered = team.render_skills().unwrap();
    assert!(rendered.iter().any(|s| s.name.contains("写码")));
    assert!(rendered.iter().any(|s| s.body.contains("只用 Rust")));

    team.set_skill_enabled(skill.id, false).unwrap();
    let after = team.render_skills().unwrap();
    assert!(!after.iter().any(|s| s.name.contains("写码")));
}

#[test]
fn 技能正文不能为空() {
    let team = fixture("skill-empty");
    let skill = Skill::new(team.workspace().id, "空的", "   ");
    assert!(team.create_skill(skill).is_err());
}

// ---------------------------------------------------------------- 小队

#[test]
fn 小队成员能加能删() {
    let team = fixture("squad-members");
    let squad = team
        .create_squad(Squad::new(team.workspace().id, "后端组"))
        .unwrap();
    let me = team.me().id;

    team.add_squad_member(squad.id, me).unwrap();
    assert_eq!(
        team.store().list_squad_members(squad.id).unwrap().len(),
        1,
        "加完应有一个人"
    );

    team.remove_squad_member(squad.id, me).unwrap();
    assert!(
        team.store().list_squad_members(squad.id).unwrap().is_empty(),
        "移完应为空"
    );
}

#[test]
fn 小队能读能改描述与队长() {
    let team = fixture("squad-read");
    let agent = team
        .create_agent(Agent::new(team.workspace().id, "小码", "mcode"))
        .unwrap();
    let leader = team
        .members()
        .unwrap()
        .into_iter()
        .find(|m| m.agent_id == Some(agent.id))
        .unwrap()
        .id;
    let mut squad = Squad::new(team.workspace().id, "后端组");
    squad.description = "管服务端".into();
    squad.leader_id = Some(leader);
    let squad = team.create_squad(squad).unwrap();
    team.add_squad_member(squad.id, leader).unwrap();
    team.add_squad_member(squad.id, team.me().id).unwrap();

    let got = team.squad(squad.id).unwrap();
    assert_eq!(got.description, "管服务端");
    assert_eq!(got.leader_id, Some(leader));
    assert_eq!(team.squad_members(squad.id).unwrap().len(), 2);

    let mut edited = got;
    edited.description = "改过了".into();
    edited.leader_id = None;
    team.update_squad(edited).unwrap();
    let after = team.squad(squad.id).unwrap();
    assert_eq!(after.description, "改过了");
    assert!(after.leader_id.is_none());
}

#[test]
fn 挂小队的任务默认归队长() {
    let team = fixture("squad-assign");
    let agent = team
        .create_agent(Agent::new(team.workspace().id, "小码", "mcode"))
        .unwrap();
    let leader = team
        .members()
        .unwrap()
        .into_iter()
        .find(|m| m.agent_id == Some(agent.id))
        .unwrap()
        .id;
    let mut squad = Squad::new(team.workspace().id, "后端组");
    squad.leader_id = Some(leader);
    let squad = team.create_squad(squad).unwrap();
    let bare = team
        .create_squad(Squad::new(team.workspace().id, "无队长"))
        .unwrap();
    let me = team.me().id;

    // 只挂小队 → 负责人默认是队长
    let a = team
        .create_issue(NewIssue::new("小队任务").squad(squad.id))
        .unwrap();
    assert_eq!(a.assignee, Some(leader));
    assert_eq!(a.squad_id, Some(squad.id));

    // 明确指派了人 → 保留原负责人
    let b = team
        .create_issue(NewIssue::new("明确指派").squad(squad.id).assignee(me))
        .unwrap();
    assert_eq!(b.assignee, Some(me));

    // 没队长的任务不硬塞负责人
    let c = team
        .create_issue(NewIssue::new("无队长任务").squad(bare.id))
        .unwrap();
    assert!(c.assignee.is_none());

    // 已有任务交给小队：没负责人就归队长，已有负责人不动
    let d = team.create_issue(NewIssue::new("后挂小队")).unwrap();
    let d = team.assign_squad(d.id, Some(squad.id)).unwrap();
    assert_eq!(d.squad_id, Some(squad.id));
    assert_eq!(d.assignee, Some(leader));
    let e = team
        .create_issue(NewIssue::new("已有负责人").assignee(me))
        .unwrap();
    let e = team.assign_squad(e.id, Some(squad.id)).unwrap();
    assert_eq!(e.assignee, Some(me));
    let d = team.assign_squad(d.id, None).unwrap();
    assert!(d.squad_id.is_none());
}

#[test]
fn 小队上下文包含成员与队长() {
    let team = fixture("squad-context");
    let agent = team
        .create_agent(Agent::new(team.workspace().id, "小码", "mcode"))
        .unwrap();
    let leader = team
        .members()
        .unwrap()
        .into_iter()
        .find(|m| m.agent_id == Some(agent.id))
        .unwrap()
        .id;
    let mut squad = Squad::new(team.workspace().id, "后端组");
    squad.description = "管服务端".into();
    squad.leader_id = Some(leader);
    let squad = team.create_squad(squad).unwrap();
    team.add_squad_member(squad.id, leader).unwrap();
    team.add_squad_member(squad.id, team.me().id).unwrap();
    let issue = team
        .create_issue(NewIssue::new("带小队上下文").squad(squad.id))
        .unwrap();

    let ctx = team.squad_context(&issue).expect("挂了小队应有上下文");
    assert!(ctx.contains("你属于小队「后端组」"), "{ctx}");
    assert!(ctx.contains("小队说明：管服务端"), "{ctx}");
    assert!(ctx.contains("队长：小码"), "{ctx}");
    assert!(ctx.contains("小码（智能体）"), "{ctx}");

    let plain = team.create_issue(NewIssue::new("没挂小队")).unwrap();
    assert!(team.squad_context(&plain).is_none());
}

// ---------------------------------------------------------------- 标签

#[test]
fn 标签能改名也能删() {
    let team = fixture("label-crud");
    let label = team.create_label("待评审", "#ff0000").unwrap();

    let mut edited = label.clone();
    edited.name = "要评审".into();
    team.update_label(edited).unwrap();
    assert_eq!(team.labels().unwrap()[0].name, "要评审");

    team.delete_label(label.id).unwrap();
    assert!(team.labels().unwrap().is_empty());
}

// ---------------------------------------------------------------- Autopilot

#[test]
fn autopilot_cron不对会被拒绝() {
    let team = fixture("autopilot-cron");
    let mut auto = Autopilot::new(team.workspace().id, "巡检", "看看有没有失败");
    auto.trigger = TriggerKind::Cron;
    auto.cron_expr = Some("不是 cron".into());
    assert!(team.create_autopilot(auto).is_err());
}

#[test]
fn autopilot停用后不再触发() {
    let team = fixture("autopilot-disable");
    let mut auto = Autopilot::new(team.workspace().id, "巡检", "看看有没有失败");
    auto.trigger = TriggerKind::Manual;
    let saved = team.create_autopilot(auto).unwrap();
    assert!(saved.enabled);

    let off = team.set_autopilot_enabled(saved.id, false).unwrap();
    assert!(!off.enabled);
    assert!(team.fire_autopilot(saved.id).is_err(), "停用后触发应当被拒绝");
}

#[test]
fn autopilot挂小队触发后任务归小队与队长() {
    let team = fixture("autopilot-squad");
    let agent = team
        .create_agent(Agent::new(team.workspace().id, "小码", "mcode"))
        .unwrap();
    let leader = team
        .members()
        .unwrap()
        .into_iter()
        .find(|m| m.agent_id == Some(agent.id))
        .unwrap()
        .id;
    let mut squad = Squad::new(team.workspace().id, "巡检组");
    squad.leader_id = Some(leader);
    let squad = team.create_squad(squad).unwrap();

    let mut auto = Autopilot::new(team.workspace().id, "每日巡检", "看看构建");
    auto.squad_id = Some(squad.id);
    let auto = team.create_autopilot(auto).unwrap();
    assert_eq!(auto.squad_id, Some(squad.id));

    let issue_id = team.fire_autopilot(auto.id).unwrap().unwrap();
    let issue = team.issue(issue_id).unwrap();
    assert_eq!(issue.squad_id, Some(squad.id));
    assert_eq!(issue.assignee, Some(leader), "没指定负责人时由队长接活");

    let mut bad = Autopilot::new(team.workspace().id, "坏配置", "随便");
    bad.squad_id = Some(SquadId::new());
    assert!(team.create_autopilot(bad).is_err(), "不存在的小队要拒绝");
}

#[test]
fn 小队校验名字队长与成员() {
    let team = fixture("squad-validate");
    assert!(
        team.create_squad(Squad::new(team.workspace().id, "  "))
            .is_err(),
        "空名字要拒绝"
    );
    let me = team.me().id;
    let mut squad = Squad::new(team.workspace().id, "后端组");
    squad.leader_id = Some(me);
    let squad = team.create_squad(squad).unwrap();
    assert_eq!(
        team.squad_members(squad.id).unwrap(),
        vec![me],
        "队长自动入队"
    );
    assert!(
        team.create_squad(Squad::new(team.workspace().id, "后端组"))
            .is_err(),
        "重名要拒绝"
    );

    let agent = team
        .create_agent(Agent::new(team.workspace().id, "小码", "mcode"))
        .unwrap();
    let agent_member = team
        .members()
        .unwrap()
        .into_iter()
        .find(|m| m.agent_id == Some(agent.id))
        .unwrap()
        .id;
    let mut edited = team.squad(squad.id).unwrap();
    edited.leader_id = Some(agent_member);
    let edited = team.update_squad(edited).unwrap();
    assert_eq!(edited.leader_id, Some(agent_member));
    let members = team.squad_members(squad.id).unwrap();
    assert!(
        members.contains(&agent_member),
        "新队长自动入队：{members:?}"
    );
    assert!(
        !members.contains(&me),
        "旧队长卸任后应退出成员：{members:?}"
    );

    // 移除正好是队长的成员：队长一并清空
    team.remove_squad_member(squad.id, agent_member).unwrap();
    let after = team.squad(squad.id).unwrap();
    assert!(
        after.leader_id.is_none(),
        "移除队长后 leader_id 应清空"
    );
    assert!(team.squad_members(squad.id).unwrap().is_empty());

    let ghost = MemberId::new();
    assert!(team.add_squad_member(squad.id, ghost).is_err());
    assert!(team.add_squad_member(SquadId::new(), me).is_err());
}

#[test]
fn 改挂小队会记活动流() {
    let team = fixture("squad-activity");
    let me = team.me().id;
    let mut squad = Squad::new(team.workspace().id, "后端组");
    squad.leader_id = Some(me);
    let squad = team.create_squad(squad).unwrap();
    let issue = team.create_issue(NewIssue::new("改挂")).unwrap();

    team.assign_squad(issue.id, Some(squad.id)).unwrap();
    team.assign_squad(issue.id, None).unwrap();

    let acts = team.store().list_activities(issue.id, 20).unwrap();
    let mut attached = false;
    let mut detached = false;
    for a in &acts {
        match &a.kind {
            teamai_core::issue::ActivityKind::SquadChanged { squad: Some(s) }
                if *s == squad.id =>
            {
                attached = true;
            }
            teamai_core::issue::ActivityKind::SquadChanged { squad: None } => detached = true,
            _ => {}
        }
    }
    assert!(attached, "应有挂到小队的记录：{:?}", acts.iter().map(|a| &a.kind).collect::<Vec<_>>());
    assert!(detached, "应有移出小队的记录");
}

// ---------------------------------------------------------------- 项目文档

#[test]
fn 项目文档增改删并校验() {
    let team = fixture("project-docs");
    let project = team.projects().unwrap().into_iter().next().unwrap();

    assert!(
        team.create_project_doc(ProjectDoc::new(project.id, "  ", "正文"))
            .is_err(),
        "空标题要拒绝"
    );
    assert!(
        team.create_project_doc(ProjectDoc::new(project.id, "标题", "  "))
            .is_err(),
        "空正文要拒绝"
    );

    let doc = team
        .create_project_doc(ProjectDoc::new(
            project.id,
            "架构说明",
            "前端只读 SQLite，后端写库后广播事件",
        ))
        .unwrap();
    let listed = team.project_docs(project.id).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, doc.id);

    let mut edited = doc.clone();
    edited.title = "架构与约定".into();
    edited.body = "更新后正文".into();
    let edited = team.update_project_doc(edited).unwrap();
    assert_eq!(edited.title, "架构与约定");
    assert_eq!(edited.created_at, doc.created_at, "created_at 不应被改");
    assert!(edited.updated_at >= doc.updated_at);
    assert_eq!(
        team.project_doc(project.id, doc.id).unwrap().body,
        "更新后正文"
    );

    // 文档不属于这个项目时不能删
    let other = team
        .create_project(Project::new(team.workspace().id, "另一个", "OTHER"))
        .unwrap();
    assert!(
        team.delete_project_doc(other.id, doc.id).is_err(),
        "从别的项目删文档必须失败"
    );

    team.delete_project_doc(project.id, doc.id).unwrap();
    assert!(team.project_docs(project.id).unwrap().is_empty());
    assert!(team.project_doc(project.id, doc.id).is_err());
}

#[test]
fn webhook_触发要校验密钥与触发类型() {
    let team = fixture("webhook");

    let mut auto = Autopilot::new(team.workspace().id, "外部通知", "处理一下外部事件");
    auto.trigger = TriggerKind::Webhook;
    let auto = team.create_autopilot(auto).unwrap();
    let secret = auto
        .webhook_secret
        .clone()
        .expect("webhook 触发器应自动生成密钥");
    assert!(secret.len() >= 8);

    let wrong = team.fire_autopilot_webhook(auto.id, "not-the-secret");
    assert!(matches!(wrong, Err(ServiceError::Forbidden(_))), "{wrong:?}");
    assert!(
        team.fire_autopilot_webhook(auto.id, "").is_err(),
        "空密钥必须拒绝"
    );

    let issue_id = team
        .fire_autopilot_webhook(auto.id, &secret)
        .unwrap()
        .expect("触发应创建任务");
    assert!(team.issue(issue_id).unwrap().title.contains(&auto.name));

    // 停用后即使密钥正确也不触发
    team.set_autopilot_enabled(auto.id, false).unwrap();
    assert!(team.fire_autopilot_webhook(auto.id, &secret).is_err());

    // 非 webhook 触发类型不接受 webhook 入口
    let mut manual = Autopilot::new(team.workspace().id, "手动", "手动才触发");
    manual.trigger = TriggerKind::Manual;
    let manual = team.create_autopilot(manual).unwrap();
    assert!(team.fire_autopilot_webhook(manual.id, "whatever").is_err());

    // 显式传入过短密钥应被拒绝
    let mut short = Autopilot::new(team.workspace().id, "短密钥", "不行");
    short.trigger = TriggerKind::Webhook;
    short.webhook_secret = Some("abc".into());
    assert!(team.create_autopilot(short).is_err());
}
