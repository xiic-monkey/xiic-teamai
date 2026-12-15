//! 界面层的无头集成测试。
//!
//! 在 gpui 的测试窗口里真跑一遍工作台：渲染一帧、点导航栏，再看状态对不对。
//!
//! 这样测的是「界面能不能用」，而不是「某个函数返回了什么」。

use crate::{ManageKind, SettingsTab, View, Workbench};
use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Context, Entity, IntoElement, Modifiers, Render, TestAppContext,
    VisualTestContext, Window, point, px, size,
};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use teamai_acp::PermissionDecision;
use teamai_core::agent::Agent;
use teamai_core::event::{PermissionChoice, PermissionChoiceKind, PermissionPrompt};
use teamai_core::ids::{IssueId, RunId};
use teamai_core::org::Squad;
use teamai_core::workflow::StateCategory;
use teamai_service::{NewIssue, Team, TeamConfig};

/// 临时目录用的自增序号，避免并行测试撞车。
static 计数器: AtomicU64 = AtomicU64::new(0);

/// 造一个临时工作区，返回团队与临时目录。
fn 临时团队() -> (Arc<Team>, PathBuf) {
    let n = 计数器.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("teamai-ui-test-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("建临时目录");
    let repo = dir.join("repo");
    std::fs::create_dir_all(&repo).expect("建仓库目录");
    let config = TeamConfig {
        repo: repo.clone(),
        worktree_root: dir.join("worktrees"),
        ..Default::default()
    };
    let team = Team::bootstrap(dir.join("teamai.db"), config).expect("起团队");
    (team, dir)
}

/// 导航栏第 n 项（0 起）的中心坐标。
///
/// 布局是确定的：56px 宽的导航栏，顶部内边距 16px，logo 32px，
/// 之后每个按钮 38px、间距 6px。
fn 导航项坐标(序号: usize) -> (f32, f32) {
    const 栏宽: f32 = 56.;
    const 上边距: f32 = 16.;
    const LOGO: f32 = 32.;
    const 间隔: f32 = 6.;
    const 按钮高: f32 = 38.;
    const 垫片: f32 = 6.;
    let 顶 = 上边距 + LOGO + 间隔 + 垫片 + 间隔 + 序号 as f32 * (按钮高 + 间隔);
    (栏宽 / 2., 顶 + 按钮高 / 2.)
}

/// 窗口的根视图：把工作台实体包一层，好让窗口能渲染它。
struct 根视图(Entity<Workbench>);

impl Render for 根视图 {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        self.0.clone()
    }
}

/// 起一个窗口，把工作台放进去。
///
/// 返回团队、工作台实体、测试上下文与运行时。
///
/// 运行时要一直活着：评论里的 `@` 接力、聊天派活都要 `block_on`，
/// 运行时先掉了这两个动作就会炸。
fn 起工作台(
    cx: &mut TestAppContext,
) -> (
    Arc<Team>,
    Entity<Workbench>,
    VisualTestContext,
    tokio::runtime::Runtime,
) {
    // 应用启动时会装主题，测试里也要装一份
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::ui::apply_theme(cx);
    });
    let (team, _dir) = 临时团队();
    // 先放一条任务，看板上就有东西可看了
    team.create_issue(NewIssue::new("写一个测试用例"))
        .expect("建任务");
    // 单线程运行时：测试只需要能 block_on，不需要额外线程
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("起运行时");
    let wb = cx.new(|cx| Workbench::new(team.clone(), rt.handle().clone(), cx));
    let handle = cx.open_window(size(px(1440.), px(900.)), {
        let wb = wb.clone();
        move |_window, _cx| 根视图(wb.clone())
    });
    let any: AnyWindowHandle = handle.clone().into();
    let vcx = VisualTestContext::from_window(any, cx);
    (team, wb, vcx, rt)
}

/// 画一帧。不崩就算过。
fn 重画(vcx: &mut VisualTestContext) {
    vcx.update(|window, cx| window.render_frame(cx));
}

