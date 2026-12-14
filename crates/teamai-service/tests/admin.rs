//! 管理类写操作（项目 / 智能体 / 小队 / 技能 / 标签 / Autopilot）的端到端验证。
//!
//! 桌面端的设置页靠这些接口增删改配置，CLI 也共用同一套语义，
//! 所以这里把边界都钉住：改完要落库、停用要生效、删掉要真的少一个。

use std::sync::Arc;
use std::time::Duration;
use teamai_core::agent::{Agent, AgentStatus};
use teamai_core::automation::{Autopilot, TriggerKind};
use teamai_core::org::{Skill, Squad};
use teamai_core::project::Project;
use teamai_service::{Team, TeamConfig};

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
    assert!(rendered.iter().any(|s| s.contains("写码")));

    team.set_skill_enabled(skill.id, false).unwrap();
    let after = team.render_skills().unwrap();
    assert!(!after.iter().any(|s| s.contains("写码")));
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