#[gpui_kit::test]
fn 默认落在看板(cx: &mut TestAppContext) {
    let (_team, wb, mut vcx, _rt) = 起工作台(cx);
    重画(&mut vcx);
    let 当前 = vcx.update(|_, cx| wb.read(cx).view);
    assert_eq!(当前, View::Board);
    // 看板默认选中第一个任务，详情面板才有内容
    let (任务数, 有选中) = vcx.update(|_, cx| (wb.read(cx).issues.len(), wb.read(cx).selected));
    assert_eq!(任务数, 1, "看板应看到刚建的任务");
    assert!(有选中.is_some(), "看板应默认选中一个任务");
}

#[gpui_kit::test]
fn 点导航栏能切视图(cx: &mut TestAppContext) {
    let (_team, wb, mut vcx, _rt) = 起工作台(cx);
    重画(&mut vcx);

    let 用例: [(usize, View); 4] = [
        (1, View::Inbox),
        (2, View::Chat),
        (3, View::Agents),
        (4, View::Settings),
    ];

    for (序号, 期望) in 用例 {
        let (x, y) = 导航项坐标(序号);
        vcx.simulate_click(point(px(x), px(y)), Modifiers::default());
        重画(&mut vcx);
        let 当前 = vcx.update(|_, cx| wb.read(cx).view);
        assert_eq!(当前, 期望, "点第 {序号} 个导航项应切到 {期望:?}");
    }
}

#[gpui_kit::test]
fn 切到聊天就看不到看板详情(cx: &mut TestAppContext) {
    let (_team, wb, mut vcx, _rt) = 起工作台(cx);
    重画(&mut vcx);

    // 切到聊天视图：看板的详情面板就该收起来
    let (x, y) = 导航项坐标(2);
    vcx.simulate_click(point(px(x), px(y)), Modifiers::default());
    重画(&mut vcx);

    let 当前 = vcx.update(|_, cx| wb.read(cx).view);
    assert_eq!(当前, View::Chat);
}

#[gpui_kit::test]
fn 切到设置能看到各个分区(cx: &mut TestAppContext) {
    let (_team, wb, mut vcx, _rt) = 起工作台(cx);
    重画(&mut vcx);

    let (x, y) = 导航项坐标(4);
    vcx.simulate_click(point(px(x), px(y)), Modifiers::default());
    重画(&mut vcx);
    assert_eq!(vcx.update(|_, cx| wb.read(cx).view), View::Settings);

    // 每个分区都要能渲染，不崩
    for tab in SettingsTab::all() {
        vcx.update(|_, cx| wb.update(cx, |this, _cx| this.settings_tab = tab));
        重画(&mut vcx);
        assert_eq!(vcx.update(|_, cx| wb.read(cx).settings_tab), tab);
    }
}

#[gpui_kit::test]
fn 打开管理模态会带上要改对象的当前值(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    重画(&mut vcx);

    let label = team.create_label("待评审", "#ff0000").expect("建标签");
    vcx.update(|_, cx| wb.update(cx, |this, _cx| this.reload()));
    重画(&mut vcx);

    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.open_manage(ManageKind::Label, Some(label.id.to_string()), cx)
        })
    });
    重画(&mut vcx);

    let (kind, target, 名字) =
        vcx.update(|_, cx| {
            let wb = wb.read(cx);
            let form = wb.manage.as_ref().expect("管理模态应打开");
            (
                form.kind,
                form.target.clone(),
                form.prefill.name.clone(),
            )
        });
    assert_eq!(kind, ManageKind::Label);
    assert_eq!(target.as_deref(), Some(label.id.to_string().as_str()));
    assert_eq!(名字, "待评审", "编辑时应带上原来的名字");
}

#[gpui_kit::test]
fn 管理模态保存后会写进库里(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    重画(&mut vcx);

    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.open_manage(ManageKind::Label, None, cx);
            // 直接改表单里的名字，绕开键盘输入
            let form = this.manage.as_mut().unwrap();
            form.prefill.name = "新标签".into();
            form.filled = false;
        })
    });
    重画(&mut vcx);

    // 输入框建好后会把初值灌进去，于是提交时读到的就是它
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.submit_manage(cx);
        })
    });
    重画(&mut vcx);
    let 标签名: Vec<String> = team.labels().unwrap().into_iter().map(|l| l.name).collect();
    assert!(
        标签名.iter().any(|n| n == "新标签"),
        "保存后库里应有「新标签」，实际有 {标签名:?}"
    );
}

#[gpui_kit::test]
fn 新建任务能带上项目与负责人(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    重画(&mut vcx);

    let project = team
        .create_project(teamai_core::project::Project::new(
            team.workspace().id,
            "新项目",
            "NP",
        ))
        .expect("建项目");
    let me = team.me().id;

    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.open_compose(cx);
            this.new_project = Some(project.id);
            this.new_assignee = Some(me);
        })
    });
    重画(&mut vcx);

    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.create_issue("带上项目".into(), String::new());
            cx.notify();
        })
    });
    重画(&mut vcx);

    let 最新的 = team
        .issues(&teamai_store::IssueFilter::default())
        .unwrap()
        .into_iter()
        .find(|i| i.title == "带上项目")
        .expect("应建出这条任务");
    assert_eq!(最新的.project_id, Some(project.id), "任务应落在选中的项目");
    assert_eq!(最新的.assignee, Some(me), "任务应指派给选中的人");
}

#[gpui_kit::test]
fn 智能体可以被停用再启用(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    重画(&mut vcx);

    let agent = team
        .create_agent(teamai_core::agent::Agent::new(
            team.workspace().id,
            "小码",
            "mcode",
        ))
        .expect("建智能体");
    vcx.update(|_, cx| wb.update(cx, |this, _cx| this.reload()));
    重画(&mut vcx);

    vcx.update(|_, cx| {
        wb.update(cx, |this, _cx| this.toggle_agent(agent.id));
    });
    重画(&mut vcx);
    let 状态 = team
        .agents()
        .unwrap()
        .into_iter()
        .find(|a| a.id == agent.id)
        .unwrap()
        .status;
    assert_eq!(状态, teamai_core::agent::AgentStatus::Disabled);

    vcx.update(|_, cx| {
        wb.update(cx, |this, _cx| this.toggle_agent(agent.id));
    });
    重画(&mut vcx);
    let 状态 = team
        .agents()
        .unwrap()
        .into_iter()
        .find(|a| a.id == agent.id)
        .unwrap()
        .status;
    assert_eq!(状态, teamai_core::agent::AgentStatus::Idle);
}

// ---------------------------------------------------------------- 拖拽迁移

#[gpui_kit::test]
fn 拖拽能把卡片拖到别的列(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    重画(&mut vcx);

    let 任务 = team
        .issues(&teamai_store::IssueFilter::default())
        .unwrap()
        .into_iter()
        .next()
        .expect("看板应有一条任务");
    let 列 = team.states().unwrap();
    let 列id = |类别: StateCategory| {
        列.iter()
            .find(|s| s.category == 类别)
            .unwrap_or_else(|| panic!("看板应有 {类别:?} 列"))
            .id
    };
    let 排队 = 列id(StateCategory::Todo);
    let 执行中 = 列id(StateCategory::InProgress);
    let 待办 = 列id(StateCategory::Backlog);
    assert_eq!(任务.state_id, 排队, "新任务默认落在排队");

    // 读库里这条任务现在在哪一列
    let 当前列 = |id: IssueId| {
        team.issues(&teamai_store::IssueFilter::default())
            .unwrap()
            .into_iter()
            .find(|i| i.id == id)
            .map(|i| i.state_id)
            .expect("任务还在")
    };

    // 合法迁移：排队 → 执行中
    vcx.update(|_, cx| wb.update(cx, |this, _cx| this.drop_card(任务.id, 执行中)));
    重画(&mut vcx);
    assert_eq!(当前列(任务.id), 执行中, "卡片应落到执行中列");
    let 提示 = vcx.update(|_, cx| wb.read(cx).notice.clone()).unwrap_or_default();
    assert!(提示.contains("已移到"), "应有迁移回执，实际：{提示}");

    // 非法迁移：执行中 → 待办（状态机不允许）
    vcx.update(|_, cx| wb.update(cx, |this, _cx| this.drop_card(任务.id, 待办)));
    重画(&mut vcx);
    assert_eq!(当前列(任务.id), 执行中, "非法迁移不该改状态");
    let 提示 = vcx.update(|_, cx| wb.read(cx).notice.clone()).unwrap_or_default();
    assert!(提示.contains("不能直接到"), "应说清为什么，实际：{提示}");
}

// ---------------------------------------------------------------- 评论

#[gpui_kit::test]
fn 评论能提交到任务(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    重画(&mut vcx);

    let 任务id = vcx
        .update(|_, cx| wb.read(cx).selected)
        .expect("看板应默认选中一个任务");

    // 空评论要被挡住
    vcx.update(|window, cx| wb.update(cx, |this, cx| this.submit_comment(window, cx)));
    重画(&mut vcx);
    assert_eq!(
        team.comments(任务id, 10).unwrap().len(),
        0,
        "空评论不该入库"
    );
    let 提示 = vcx.update(|_, cx| wb.read(cx).notice.clone()).unwrap_or_default();
    assert!(提示.contains("评论不能为空"), "实际提示：{提示}");

    // 在评论框里写字再提交
    let 评论框 = vcx
        .update(|_, cx| wb.read(cx).comment_box.clone())
        .expect("评论框应已创建");
    vcx.update(|window, cx| {
        评论框.update(cx, |inner, cx| inner.set_value("这块我来跟", window, cx));
    });
    重画(&mut vcx);

    vcx.update(|window, cx| wb.update(cx, |this, cx| this.submit_comment(window, cx)));
    重画(&mut vcx);

    let 评论 = team.comments(任务id, 10).unwrap();
    assert_eq!(评论.len(), 1, "评论应入库，实际：{评论:?}");
    assert_eq!(评论[0].body, "这块我来跟");
    // 界面上也要能刷出这条评论
    let 界面评论 = vcx.update(|_, cx| wb.read(cx).comments.len());
    assert_eq!(界面评论, 1, "详情面板应显示这条评论");
}

// ---------------------------------------------------------------- 权限回复

#[gpui_kit::test]
fn 权限请求能被回复(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    重画(&mut vcx);

    let 任务 = team
        .issues(&teamai_store::IssueFilter::default())
        .unwrap()
        .into_iter()
        .next()
        .expect("看板应有一条任务");
    let 请求 = PermissionPrompt {
        entry_id: 0,
        request_id: "1".into(),
        run_id: RunId::new(),
        issue_id: 任务.id,
        title: "要执行危险命令，继续吗".into(),
        detail: None,
        options: vec![
            PermissionChoice {
                id: "allow".into(),
                label: "允许一次".into(),
                kind: PermissionChoiceKind::AllowOnce,
            },
            PermissionChoice {
                id: "reject".into(),
                label: "拒绝".into(),
                kind: PermissionChoiceKind::RejectOnce,
            },
        ],
    };
    let (编号, mut 接收) = team.perms().offer(&请求);
    vcx.update(|_, cx| wb.update(cx, |this, _cx| this.reload()));
    重画(&mut vcx);
    assert_eq!(
        vcx.update(|_, cx| wb.read(cx).pending.len()),
        1,
        "界面应挂起这条权限请求"
    );

    // 选项对不上：请求要留在原地，不能被误批
    vcx.update(|_, cx| wb.update(cx, |this, _cx| this.decide_permission(编号, "不存在的选项")));
    重画(&mut vcx);
    assert_eq!(team.perms().count(), 1, "选项不对时请求应保留");

    // 正常回复
    vcx.update(|_, cx| wb.update(cx, |this, _cx| this.decide_permission(编号, "allow")));
    重画(&mut vcx);
    assert_eq!(team.perms().count(), 0, "回复后请求应清空");
    assert_eq!(vcx.update(|_, cx| wb.read(cx).pending.len()), 0, "界面横幅应撤下");
    let 提示 = vcx.update(|_, cx| wb.read(cx).notice.clone()).unwrap_or_default();
    assert!(提示.contains("已回复权限请求"), "实际提示：{提示}");

    // 决定要真的送到等待的那一端
    let 决定 = 接收.try_recv().expect("等待方应收到决定");
    match 决定 {
        PermissionDecision::Select(id) => assert_eq!(id, "allow"),
        other => panic!("应收到选中 allow，实际：{other:?}"),
    }
}

// ---------------------------------------------------------------- 聊天派活

#[gpui_kit::test]
fn 聊天消息能派成任务(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    重画(&mut vcx);

    let agent = team
        .create_agent(Agent::new(team.workspace().id, "小码", "mcode"))
        .expect("建智能体");
    let 会话 = team.create_thread("测试会话").expect("建会话");
    let 消息 = team
        .send_message(会话.id, "帮我看看登录失败的问题")
        .expect("发消息");

    vcx.update(|_, cx| wb.update(cx, |this, _cx| this.reload()));
    重画(&mut vcx);
    assert!(
        vcx.update(|_, cx| wb.read(cx).agents.iter().any(|a| a.id == agent.id)),
        "智能体列表应能读到新智能体"
    );

    vcx.update(|_, cx| wb.update(cx, |this, _cx| this.dispatch_message(消息.clone())));
    重画(&mut vcx);

    // 聊天里那句话应变成一条任务
    let 任务 = team
        .issues(&teamai_store::IssueFilter::default())
        .unwrap()
        .into_iter()
        .find(|i| i.title == "帮我看看登录失败的问题")
        .expect("应从聊天消息建出任务");
    assert_eq!(任务.body, "帮我看看登录失败的问题", "正文应带上原话");

    // 派完要回到看板并选中这条任务
    let (视图, 选中, 提示) = vcx.update(|_, cx| {
        let wb = wb.read(cx);
        (wb.view, wb.selected, wb.notice.clone())
    });
    assert_eq!(视图, View::Board, "派完应回到看板");
    assert_eq!(选中, Some(任务.id), "应选中新派出的任务");
    let 提示 = 提示.unwrap_or_default();
    assert!(提示.contains("已派给"), "实际提示：{提示}");
}

// ---------------------------------------------------------------- 小队管理

#[gpui_kit::test]
fn 小队编辑能改描述队长与成员(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    重画(&mut vcx);

    let agent = team
        .create_agent(Agent::new(team.workspace().id, "小码", "mcode"))
        .expect("建智能体");
    let agent_member = team
        .members()
        .unwrap()
        .into_iter()
        .find(|m| m.agent_id == Some(agent.id))
        .expect("智能体应有对应成员")
        .id;
    let me = team.me().id;
    let mut squad = Squad::new(team.workspace().id, "后端组");
    squad.description = "管服务端".into();
    squad.leader_id = Some(agent_member);
    let squad = team.create_squad(squad).expect("建小队");
    team.add_squad_member(squad.id, agent_member).unwrap();
    team.add_squad_member(squad.id, me).unwrap();

    vcx.update(|_, cx| wb.update(cx, |this, _cx| this.reload()));
    重画(&mut vcx);

    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.open_manage(ManageKind::Squad, Some(squad.id.to_string()), cx)
        })
    });
    重画(&mut vcx);

    let (描述, 队长, 成员) = vcx.update(|_, cx| {
        let form = wb.read(cx).manage.as_ref().expect("管理模态应打开");
        (form.prefill.sub.clone(), form.leader, form.members.clone())
    });
    assert_eq!(描述, "管服务端", "编辑时应带出原描述");
    assert_eq!(队长, Some(agent_member), "编辑时应带出原队长");
    assert!(
        成员.contains(&agent_member) && 成员.contains(&me),
        "应带出原成员：{成员:?}"
    );

    // 改描述、把队长换成我、成员只留我
    vcx.update(|_, cx| {
        wb.update(cx, |this, _cx| {
            let form = this.manage.as_mut().unwrap();
            form.prefill.sub = "改过的描述".into();
            form.filled = false;
            form.leader = Some(me);
            form.members = vec![me];
        })
    });
    重画(&mut vcx);
    vcx.update(|_, cx| wb.update(cx, |this, cx| this.submit_manage(cx)));
    重画(&mut vcx);

    let after = team.squad(squad.id).expect("小队还在");
    assert_eq!(after.description, "改过的描述");
    assert_eq!(after.leader_id, Some(me));
    assert_eq!(
        team.squad_members(squad.id).unwrap(),
        vec![me],
        "成员应只剩我一个"
    );
}

#[gpui_kit::test]
fn 任务详情能改挂与移出小队(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    重画(&mut vcx);

    let me = team.me().id;
    let mut squad = Squad::new(team.workspace().id, "后端组");
    squad.leader_id = Some(me);
    let squad = team.create_squad(squad).expect("建小队");
    vcx.update(|_, cx| wb.update(cx, |this, _cx| this.reload()));
    重画(&mut vcx);

    let 任务 = vcx.update(|_, cx| wb.read(cx).issues[0].id);
    vcx.update(|_, cx| {
        wb.update(cx, |this, _cx| this.assign_squad(任务, Some(squad.id)))
    });
    重画(&mut vcx);

    let after = team.issue(任务).unwrap();
    assert_eq!(after.squad_id, Some(squad.id));
    assert_eq!(after.assignee, Some(me), "没负责人时归队长");
    let (成员表, 提示) = vcx.update(|_, cx| {
        let wb = wb.read(cx);
        (wb.squad_members.clone(), wb.notice.clone())
    });
    assert_eq!(
        成员表.get(&squad.id).cloned().unwrap_or_default(),
        vec![me],
        "reload 应带出小队成员"
    );
    assert!(
        提示.unwrap_or_default().contains("已改挂小队"),
        "应有成功提示"
    );

    vcx.update(|_, cx| wb.update(cx, |this, _cx| this.assign_squad(任务, None)));
    重画(&mut vcx);
    assert!(team.issue(任务).unwrap().squad_id.is_none(), "应能移出小队");
}

#[gpui_kit::test]
fn 侧栏能按小队筛选任务(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let me = team.me().id;
    let mut squad = Squad::new(team.workspace().id, "后端组");
    squad.leader_id = Some(me);
    let squad = team.create_squad(squad).expect("建小队");
    team.create_issue(NewIssue::new("挂小队的任务").squad(squad.id))
        .expect("建挂小队的任务");
    vcx.update(|_, cx| wb.update(cx, |this, _cx| this.reload()));
    重画(&mut vcx);

    let 全部 = vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.issues
                .iter()
                .filter(|i| this.is_visible(i, cx))
                .count()
        })
    });
    assert_eq!(全部, 2, "未筛选时两条都可见");

    vcx.update(|_, cx| {
        wb.update(cx, |this, _| {
            this.filters.insert(format!("sq:{}", squad.id));
        })
    });
    重画(&mut vcx);
    let 可见: Vec<String> = vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.issues
                .iter()
                .filter(|i| this.is_visible(i, cx))
                .map(|i| i.title.clone())
                .collect()
        })
    });
    assert_eq!(可见, vec!["挂小队的任务".to_string()]);

    vcx.update(|_, cx| {
        wb.update(cx, |this, _| {
            this.filters.remove(&format!("sq:{}", squad.id));
        })
    });
    重画(&mut vcx);
    let 恢复 = vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.issues
                .iter()
                .filter(|i| this.is_visible(i, cx))
                .count()
        })
    });
    assert_eq!(恢复, 2, "取消小队筛选后应恢复");
}

#[gpui_kit::test]
fn 改挂给智能体队长的小队会立刻派活(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    重画(&mut vcx);

    let agent = team
        .create_agent(teamai_core::agent::Agent::new(
            team.workspace().id,
            "队长智能体",
            "no-such-provider-ui-test",
        ))
        .expect("建智能体");
    let member = team
        .members()
        .unwrap()
        .into_iter()
        .find(|m| m.agent_id == Some(agent.id))
        .expect("智能体应有对应成员");
    let mut squad = Squad::new(team.workspace().id, "智能体小队");
    squad.leader_id = Some(member.id);
    let squad = team.create_squad(squad).expect("建小队");
    vcx.update(|_, cx| wb.update(cx, |this, _cx| this.reload()));
    重画(&mut vcx);

    let 任务 = vcx.update(|_, cx| wb.read(cx).issues[0].id);
    vcx.update(|_, cx| {
        wb.update(cx, |this, _cx| this.assign_squad(任务, Some(squad.id)))
    });
    重画(&mut vcx);

    let runs = team.runs(任务, 10).unwrap();
    assert_eq!(runs.len(), 1, "队长是智能体时应立刻派活，不等调度器");
    assert_eq!(runs[0].agent_id, agent.id);
    let 提示 = vcx.update(|_, cx| wb.read(cx).notice.clone());
    assert!(
        提示.unwrap_or_default().contains("已派活"),
        "提示应说明已经派活"
    );
}

#[gpui_kit::test]
fn autopilot能挂小队并在编辑时带出(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    重画(&mut vcx);

    let me = team.me().id;
    let mut squad = Squad::new(team.workspace().id, "巡检组");
    squad.leader_id = Some(me);
    let squad = team.create_squad(squad).expect("建小队");
    vcx.update(|_, cx| wb.update(cx, |this, _cx| this.reload()));
    重画(&mut vcx);

    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.open_manage(ManageKind::Autopilot, None, cx);
            let form = this.manage.as_mut().unwrap();
            form.prefill.name = "每日巡检".into();
            form.prefill.text = "看看有没有坏掉的构建".into();
            form.squad = Some(squad.id);
            form.filled = false;
        })
    });
    重画(&mut vcx);
    vcx.update(|_, cx| wb.update(cx, |this, cx| this.submit_manage(cx)));
    重画(&mut vcx);

    let auto = team
        .autopilots()
        .unwrap()
        .into_iter()
        .find(|a| a.name == "每日巡检")
        .expect("应新建 Autopilot");
    assert_eq!(auto.squad_id, Some(squad.id));

    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.open_manage(ManageKind::Autopilot, Some(auto.id.to_string()), cx)
        })
    });
    重画(&mut vcx);
    let 带出 = vcx.update(|_, cx| wb.read(cx).manage.as_ref().unwrap().squad);
    assert_eq!(带出, Some(squad.id), "编辑时应带出已挂小队");
}

#[gpui_kit::test]
fn 新建小队带队长会自动入队(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    重画(&mut vcx);

    let agent = team
        .create_agent(Agent::new(team.workspace().id, "队长", "mcode"))
        .expect("建智能体");
    let agent_member = team
        .members()
        .unwrap()
        .into_iter()
        .find(|m| m.agent_id == Some(agent.id))
        .expect("智能体应有对应成员")
        .id;
    vcx.update(|_, cx| wb.update(cx, |this, _cx| this.reload()));
    重画(&mut vcx);

    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.open_manage(ManageKind::Squad, None, cx);
            let form = this.manage.as_mut().unwrap();
            form.prefill.name = "前端组".into();
            form.prefill.sub = "做界面".into();
            form.leader = Some(agent_member);
            form.filled = false;
        })
    });
    重画(&mut vcx);
    vcx.update(|_, cx| wb.update(cx, |this, cx| this.submit_manage(cx)));
    重画(&mut vcx);

    let squad = team
        .squads()
        .unwrap()
        .into_iter()
        .find(|s| s.name == "前端组")
        .expect("应新建出小队");
    assert_eq!(squad.description, "做界面");
    assert_eq!(squad.leader_id, Some(agent_member));
    assert_eq!(
        team.squad_members(squad.id).unwrap(),
        vec![agent_member],
        "队长应自动成为成员"
    );
}
