//! 界面层的无头集成测试。
//!
//! 在 gpui 的测试窗口里真跑一遍工作台：渲染一帧、点导航栏，再看状态对不对。
//!
//! 这样测的是「界面能不能用」，而不是「某个函数返回了什么」。

use crate::{IssueLayout, ManageKind, SettingsTab, View, Workbench};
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
use teamai_core::issue_view::{IssueView, IssueViewScopeType};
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

    let 用例: [(usize, View); 5] = [
        (1, View::Inbox),
        (2, View::Chat),
        (3, View::Search),
        (4, View::Agents),
        (5, View::Settings),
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

    let (x, y) = 导航项坐标(5);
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
            this.create_issue("带上项目".into(), String::new(), None, None, "", None);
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
fn 新建任务能带上截止日期与预估点数(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let parent = team.create_issue(NewIssue::new("父任务")).unwrap();
    重画(&mut vcx);
    let due = teamai_core::time::parse_date_ms("2026-12-31");
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.open_compose(cx);
            this.create_issue(
                "带截止日期".into(),
                String::new(),
                due,
                Some(4),
                &format!("#{}", parent.number),
                None,
            );
            cx.notify();
        })
    });
    重画(&mut vcx);
    let created = team
        .issues(&teamai_store::IssueFilter::default())
        .unwrap()
        .into_iter()
        .find(|i| i.title == "带截止日期")
        .expect("应建出这条任务");
    assert_eq!(created.due_at, due);
    assert_eq!(created.estimate, Some(4));
    assert_eq!(created.parent, Some(parent.id));
}

#[gpui_kit::test]
fn 详情新建子任务会预填父任务(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let parent = team.create_issue(NewIssue::new("父任务")).unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.selected = Some(parent.id);
            this.open_subtask_compose(parent.id, cx);
        });
    });
    重画(&mut vcx);
    let parent_key = format!("#{}", parent.number);
    let filled = vcx
        .update(|_, cx| {
            wb.read(cx)
                .new_parent
                .as_ref()
                .map(|s| s.read(cx).value().to_string())
        });
    assert_eq!(filled.as_deref(), Some(parent_key.as_str()));
    vcx.update(|window, cx| {
        wb.update(cx, |this, cx| {
            let input = this.new_title.clone().expect("新建标题输入框");
            input.update(cx, |state, cx| {
                state.set_value("子任务", window, cx);
            });
            this.submit_new(cx);
        });
    });
    重画(&mut vcx);
    let child = team
        .issues(&teamai_store::IssueFilter::default())
        .unwrap()
        .into_iter()
        .find(|i| i.title == "子任务")
        .expect("应建出子任务");
    assert_eq!(child.parent, Some(parent.id));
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

#[gpui_kit::test]
fn 项目文档能在设置里新建编辑和删除(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    重画(&mut vcx);
    let project = team.projects().unwrap().into_iter().next().expect("默认项目");

    // 新建：标题 + 项目短码 + 正文
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.open_manage(ManageKind::Doc, None, cx);
            let form = this.manage.as_mut().unwrap();
            form.prefill.name = "架构说明".into();
            form.prefill.sub = project.key.clone();
            form.prefill.text = "前端只读 SQLite".into();
            form.filled = false;
        })
    });
    重画(&mut vcx);
    vcx.update(|_, cx| wb.update(cx, |this, cx| this.submit_manage(cx)));
    重画(&mut vcx);

    let docs = team.project_docs(project.id).unwrap();
    assert_eq!(docs.len(), 1, "保存后库里应有一篇文档");
    let doc = docs[0].clone();
    assert_eq!(doc.title, "架构说明");
    assert_eq!(doc.body, "前端只读 SQLite");

    // 编辑：打开时带上原标题和正文，改正文后保存
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.open_manage(ManageKind::Doc, Some(doc.id.to_string()), cx)
        })
    });
    重画(&mut vcx);
    let (带出标题, 带出短码, 带出正文) = vcx.update(|_, cx| {
        let form = wb.read(cx).manage.as_ref().unwrap();
        (
            form.prefill.name.clone(),
            form.prefill.sub.clone(),
            form.prefill.text.clone(),
        )
    });
    assert_eq!(带出标题, "架构说明");
    assert_eq!(带出短码, project.key);
    assert_eq!(带出正文, "前端只读 SQLite");
    vcx.update(|_, cx| {
        wb.update(cx, |this, _cx| {
            let form = this.manage.as_mut().unwrap();
            form.prefill.text = "更新后的正文".into();
            form.filled = false;
        })
    });
    重画(&mut vcx);
    vcx.update(|_, cx| wb.update(cx, |this, cx| this.submit_manage(cx)));
    重画(&mut vcx);
    assert_eq!(
        team.project_doc(project.id, doc.id).unwrap().body,
        "更新后的正文"
    );

    // 删除
    vcx.update(|_, cx| {
        wb.update(cx, |this, _cx| {
            this.delete_manage(ManageKind::Doc, &doc.id.to_string());
        })
    });
    assert!(team.project_docs(project.id).unwrap().is_empty());
}

#[gpui_kit::test]
fn 项目文档列表可按来源筛选(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let project = team.projects().unwrap().into_iter().next().unwrap();
    team.create_project_doc(teamai_core::project::ProjectDoc::new(
        project.id,
        "本地说明",
        "本地正文",
    ))
    .unwrap();
    let mut repo_doc =
        teamai_core::project::ProjectDoc::new(project.id, "仓库说明", "仓库正文");
    repo_doc.source = teamai_core::project::DocSource::Repo;
    team.create_project_doc(repo_doc).unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, _cx| {
            this.reload();
            this.settings_tab = SettingsTab::Docs;
            this.docs_source = Some("local".into());
            let local = this.visible_project_docs();
            assert_eq!(local.len(), 1);
            assert_eq!(local[0].title, "本地说明");
            this.docs_source = Some("repo".into());
            let repo = this.visible_project_docs();
            assert_eq!(repo.len(), 1);
            assert_eq!(repo[0].title, "仓库说明");
            this.docs_source = None;
            assert_eq!(this.visible_project_docs().len(), 2);
        });
    });
    重画(&mut vcx);
}

#[gpui_kit::test]
fn 文档协同面板支持讨论回滚与关闭刷新(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let project = team.projects().unwrap().into_iter().next().expect("默认项目");
    let doc = team
        .create_project_doc(teamai_core::project::ProjectDoc::new(
            project.id,
            "发布流程",
            "v1 正文",
        ))
        .unwrap();
    let member = team
        .create_member(
            "小李",
            Some("li@example.com".into()),
            teamai_core::org::Role::Member,
        )
        .unwrap();
    vcx.update(|_, cx| {
        wb.update(cx, |this, _cx| {
            this.reload();
            this.settings_tab = SettingsTab::Docs;
        })
    });
    重画(&mut vcx);

    vcx.update(|_, cx| wb.update(cx, |this, cx| this.open_doc_panel(doc.id, cx)));
    重画(&mut vcx);
    let (面板文档, 历史数, 讨论数) = vcx.update(|_, cx| {
        let this = wb.read(cx);
        (
            this.doc_panel,
            this.doc_revisions.len(),
            this.doc_comments.len(),
        )
    });
    assert_eq!(面板文档, Some(doc.id));
    assert_eq!(历史数, 1, "新建文档应有一条初始版本");
    assert!(讨论数 == 0, "新文档还没有讨论");

    // 新开讨论：带引用并通过 @ 提及通知成员。
    let (讨论框, 引用框) = vcx
        .update(|_, cx| {
            let this = wb.read(cx);
            (
                this.doc_comment_box.clone().expect("讨论输入框"),
                this.doc_quote_input.clone().expect("引用输入框"),
            )
        });
    vcx.update(|window, cx| {
        讨论框.update(cx, |state, cx| {
            state.set_value("请确认这段约定 @小李", window, cx);
        });
        引用框.update(cx, |state, cx| {
            state.set_value("v1 正文", window, cx);
        });
    });
    重画(&mut vcx);
    vcx.update(|window, cx| {
        wb.update(cx, |this, cx| this.submit_doc_comment(window, cx));
    });
    重画(&mut vcx);

    let 讨论 = team.doc_comments(project.id, doc.id).unwrap();
    assert_eq!(讨论.len(), 1, "文档讨论应入库");
    assert_eq!(讨论[0].quote.as_deref(), Some("v1 正文"));
    let root = 讨论[0].clone();
    let 收件箱 = team.inbox_for(&member, true, 20).unwrap();
    assert!(
        收件箱
            .iter()
            .any(|item| item.kind == teamai_core::collab::InboxKind::Mentioned
                && item.title.contains("发布流程")),
        "被 @ 成员应收到收件箱通知，实际：{收件箱:?}"
    );
    let (面板讨论数, 评论框内容) = vcx.update(|_, cx| {
        let this = wb.read(cx);
        (
            this.doc_comments.len(),
            this.doc_comment_box
                .as_ref()
                .map(|state| state.read(cx).value().to_string())
                .unwrap_or_default(),
        )
    });
    assert_eq!(面板讨论数, 1, "面板应刷新出这条讨论");
    assert!(评论框内容.is_empty(), "发表后应清空评论框");

    // 回复根帖。
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| this.set_doc_reply_to(root.id, cx));
    });
    let 回复框 = vcx
        .update(|_, cx| wb.read(cx).doc_comment_box.clone().expect("讨论输入框"));
    vcx.update(|window, cx| {
        回复框.update(cx, |state, cx| {
            state.set_value("需要，含回归测试", window, cx);
        });
    });
    重画(&mut vcx);
    vcx.update(|window, cx| {
        wb.update(cx, |this, cx| this.submit_doc_comment(window, cx));
    });
    重画(&mut vcx);
    let 讨论 = team.doc_comments(project.id, doc.id).unwrap();
    assert_eq!(讨论.len(), 2, "回复应入库");
    let reply = 讨论
        .iter()
        .find(|comment| comment.parent_id == Some(root.id))
        .expect("应有一条回复");
    assert_eq!(reply.body, "需要，含回归测试");
    let 已结束回复 = vcx.update(|_, cx| wb.read(cx).doc_reply_to.is_none());
    assert!(已结束回复, "发表回复后应退出回复状态");

    // 解决、重新打开与重画。
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.resolve_doc_comment_ui(root.id, true, cx);
        });
    });
    assert!(team.doc_comments(project.id, doc.id).unwrap()[0].resolved);
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.resolve_doc_comment_ui(root.id, false, cx);
        });
    });
    assert!(!team.doc_comments(project.id, doc.id).unwrap()[0].resolved);
    重画(&mut vcx);

    // 文档更新到 v2 后可从面板回滚到 v1，回滚会生成新的 v3。
    let mut current = team.project_doc(project.id, doc.id).unwrap();
    current.body = "v2 正文".into();
    let updated = team
        .update_project_doc_checked(current, Some(1), Some("补充内容"))
        .unwrap();
    assert_eq!(updated.revision, 2);
    vcx.update(|_, cx| wb.update(cx, |this, _cx| this.reload()));
    重画(&mut vcx);
    let 历史 = vcx.update(|_, cx| wb.read(cx).doc_revisions.clone());
    assert_eq!(历史.len(), 2, "面板应显示两个版本");
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| this.restore_doc_revision_ui(1, cx));
    });
    重画(&mut vcx);
    let 回滚后 = team.project_doc(project.id, doc.id).unwrap();
    assert_eq!(回滚后.revision, 3);
    assert_eq!(回滚后.body, "v1 正文");
    let 历史 = vcx.update(|_, cx| wb.read(cx).doc_revisions.clone());
    assert_eq!(历史.len(), 3, "回滚应追加一条版本记录");
    assert_eq!(历史[0].revision, 3);

    // 删除根帖会连带清理回复。
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.delete_doc_comment_ui(root.id, cx);
        });
    });
    重画(&mut vcx);
    assert!(team.doc_comments(project.id, doc.id).unwrap().is_empty());
    let 面板讨论数 = vcx.update(|_, cx| wb.read(cx).doc_comments.len());
    assert_eq!(面板讨论数, 0);

    // 关闭面板清空状态；文档被移除后 reload 也应自动收起面板。
    vcx.update(|_, cx| wb.update(cx, |this, cx| this.close_doc_panel(cx)));
    let (面板, 历史, 讨论) = vcx.update(|_, cx| {
        let this = wb.read(cx);
        (this.doc_panel, this.doc_revisions.len(), this.doc_comments.len())
    });
    assert!(面板.is_none() && 历史 == 0 && 讨论 == 0);
    重画(&mut vcx);

    vcx.update(|_, cx| wb.update(cx, |this, cx| this.open_doc_panel(doc.id, cx)));
    重画(&mut vcx);
    team.delete_project_doc(project.id, doc.id).unwrap();
    vcx.update(|_, cx| wb.update(cx, |this, _cx| this.reload()));
    let 面板 = vcx.update(|_, cx| wb.read(cx).doc_panel);
    assert!(面板.is_none(), "文档删除后协同面板应收起");
    重画(&mut vcx);
}

#[gpui_kit::test]
fn 技能列表可按来源筛选(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    team.create_skill(teamai_core::org::Skill::new(
        team.workspace().id,
        "本地技能",
        "本地正文",
    ))
    .unwrap();
    let mut repo_skill =
        teamai_core::org::Skill::new(team.workspace().id, "仓库技能", "仓库正文");
    repo_skill.source = teamai_core::org::SkillSource::Repo;
    team.create_skill(repo_skill).unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, _cx| {
            this.reload();
            this.settings_tab = SettingsTab::Skills;
            this.skills_source = Some("local".into());
            let local = this.visible_skills();
            assert_eq!(local.len(), 1);
            assert_eq!(local[0].name, "本地技能");
            this.skills_source = Some("repo".into());
            let repo = this.visible_skills();
            assert_eq!(repo.len(), 1);
            assert_eq!(repo[0].name, "仓库技能");
            this.skills_source = None;
            assert_eq!(this.visible_skills().len(), 2);
        });
    });
    重画(&mut vcx);
}

#[gpui_kit::test]
fn 技能列表可按启用状态筛选(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    team.create_skill(teamai_core::org::Skill::new(
        team.workspace().id,
        "启用技能",
        "正文",
    ))
    .unwrap();
    let disabled = team
        .create_skill(teamai_core::org::Skill::new(
            team.workspace().id,
            "停用技能",
            "正文",
        ))
        .unwrap();
    team.set_skill_enabled(disabled.id, false).unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, _cx| {
            this.reload();
            this.settings_tab = SettingsTab::Skills;
            this.skills_source = None;
            this.skills_enabled = None;
            assert_eq!(this.visible_skills().len(), 2);
            this.skills_enabled = Some(true);
            let enabled = this.visible_skills();
            assert_eq!(enabled.len(), 1);
            assert_eq!(enabled[0].name, "启用技能");
            this.skills_enabled = Some(false);
            let disabled = this.visible_skills();
            assert_eq!(disabled.len(), 1);
            assert_eq!(disabled[0].name, "停用技能");
        });
    });
    重画(&mut vcx);
}

#[gpui_kit::test]
fn 智能体列表可按启用状态筛选(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    team.create_agent(teamai_core::agent::Agent::new(
        team.workspace().id,
        "启用智能体",
        "mcode",
    ))
    .unwrap();
    let disabled = team
        .create_agent(teamai_core::agent::Agent::new(
            team.workspace().id,
            "停用智能体",
            "mcode",
        ))
        .unwrap();
    team.set_agent_status(
        disabled.id,
        teamai_core::agent::AgentStatus::Disabled,
    )
    .unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, _cx| {
            this.reload();
            this.settings_tab = SettingsTab::Agents;
            this.agents_enabled = None;
            assert_eq!(this.visible_agents().len(), 2);
            this.agents_enabled = Some(true);
            let enabled = this.visible_agents();
            assert_eq!(enabled.len(), 1);
            assert_eq!(enabled[0].name, "启用智能体");
            this.agents_enabled = Some(false);
            let disabled = this.visible_agents();
            assert_eq!(disabled.len(), 1);
            assert_eq!(disabled[0].name, "停用智能体");
        });
    });
    重画(&mut vcx);
}

#[gpui_kit::test]
fn 设置页定时任务可按启用与触发方式筛选(cx: &mut TestAppContext) {
    use teamai_core::automation::{Autopilot, TriggerKind};

    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    team.create_autopilot(Autopilot::new(team.workspace().id, "手动巡检", "看看"))
        .unwrap();
    let mut cron = Autopilot::new(team.workspace().id, "定时巡检", "看看");
    cron.trigger = TriggerKind::Cron;
    cron.cron_expr = Some("0 9 * * *".into());
    let cron = team.create_autopilot(cron).unwrap();
    team.set_autopilot_enabled(cron.id, false).unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, _cx| {
            this.reload();
            this.settings_tab = SettingsTab::Autopilots;
            this.autopilots_enabled = None;
            this.autopilots_trigger = None;
            assert_eq!(this.visible_autopilots().len(), 2);
            this.autopilots_enabled = Some(false);
            let disabled = this.visible_autopilots();
            assert_eq!(disabled.len(), 1);
            assert_eq!(disabled[0].name, "定时巡检");
            this.autopilots_enabled = None;
            this.autopilots_trigger = Some("manual".into());
            let manual = this.visible_autopilots();
            assert_eq!(manual.len(), 1);
            assert_eq!(manual[0].name, "手动巡检");
            this.autopilots_trigger = Some("cron".into());
            let cron_only = this.visible_autopilots();
            assert_eq!(cron_only.len(), 1);
            assert_eq!(cron_only[0].name, "定时巡检");
        });
    });
    重画(&mut vcx);
}

#[gpui_kit::test]
fn 设置页集成与渠道可按启用与类型筛选(cx: &mut TestAppContext) {
    use teamai_core::integration::{
        Channel, ChannelKind, Integration, IntegrationKind,
    };

    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    team.create_integration(Integration::new(
        team.workspace().id,
        IntegrationKind::GitHub,
        "GitHub",
    ))
    .unwrap();
    let mut gl = Integration::new(team.workspace().id, IntegrationKind::GitLab, "GitLab");
    gl.enabled = false;
    team.create_integration(gl).unwrap();
    let mut slack = Channel::new(team.workspace().id, ChannelKind::Slack, "Slack");
    slack.enabled = true;
    team.create_channel(slack).unwrap();
    team.create_channel(Channel::new(
        team.workspace().id,
        ChannelKind::Feishu,
        "飞书",
    ))
    .unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, _cx| {
            this.reload();
            this.settings_tab = SettingsTab::Integrations;
            this.integrations_enabled = Some(false);
            let disabled = this.visible_integrations();
            assert_eq!(disabled.len(), 1);
            assert_eq!(disabled[0].name, "GitLab");
            this.integrations_enabled = None;
            this.integrations_kind = Some("github".into());
            let github = this.visible_integrations();
            assert_eq!(github.len(), 1);
            assert_eq!(github[0].name, "GitHub");
            this.channels_enabled = Some(true);
            let enabled = this.visible_channels();
            assert_eq!(enabled.len(), 1);
            assert_eq!(enabled[0].name, "Slack");
            this.channels_enabled = None;
            this.channels_kind = Some("feishu".into());
            let feishu = this.visible_channels();
            assert_eq!(feishu.len(), 1);
            assert_eq!(feishu[0].name, "飞书");
        });
    });
    重画(&mut vcx);
}

#[gpui_kit::test]
fn 看板侧栏可按标签筛选任务(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let label = team.create_label("紧急", "#ff0000").unwrap();
    let labeled = team
        .create_issue(NewIssue::new("带标签任务").label(label.id))
        .unwrap();
    let plain = team
        .issues(&teamai_store::IssueFilter::default())
        .unwrap()
        .into_iter()
        .find(|i| i.title == "写一个测试用例")
        .unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.filters.insert(format!("lb:{}", label.id));
            assert!(this.is_visible(&labeled, cx));
            assert!(!this.is_visible(&plain, cx));
            this.filters.clear();
            this.filters.insert("unlabeled".into());
            assert!(!this.is_visible(&labeled, cx));
            assert!(this.is_visible(&plain, cx));
        });
    });
    重画(&mut vcx);
}

#[gpui_kit::test]
fn 看板侧栏可按优先级筛选任务(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let mut new_issue = NewIssue::new("高优任务");
    new_issue.priority = teamai_core::issue::IssuePriority::High;
    let high = team.create_issue(new_issue).unwrap();
    let plain = team
        .issues(&teamai_store::IssueFilter::default())
        .unwrap()
        .into_iter()
        .find(|i| i.title == "写一个测试用例")
        .unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.filters.insert("pr:high".into());
            assert!(this.is_visible(&high, cx));
            assert!(!this.is_visible(&plain, cx));
        });
    });
    重画(&mut vcx);
}

#[gpui_kit::test]
fn 看板侧栏可按状态列筛选任务(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let moved = team.create_issue(NewIssue::new("执行中任务")).unwrap();
    let moved = team
        .move_issue_to(moved.id, teamai_core::workflow::StateCategory::InProgress)
        .unwrap();
    let plain = team
        .issues(&teamai_store::IssueFilter::default())
        .unwrap()
        .into_iter()
        .find(|i| i.title == "写一个测试用例")
        .unwrap();
    重画(&mut vcx);
    let state = moved.state_id;
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.filters.insert(format!("st:{}", state));
            assert!(this.is_visible(&moved, cx));
            assert!(!this.is_visible(&plain, cx));
        });
    });
    重画(&mut vcx);
}

#[gpui_kit::test]
fn 看板侧栏点全部任务可清空筛选(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let label = team.create_label("紧急", "#ff0000").unwrap();
    let _ = team
        .create_issue(NewIssue::new("带标签任务").label(label.id))
        .unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, _cx| {
            this.reload();
            this.toggle_filter(&format!("lb:{}", label.id));
            this.toggle_filter("pr:high");
            assert_eq!(this.filters.len(), 2);
            this.toggle_filter("all");
            assert!(this.filters.is_empty());
        });
    });
    重画(&mut vcx);
}

#[gpui_kit::test]
fn 看板侧栏可按顶层任务筛选(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let parent = team.create_issue(NewIssue::new("父任务")).unwrap();
    let mut child_new = NewIssue::new("子任务");
    child_new.parent = Some(parent.id);
    let child = team.create_issue(child_new).unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.filters.clear();
            this.filters.insert("unparented".into());
            assert!(this.is_visible(&parent, cx));
            assert!(!this.is_visible(&child, cx));
        });
    });
    重画(&mut vcx);
}

#[gpui_kit::test]
fn 看板侧栏可按未挂小队筛选(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let squad = team
        .create_squad(teamai_core::org::Squad::new(team.workspace().id, "前端"))
        .unwrap();
    let with_squad = team
        .create_issue(NewIssue::new("挂小队任务"))
        .unwrap();
    let with_squad = team
        .assign_squad(with_squad.id, Some(squad.id))
        .unwrap();
    let plain = team
        .issues(&teamai_store::IssueFilter::default())
        .unwrap()
        .into_iter()
        .find(|i| i.title == "写一个测试用例")
        .unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.filters.clear();
            this.filters.insert("unsquaded".into());
            assert!(!this.is_visible(&with_squad, cx));
            assert!(this.is_visible(&plain, cx));
        });
    });
    重画(&mut vcx);
}

#[gpui_kit::test]
fn 看板侧栏可按未归属项目筛选(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let project = team.projects().unwrap().into_iter().next().unwrap();
    let mut with_project_new = NewIssue::new("挂项目任务");
    with_project_new.project_id = Some(project.id);
    let with_project = team.create_issue(with_project_new).unwrap();
    let no_project = team.create_issue(NewIssue::new("未归属任务")).unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.filters.clear();
            this.filters.insert("unprojected".into());
            assert!(!this.is_visible(&with_project, cx));
            assert!(this.is_visible(&no_project, cx));
        });
    });
    重画(&mut vcx);
}

#[gpui_kit::test]
fn 看板侧栏可按被阻塞筛选(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let blocker = team.create_issue(NewIssue::new("阻塞任务")).unwrap();
    let blocked = team.create_issue(NewIssue::new("被阻塞任务")).unwrap();
    team.add_issue_relation(
        blocker.id,
        blocked.id,
        teamai_core::issue::RelationKind::Blocks,
    )
    .unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.filters.clear();
            this.filters.insert("blocked".into());
            assert!(this.is_visible(&blocked, cx));
            assert!(!this.is_visible(&blocker, cx));
        });
    });
    重画(&mut vcx);
}

#[gpui_kit::test]
fn 看板侧栏可按无截止与无预估筛选(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let mut full = NewIssue::new("有截止有预估");
    full.due_at = Some(teamai_core::time::parse_date_ms("2030-01-01").unwrap());
    full.estimate = Some(3);
    let full = team.create_issue(full).unwrap();
    let bare = team.create_issue(NewIssue::new("无截止无预估")).unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.filters.clear();
            this.filters.insert("no_due".into());
            assert!(!this.is_visible(&full, cx));
            assert!(this.is_visible(&bare, cx));
            this.filters.clear();
            this.filters.insert("no_estimate".into());
            assert!(!this.is_visible(&full, cx));
            assert!(this.is_visible(&bare, cx));
        });
    });
    重画(&mut vcx);
}

#[gpui_kit::test]
fn 任务详情加载评审记录(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let issue = team.create_issue(NewIssue::new("待评审任务")).unwrap();
    team.submit_review(
        issue.id,
        teamai_core::exec::ReviewVerdict::Commented,
        "记录意见",
    )
    .unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.selected = Some(issue.id);
            this.detail_tab = crate::DetailTab::Detail;
            this.reload_detail();
            assert_eq!(this.reviews.len(), 1);
            assert_eq!(this.reviews[0].body, "记录意见");
            assert_eq!(
                this.reviews[0].verdict,
                teamai_core::exec::ReviewVerdict::Commented
            );
            cx.notify();
        });
    });
    重画(&mut vcx);
}

#[gpui_kit::test]
fn 任务详情评审可填写意见(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let issue = team.create_issue(NewIssue::new("评审任务")).unwrap();
    team.move_issue_to(issue.id, teamai_core::workflow::StateCategory::InProgress)
        .unwrap();
    team.move_issue_to(issue.id, teamai_core::workflow::StateCategory::InReview)
        .unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.selected = Some(issue.id);
            this.reload_detail();
            cx.notify();
        });
    });
    重画(&mut vcx);
    vcx.update(|window, cx| {
        wb.update(cx, |this, cx| {
            let input = this.review_note.clone().expect("评审意见输入框");
            input.update(cx, |state, cx| {
                state.set_value("同意合并", window, cx);
            });
            this.review(
                issue.id,
                teamai_core::exec::ReviewVerdict::ChangesRequested,
                cx,
            );
        });
    });
    重画(&mut vcx);
    let reviews = team.reviews(issue.id).unwrap();
    assert_eq!(reviews.len(), 1);
    assert_eq!(reviews[0].body, "同意合并");
    assert_eq!(
        reviews[0].verdict,
        teamai_core::exec::ReviewVerdict::ChangesRequested
    );
}

#[gpui_kit::test]
fn 任务详情加载运行历史(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let issue = team.create_issue(NewIssue::new("运行历史任务")).unwrap();
    let agent = team
        .create_agent(teamai_core::agent::Agent::new(
            team.workspace().id,
            "小码",
            "mcode",
        ))
        .unwrap();
    let mut run = teamai_core::exec::Run::new(team.workspace().id, issue.id, agent.id);
    run.attempt = 2;
    team.store().insert_run(&run).unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.selected = Some(issue.id);
            this.detail_tab = crate::DetailTab::Detail;
            this.reload_detail();
            assert_eq!(this.recent_runs.len(), 1);
            assert_eq!(this.recent_runs[0].id, run.id);
            assert_eq!(this.recent_runs[0].attempt, 2);
            cx.notify();
        });
    });
    重画(&mut vcx);
}

#[gpui_kit::test]
fn 任务详情可查看历史运行的日志(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let issue = team.create_issue(NewIssue::new("历史日志任务")).unwrap();
    let agent = team
        .create_agent(teamai_core::agent::Agent::new(
            team.workspace().id,
            "小码",
            "mcode",
        ))
        .unwrap();
    let now = teamai_core::time::now_ms();
    let mut old_run = teamai_core::exec::Run::new(team.workspace().id, issue.id, agent.id);
    old_run.started_at = now - 1_000;
    team.store().insert_run(&old_run).unwrap();
    team.store()
        .append_log(
            old_run.id,
            teamai_core::exec::RunLogKind::Text,
            &serde_json::json!({"text": "旧运行日志"}),
        )
        .unwrap();
    team.store()
        .append_log(
            old_run.id,
            teamai_core::exec::RunLogKind::Error,
            &serde_json::json!({"text": "旧错误日志"}),
        )
        .unwrap();
    let mut new_run = teamai_core::exec::Run::new(team.workspace().id, issue.id, agent.id);
    new_run.started_at = now;
    team.store().insert_run(&new_run).unwrap();
    team.store()
        .append_log(
            new_run.id,
            teamai_core::exec::RunLogKind::Text,
            &serde_json::json!({"text": "新运行日志"}),
        )
        .unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.selected = Some(issue.id);
            this.reload_detail();
            assert_eq!(this.logs.len(), 1);
            assert_eq!(this.logs[0].text(), Some("新运行日志"));
            this.view_run_logs(old_run.id, cx);
            assert_eq!(this.detail_tab, crate::DetailTab::Log);
            assert_eq!(this.view_run_id, Some(old_run.id));
            assert_eq!(this.logs.len(), 2);
            assert_eq!(this.logs[0].text(), Some("旧运行日志"));
            this.log_kind = Some("error".into());
            let errors = this.visible_logs();
            assert_eq!(errors.len(), 1);
            assert_eq!(errors[0].text(), Some("旧错误日志"));
            this.log_kind = Some("text".into());
            let texts = this.visible_logs();
            assert_eq!(texts.len(), 1);
            assert_eq!(texts[0].text(), Some("旧运行日志"));
            this.log_kind = None;
        });
    });
    重画(&mut vcx);
}

#[gpui_kit::test]
fn 切换任务会清空评论与评审草稿(cx: &mut TestAppContext) {
    let (_team, wb, mut vcx, _rt) = 起工作台(cx);
    重画(&mut vcx);
    let second = _team
        .create_issue(NewIssue::new("切换到这条任务"))
        .unwrap();
    vcx.update(|window, cx| {
        wb.update(cx, |this, cx| {
            let comment = this.comment_box.clone().expect("评论输入框");
            comment.update(cx, |state, cx| {
                state.set_value("尚未发送的评论", window, cx);
            });
            let review = this.review_note.clone().expect("评审意见输入框");
            review.update(cx, |state, cx| {
                state.set_value("尚未提交的评审意见", window, cx);
            });
            this.open_search_issue(second.id, cx);
            assert!(this.comment_box.is_none(), "切换后应丢弃评论草稿");
            assert!(this.review_note.is_none(), "切换后应丢弃评审草稿");
        });
    });
    重画(&mut vcx);
    let values = vcx.update(|_, cx| {
        let this = wb.read(cx);
        (
            this.comment_box
                .clone()
                .map(|s| s.read(cx).value().to_string()),
            this.review_note
                .clone()
                .map(|s| s.read(cx).value().to_string()),
        )
    });
    assert_eq!(values.0.as_deref(), Some(""));
    assert_eq!(values.1.as_deref(), Some(""));
}

#[gpui_kit::test]
fn 切换会话会清空聊天草稿(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let first = team.create_thread("会话甲").unwrap();
    let second = team.create_thread("会话乙").unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.view = View::Chat;
            this.open_thread(first.id, cx);
            cx.notify();
        });
    });
    重画(&mut vcx);
    vcx.update(|window, cx| {
        wb.update(cx, |this, cx| {
            let input = this.chat_input.clone().expect("聊天输入框");
            input.update(cx, |state, cx| {
                state.set_value("还没发的消息", window, cx);
            });
            this.open_thread(second.id, cx);
            assert!(this.chat_input.is_none(), "切换会话后应丢弃聊天草稿");
        });
    });
    重画(&mut vcx);
    let value = vcx.update(|_, cx| {
        wb.read(cx)
            .chat_input
            .clone()
            .map(|s| s.read(cx).value().to_string())
    });
    assert_eq!(value.as_deref(), Some(""));
}

#[gpui_kit::test]
fn 设置页用量展示按智能体与任务聚合(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let issue = team.create_issue(NewIssue::new("用量任务")).unwrap();
    let agent = team
        .create_agent(teamai_core::agent::Agent::new(
            team.workspace().id,
            "小码",
            "mcode",
        ))
        .unwrap();
    let mut run = teamai_core::exec::Run::new(team.workspace().id, issue.id, agent.id);
    run.usage.input_tokens = 100;
    run.usage.output_tokens = 50;
    run.usage.cost_ticks = teamai_core::usage::Usage::ticks_from_usd(0.125);
    team.store().insert_run(&run).unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, _cx| {
            this.reload();
            this.settings_tab = SettingsTab::Usage;
            assert_eq!(this.usage_total.total_tokens(), 150);
            let agent_usage = this
                .usage_agents
                .iter()
                .find(|a| a.agent_id == agent.id)
                .unwrap();
            assert_eq!(agent_usage.usage.total_tokens(), 150);
            let issue_usage = this
                .usage_issues
                .iter()
                .find(|u| u.issue_id == issue.id)
                .unwrap();
            assert_eq!(issue_usage.usage.total_tokens(), 150);
            assert!((issue_usage.usage.cost_usd() - 0.125).abs() < 1e-9);
        });
    });
    重画(&mut vcx);
}

#[gpui_kit::test]
fn 设置页可编辑状态列名称与颜色(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let todo = team
        .states()
        .unwrap()
        .into_iter()
        .find(|s| s.category == teamai_core::workflow::StateCategory::Todo)
        .unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.open_manage(ManageKind::State, Some(todo.id.to_string()), cx);
            let form = this.manage.as_mut().unwrap();
            assert_eq!(form.prefill.name, todo.name);
            assert_eq!(form.prefill.sub, todo.color);
            form.prefill.name = "待处理".into();
            form.prefill.sub = "#123456".into();
            form.filled = false;
        });
    });
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| this.submit_manage(cx));
    });
    重画(&mut vcx);
    let updated = team
        .states()
        .unwrap()
        .into_iter()
        .find(|s| s.id == todo.id)
        .unwrap();
    assert_eq!(updated.name, "待处理");
    assert_eq!(updated.color, "#123456");
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.move_state(todo.id, "up");
            cx.notify();
        });
    });
    重画(&mut vcx);
    assert_eq!(team.states().unwrap()[0].id, todo.id);
}

#[gpui_kit::test]
fn autopilot能切到webhook触发并自动生成密钥(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    重画(&mut vcx);

    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.open_manage(ManageKind::Autopilot, None, cx);
            let form = this.manage.as_mut().unwrap();
            form.prefill.name = "外部通知".into();
            form.prefill.text = "处理外部事件".into();
            form.webhook = true;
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
        .find(|a| a.name == "外部通知")
        .expect("应新建出 Autopilot");
    assert_eq!(auto.trigger, teamai_core::automation::TriggerKind::Webhook);
    let secret = auto.webhook_secret.expect("webhook 触发应自动生成密钥");
    assert!(secret.starts_with("whsec_"));

    // 再次打开编辑时能带出 webhook 状态与密钥
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.open_manage(ManageKind::Autopilot, Some(auto.id.to_string()), cx)
        })
    });
    重画(&mut vcx);
    let (webhook_on, 带出密钥) = vcx.update(|_, cx| {
        let form = wb.read(cx).manage.as_ref().unwrap();
        (form.webhook, form.prefill.extra_b.clone())
    });
    assert!(webhook_on);
    assert_eq!(带出密钥, secret);
}

#[gpui_kit::test]
fn 成员能在设置里添加编辑和删除(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    重画(&mut vcx);

    // 添加人类成员
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.open_manage(ManageKind::Member, None, cx);
            let form = this.manage.as_mut().unwrap();
            form.prefill.name = "小王".into();
            form.prefill.sub = " Wang@Example.com ".into();
            form.role = Some(teamai_core::org::Role::Admin);
            form.filled = false;
        })
    });
    重画(&mut vcx);
    vcx.update(|_, cx| wb.update(cx, |this, cx| this.submit_manage(cx)));
    重画(&mut vcx);

    let wang = team
        .members()
        .unwrap()
        .into_iter()
        .find(|m| m.name == "小王")
        .expect("应添加出成员小王");
    assert_eq!(wang.email.as_deref(), Some("wang@example.com"));
    assert_eq!(wang.role, teamai_core::org::Role::Admin);

    // 编辑角色与名字
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.open_manage(ManageKind::Member, Some(wang.id.to_string()), cx)
        })
    });
    重画(&mut vcx);
    let (带出角色, 带出邮箱) = vcx.update(|_, cx| {
        let form = wb.read(cx).manage.as_ref().unwrap();
        (form.role, form.prefill.sub.clone())
    });
    assert_eq!(带出角色, Some(teamai_core::org::Role::Admin));
    assert_eq!(带出邮箱, "wang@example.com");
    vcx.update(|_, cx| {
        wb.update(cx, |this, _cx| {
            let form = this.manage.as_mut().unwrap();
            form.prefill.name = "王工".into();
            form.role = Some(teamai_core::org::Role::Member);
            form.filled = false;
        })
    });
    重画(&mut vcx);
    vcx.update(|_, cx| wb.update(cx, |this, cx| this.submit_manage(cx)));
    重画(&mut vcx);
    let edited = team.member(wang.id).unwrap();
    assert_eq!(edited.name, "王工");
    assert_eq!(edited.role, teamai_core::org::Role::Member);

    // 删除
    vcx.update(|_, cx| {
        wb.update(cx, |this, _cx| {
            this.delete_manage(ManageKind::Member, &wang.id.to_string());
        })
    });
    assert!(team.member(wang.id).is_err());
}

#[gpui_kit::test]
fn 集成与渠道能在设置里管理(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    重画(&mut vcx);

    // 新建集成
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.open_manage(ManageKind::Integration, None, cx);
            let form = this.manage.as_mut().unwrap();
            form.prefill.name = "GitLab 自建".into();
            form.prefill.sub = "https://git.example.com".into();
            form.prefill.text = "{\"team\":\"acme\"}".into();
            form.integration_kind = Some(teamai_core::integration::IntegrationKind::GitLab);
            form.enabled = true;
            form.filled = false;
        })
    });
    重画(&mut vcx);
    vcx.update(|_, cx| wb.update(cx, |this, cx| this.submit_manage(cx)));
    重画(&mut vcx);

    let it = team
        .integrations()
        .unwrap()
        .into_iter()
        .find(|i| i.name == "GitLab 自建")
        .expect("应新建出集成");
    assert_eq!(it.kind, teamai_core::integration::IntegrationKind::GitLab);
    assert_eq!(it.base_url.as_deref(), Some("https://git.example.com"));
    assert_eq!(it.config["team"], "acme");

    // 编辑集成：带出当前值，改名并停用
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.open_manage(ManageKind::Integration, Some(it.id.to_string()), cx)
        })
    });
    vcx.update(|_, cx| {
        wb.update(cx, |this, _cx| {
            let form = this.manage.as_ref().unwrap();
            assert!(form.prefill.text.contains("acme"));
        })
    });
    重画(&mut vcx);
    let (带出类型, 带出地址) = vcx.update(|_, cx| {
        let form = wb.read(cx).manage.as_ref().unwrap();
        (form.integration_kind, form.prefill.sub.clone())
    });
    assert_eq!(带出类型, Some(teamai_core::integration::IntegrationKind::GitLab));
    assert_eq!(带出地址, "https://git.example.com");
    vcx.update(|_, cx| {
        wb.update(cx, |this, _cx| {
            let form = this.manage.as_mut().unwrap();
            form.prefill.name = "GitLab 改名".into();
            form.enabled = false;
            form.filled = false;
        })
    });
    重画(&mut vcx);
    vcx.update(|_, cx| wb.update(cx, |this, cx| this.submit_manage(cx)));
    重画(&mut vcx);
    let edited = team.integration(it.id).unwrap();
    assert_eq!(edited.name, "GitLab 改名");
    assert!(!edited.enabled);

    // 新建渠道
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.open_manage(ManageKind::Channel, None, cx);
            let form = this.manage.as_mut().unwrap();
            form.prefill.name = "研发群".into();
            form.prefill.sub = "#dev".into();
            form.prefill.text = "{\"secret\":\"hook-secret\"}".into();
            form.channel_kind = Some(teamai_core::integration::ChannelKind::Feishu);
            form.enabled = false;
            form.filled = false;
        })
    });
    重画(&mut vcx);
    vcx.update(|_, cx| wb.update(cx, |this, cx| this.submit_manage(cx)));
    重画(&mut vcx);
    let ch = team
        .channels()
        .unwrap()
        .into_iter()
        .find(|c| c.name == "研发群")
        .expect("应新建出渠道");
    assert_eq!(ch.kind, teamai_core::integration::ChannelKind::Feishu);
    assert_eq!(ch.room.as_deref(), Some("#dev"));
    assert_eq!(ch.config["secret"], "hook-secret");
    assert!(!ch.enabled);

    // 删除
    vcx.update(|_, cx| {
        wb.update(cx, |this, _cx| {
            this.delete_manage(ManageKind::Integration, &it.id.to_string());
            this.delete_manage(ManageKind::Channel, &ch.id.to_string());
        })
    });
    assert!(team.integrations().unwrap().is_empty());
    assert!(team.channels().unwrap().is_empty());
}

#[gpui_kit::test]
fn 邀请能在设置里发出接受和撤销(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    重画(&mut vcx);

    // 发邀请
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.open_manage(ManageKind::Invite, None, cx);
            let form = this.manage.as_mut().unwrap();
            form.prefill.name = "guest@example.com".into();
            form.role = Some(teamai_core::org::Role::Viewer);
            form.filled = false;
        })
    });
    重画(&mut vcx);
    vcx.update(|_, cx| wb.update(cx, |this, cx| this.submit_manage(cx)));
    重画(&mut vcx);

    let inv = team
        .invitations()
        .unwrap()
        .into_iter()
        .find(|i| i.email == "guest@example.com")
        .expect("应发出邀请");
    assert_eq!(inv.role, teamai_core::org::Role::Viewer);
    assert_eq!(inv.status, teamai_core::org::InvitationStatus::Pending);

    // 接受邀请（以邮箱前缀作为成员名）
    vcx.update(|_, cx| {
        wb.update(cx, |this, _cx| this.accept_invite(inv.id));
    });
    let member = team
        .members()
        .unwrap()
        .into_iter()
        .find(|m| m.email.as_deref() == Some("guest@example.com"))
        .expect("接受后应成为成员");
    assert_eq!(member.name, "guest");
    assert_eq!(member.role, teamai_core::org::Role::Viewer);
    assert_eq!(
        team.invitation(inv.id).unwrap().status,
        teamai_core::org::InvitationStatus::Accepted
    );

    // 再发一条并撤销
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.open_manage(ManageKind::Invite, None, cx);
            let form = this.manage.as_mut().unwrap();
            form.prefill.name = "temp@example.com".into();
            form.role = Some(teamai_core::org::Role::Member);
            form.filled = false;
        })
    });
    重画(&mut vcx);
    vcx.update(|_, cx| wb.update(cx, |this, cx| this.submit_manage(cx)));
    重画(&mut vcx);
    let inv2 = team
        .invitations()
        .unwrap()
        .into_iter()
        .find(|i| i.email == "temp@example.com")
        .expect("应发出第二条邀请");
    vcx.update(|_, cx| {
        wb.update(cx, |this, _cx| {
            this.delete_manage(ManageKind::Invite, &inv2.id.to_string());
        });
    });
    assert_eq!(
        team.invitation(inv2.id).unwrap().status,
        teamai_core::org::InvitationStatus::Revoked
    );
}

#[gpui_kit::test]
fn 任务详情能带出关联pr(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    重画(&mut vcx);

    let issue = team.create_issue(NewIssue::new("带 PR 的任务")).unwrap();
    let mut pr = teamai_core::integration::PullRequest::new(
        issue.id,
        "github",
        7,
        "https://github.com/a/b/pull/7",
    );
    pr.status = teamai_core::integration::PullRequestStatus::Open;
    team.link_pull_request(pr).unwrap();

    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.selected = Some(issue.id);
            this.reload();
            cx.notify();
        });
    });
    重画(&mut vcx);
    let prs = vcx.update(|_, cx| wb.read(cx).pull_requests.clone());
    assert_eq!(prs.len(), 1);
    assert_eq!(prs[0].provider, "github");
    assert_eq!(prs[0].number, 7);
    assert_eq!(prs[0].status.label(), "待合并");
}

#[gpui_kit::test]
fn 智能体能绑定远程运行时(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    重画(&mut vcx);

    let ws_id = team.workspace().id;
    let rt = teamai_core::agent::Runtime {
        id: teamai_core::ids::RuntimeId::new(),
        workspace_id: ws_id,
        name: "云端构建机".into(),
        kind: teamai_core::agent::RuntimeKind::Remote,
        host: "build.example.com".into(),
        status: teamai_core::agent::RuntimeStatus::Online,
        last_seen_at: teamai_core::time::now_ms(),
        created_at: teamai_core::time::now_ms(),
    };
    team.store().insert_runtime(&rt).unwrap();
    vcx.update(|_, cx| wb.update(cx, |this, _cx| this.reload()));
    重画(&mut vcx);

    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.open_manage(ManageKind::Agent, None, cx);
            let form = this.manage.as_mut().unwrap();
            form.prefill.name = "远程小码".into();
            form.prefill.sub = "mcode".into();
            form.agent_runtime = Some(rt.id);
            form.filled = false;
        })
    });
    重画(&mut vcx);
    vcx.update(|_, cx| wb.update(cx, |this, cx| this.submit_manage(cx)));
    重画(&mut vcx);

    let agent = team
        .agents()
        .unwrap()
        .into_iter()
        .find(|a| a.name == "远程小码")
        .expect("应新建智能体");
    assert_eq!(agent.runtime_id, Some(rt.id));

    // 编辑时带出绑定，并可切回本机
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.open_manage(ManageKind::Agent, Some(agent.id.to_string()), cx)
        })
    });
    let 带出运行时 = vcx.update(|_, cx| wb.read(cx).manage.as_ref().unwrap().agent_runtime);
    assert_eq!(带出运行时, Some(rt.id));
    vcx.update(|_, cx| {
        wb.update(cx, |this, _cx| {
            let form = this.manage.as_mut().unwrap();
            form.agent_runtime = None;
            form.filled = false;
        })
    });
    重画(&mut vcx);
    vcx.update(|_, cx| wb.update(cx, |this, cx| this.submit_manage(cx)));
    重画(&mut vcx);
    assert_eq!(
        team.agents()
            .unwrap()
            .into_iter()
            .find(|a| a.id == agent.id)
            .unwrap()
            .runtime_id,
        None
    );
}

#[gpui_kit::test]
fn 任务详情能显示关联与阻塞(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    重画(&mut vcx);

    let blocker = team.create_issue(NewIssue::new("前置任务")).unwrap();
    let blocked = team.create_issue(NewIssue::new("被阻塞任务")).unwrap();
    team.add_issue_relation(
        blocker.id,
        blocked.id,
        teamai_core::issue::RelationKind::Blocks,
    )
    .unwrap();

    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.selected = Some(blocked.id);
            this.reload();
            cx.notify();
        });
    });
    重画(&mut vcx);
    let (relations, blockers) = vcx.update(|_, cx| {
        let wb = wb.read(cx);
        (wb.relations.clone(), wb.blockers.clone())
    });
    assert_eq!(relations.len(), 1);
    assert_eq!(relations[0].kind, teamai_core::issue::RelationKind::BlockedBy);
    assert_eq!(blockers, vec![blocker.id]);
}

#[gpui_kit::test]
fn 任务详情能切换标签(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    重画(&mut vcx);

    let label = team.create_label("紧急", "#f00").unwrap();
    let issue = team.create_issue(NewIssue::new("打标签")).unwrap();
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.selected = Some(issue.id);
            this.reload();
            cx.notify();
        });
    });
    重画(&mut vcx);

    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.toggle_issue_label(issue.id, label.id);
            cx.notify();
        });
    });
    重画(&mut vcx);
    let after_add = team.issue(issue.id).unwrap();
    assert_eq!(after_add.labels, vec![label.id]);
    assert_eq!(
        vcx.update(|_, cx| wb.read(cx).issues.iter().find(|i| i.id == issue.id).unwrap().labels.clone()),
        vec![label.id]
    );

    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.toggle_issue_label(issue.id, label.id);
            cx.notify();
        });
    });
    重画(&mut vcx);
    assert!(team.issue(issue.id).unwrap().labels.is_empty());
}

#[gpui_kit::test]
fn 父子任务能在详情里展示(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    重画(&mut vcx);

    let parent = team.create_issue(NewIssue::new("父任务")).unwrap();
    let child = team.create_issue(NewIssue::new("子任务")).unwrap();
    team.set_parent(child.id, Some(parent.id)).unwrap();
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.selected = Some(parent.id);
            this.reload();
            cx.notify();
        });
    });
    重画(&mut vcx);
    let subtasks = vcx.update(|_, cx| wb.read(cx).subtasks.iter().map(|i| i.id).collect::<Vec<_>>());
    assert_eq!(subtasks, vec![child.id]);

    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.selected = Some(child.id);
            this.reload();
            cx.notify();
        });
    });
    重画(&mut vcx);
    let parent_of_child = vcx.update(|_, cx| {
        wb.read(cx)
            .issues
            .iter()
            .find(|i| i.id == child.id)
            .and_then(|i| i.parent)
    });
    assert_eq!(parent_of_child, Some(parent.id));
}

#[gpui_kit::test]
fn 项目访问白名单能在设置里展示(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    重画(&mut vcx);
    let project = team.projects().unwrap().into_iter().next().unwrap();
    let wang = team
        .create_member(
            "小王",
            Some("wang@example.com".into()),
            teamai_core::org::Role::Member,
        )
        .unwrap();
    team.set_project_access(
        project.id,
        wang.id,
        teamai_core::project::AccessLevel::Write,
    )
    .unwrap();
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            cx.notify();
        });
    });
    重画(&mut vcx);
    let access = vcx.update(|_, cx| wb.read(cx).project_access.clone());
    assert_eq!(access.len(), 1);
    assert_eq!(access[0].member_id, wang.id);
}

#[gpui_kit::test]
fn 智能体访问范围能在设置里管理(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let agent = team
        .create_agent(teamai_core::agent::Agent::new(
            team.workspace().id,
            "小码",
            "mcode",
        ))
        .unwrap();
    let wang = team
        .create_member(
            "小王",
            Some("wang@example.com".into()),
            teamai_core::org::Role::Member,
        )
        .unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.open_manage(ManageKind::AgentAccess, None, cx);
            let form = this.manage.as_mut().unwrap();
            form.prefill.name = "小王".into();
            form.prefill.sub = "小码".into();
            form.filled = false;
        });
    });
    重画(&mut vcx);
    vcx.update(|_, cx| wb.update(cx, |this, cx| this.submit_manage(cx)));
    重画(&mut vcx);
    let access = team.member_agent_access(wang.id).unwrap();
    assert_eq!(access.len(), 1);
    assert_eq!(access[0].agent_id, agent.id);
    assert_eq!(vcx.update(|_, cx| wb.read(cx).agent_access.len()), 1);

    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.delete_manage(
                ManageKind::AgentAccess,
                &format!("{}|{}", wang.id, agent.id),
            );
            cx.notify();
        });
    });
    重画(&mut vcx);
    assert!(team.member_agent_access(wang.id).unwrap().is_empty());
    assert!(vcx.update(|_, cx| wb.read(cx).agent_access.is_empty()));
}

#[gpui_kit::test]
fn 自动驾驶触发历史能在设置里展示(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let auto = team
        .create_autopilot(teamai_core::automation::Autopilot::new(
            team.workspace().id,
            "巡检",
            "看看构建",
        ))
        .unwrap();
    let fired = team.fire_autopilot(auto.id).unwrap();
    assert!(fired.is_some());
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            cx.notify();
        });
    });
    重画(&mut vcx);
    let fires = vcx.update(|_, cx| {
        wb.read(cx)
            .autopilot_fires
            .get(&auto.id)
            .cloned()
            .unwrap_or_default()
    });
    assert_eq!(fires.len(), 1);
    assert!(fires[0].ok);
}

#[gpui_kit::test]
fn 访问令牌能在设置里签发和撤销(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let wang = team
        .create_member(
            "小王",
            Some("wang@example.com".into()),
            teamai_core::org::Role::Member,
        )
        .unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.open_manage(ManageKind::Token, None, cx);
            let form = this.manage.as_mut().unwrap();
            form.prefill.name = "小王".into();
            form.prefill.sub = "CI".into();
            form.filled = false;
        });
    });
    重画(&mut vcx);
    vcx.update(|_, cx| wb.update(cx, |this, cx| this.submit_manage(cx)));
    重画(&mut vcx);
    let tokens = team.member_tokens().unwrap();
    assert_eq!(tokens.len(), 1);
    assert_eq!(tokens[0].member_id, wang.id);
    assert_eq!(tokens[0].name, "CI");
    assert_eq!(
        vcx.update(|_, cx| wb.read(cx).member_tokens.len()),
        1
    );
    let notice = vcx.update(|_, cx| wb.read(cx).notice.clone().unwrap_or_default());
    assert!(notice.contains("tmt_"), "签发后应显示一次明文：{notice}");

    let token_id = tokens[0].id.to_string();
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.delete_manage(ManageKind::Token, &token_id);
            cx.notify();
        });
    });
    重画(&mut vcx);
    assert!(team.member_tokens().unwrap().is_empty());
    assert!(vcx.update(|_, cx| wb.read(cx).member_tokens.is_empty()));
}

#[gpui_kit::test]
fn 项目访问白名单能在设置里管理(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let project = team.projects().unwrap().into_iter().next().unwrap();
    let wang = team
        .create_member(
            "小王",
            Some("wang@example.com".into()),
            teamai_core::org::Role::Member,
        )
        .unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.open_manage(ManageKind::ProjectAccess, None, cx);
            let form = this.manage.as_mut().unwrap();
            form.prefill.name = "小王".into();
            form.prefill.sub = project.key.clone();
            form.access_level = Some(teamai_core::project::AccessLevel::Read);
            form.filled = false;
        });
    });
    重画(&mut vcx);
    vcx.update(|_, cx| wb.update(cx, |this, cx| this.submit_manage(cx)));
    重画(&mut vcx);
    let access = team.project_access(project.id).unwrap();
    assert_eq!(access.len(), 1);
    assert_eq!(access[0].member_id, wang.id);
    assert_eq!(access[0].level, teamai_core::project::AccessLevel::Read);

    let key = format!("{}|{}", project.id, wang.id);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.open_manage(ManageKind::ProjectAccess, Some(key.clone()), cx);
            let form = this.manage.as_mut().unwrap();
            form.access_level = Some(teamai_core::project::AccessLevel::Write);
            form.filled = false;
        });
    });
    重画(&mut vcx);
    vcx.update(|_, cx| wb.update(cx, |this, cx| this.submit_manage(cx)));
    重画(&mut vcx);
    assert_eq!(
        team.project_access(project.id).unwrap()[0].level,
        teamai_core::project::AccessLevel::Write
    );

    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.delete_manage(ManageKind::ProjectAccess, &key);
            cx.notify();
        });
    });
    重画(&mut vcx);
    assert!(team.project_access(project.id).unwrap().is_empty());
    assert!(vcx.update(|_, cx| wb.read(cx).project_access.is_empty()));
}

#[gpui_kit::test]
fn 工作区改名能在设置里完成(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let current_id = team.workspace().id.to_string();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.open_manage(ManageKind::Workspace, Some(current_id.clone()), cx);
            let form = this.manage.as_mut().unwrap();
            assert_eq!(form.prefill.name, team.workspace().name);
            assert_eq!(form.prefill.sub, team.workspace().slug);
            form.prefill.name = "新团队".into();
            form.prefill.sub = "new-team".into();
            form.filled = false;
        });
    });
    重画(&mut vcx);
    vcx.update(|_, cx| wb.update(cx, |this, cx| this.submit_manage(cx)));
    重画(&mut vcx);
    assert_eq!(team.workspace().name, "新团队");
    assert_eq!(team.workspace().slug, "new-team");
    assert_eq!(vcx.update(|_, cx| wb.read(cx).team.workspace().slug), "new-team");
}

#[gpui_kit::test]
fn 工作区能在设置里新建(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let old = team.workspace().id;
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.open_manage(ManageKind::Workspace, None, cx);
            let form = this.manage.as_mut().unwrap();
            assert!(form.prefill.name.is_empty());
            assert!(form.prefill.sub.is_empty());
            form.prefill.name = "新团队".into();
            form.prefill.sub = "new-team".into();
            form.filled = false;
        });
    });
    重画(&mut vcx);
    vcx.update(|_, cx| wb.update(cx, |this, cx| this.submit_manage(cx)));
    重画(&mut vcx);
    assert_eq!(team.workspace().id, old, "新建工作区不应自动切换当前工作区");
    assert!(team
        .workspaces()
        .unwrap()
        .iter()
        .any(|w| w.slug == "new-team" && w.name == "新团队"));
}

#[gpui_kit::test]
fn 设置页能重新探测运行时(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let runtime = team.runtimes().unwrap().into_iter().next().unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.detect_runtimes(cx);
        });
    });
    重画(&mut vcx);
    let apps = team.runtime_apps(runtime.id).unwrap();
    let last = team.detect_local_runtime_apps().unwrap();
    assert_eq!(apps.len(), last.len());
    assert!(vcx.update(|_, cx| {
        wb.read(cx)
            .notice
            .as_deref()
            .is_some_and(|n| n.starts_with("已探测到"))
    }));
}

#[gpui_kit::test]
fn 任务详情删除需要二次确认(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let issue = team.create_issue(NewIssue::new("待删除任务")).unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.selected = Some(issue.id);
            this.reload_detail();
            this.delete_issue_ui(issue.id, cx);
        });
    });
    assert!(team.issue(issue.id).is_ok(), "第一次点击不应直接删除");
    assert_eq!(
        vcx.update(|_, cx| wb.read(cx).confirm_delete),
        Some(issue.id),
        "第一次点击应进入确认态"
    );
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.delete_issue_ui(issue.id, cx);
        });
    });
    重画(&mut vcx);
    assert!(team.issue(issue.id).is_err(), "第二次点击应真正删除");
    assert!(vcx.update(|_, cx| wb.read(cx).confirm_delete.is_none()));
    assert!(vcx.update(|_, cx| wb
        .read(cx)
        .issues
        .iter()
        .all(|i| i.id != issue.id)));
}

#[gpui_kit::test]
fn 聊天会话能改名并二次确认删除(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let first = team.create_thread("闲聊").unwrap();
    let second = team.create_thread("别的事").unwrap();
    重画(&mut vcx);
    vcx.update(|window, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.open_thread(first.id, cx);
            this.begin_rename_thread(first.id, window, cx);
        });
    });
    vcx.update(|window, cx| {
        wb.update(cx, |this, cx| {
            if let Some(input) = this.new_thread_title.clone() {
                input.update(cx, |state, cx| state.set_value("项目讨论", window, cx));
            }
            this.create_thread(window, cx);
        });
    });
    assert_eq!(team.thread(first.id).unwrap().title, "项目讨论");
    assert!(vcx.update(|_, cx| wb.read(cx).rename_thread_target.is_none()));

    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.delete_thread_ui(first.id, cx);
        });
    });
    assert!(team.thread(first.id).is_ok(), "第一次点击不应直接删除");
    assert_eq!(
        vcx.update(|_, cx| wb.read(cx).confirm_delete_thread),
        Some(first.id)
    );
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.delete_thread_ui(first.id, cx);
        });
    });
    重画(&mut vcx);
    assert!(team.thread(first.id).is_err(), "第二次点击应真正删除");
    assert!(team.thread(second.id).is_ok(), "不应删到别的会话");
    assert!(vcx.update(|_, cx| wb.read(cx).confirm_delete_thread.is_none()));
    assert!(vcx.update(|_, cx| wb
        .read(cx)
        .threads
        .iter()
        .all(|t| t.id != first.id)));
}

#[gpui_kit::test]
fn 设置页能从仓库同步技能(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let dir = team.repo().join(".teamai").join("skills");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("review.md"), "# 代码评审\n检查风险\n").unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.sync_repo_skills(cx);
        });
    });
    重画(&mut vcx);
    let skills = team.skills().unwrap();
    assert_eq!(skills.len(), 1);
    assert_eq!(skills[0].name, "review");
    assert!(vcx.update(|_, cx| wb
        .read(cx)
        .skills
        .iter()
        .any(|s| s.name == "review")));
    assert!(vcx.update(|_, cx| {
        wb.read(cx)
            .notice
            .as_deref()
            .is_some_and(|n| n.starts_with("技能同步完成"))
    }));
}

#[gpui_kit::test]
fn 工作区删除需要二次确认且不能删当前工作区(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let second = team.create_workspace("二队", Some("team-b")).unwrap();
    let current = team.workspace().id;
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.delete_workspace_ui(second.id, cx);
        });
    });
    assert!(team.workspaces().unwrap().iter().any(|w| w.id == second.id));
    assert_eq!(
        vcx.update(|_, cx| wb.read(cx).confirm_delete_workspace),
        Some(second.id)
    );
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.delete_workspace_ui(second.id, cx);
        });
    });
    assert!(team.workspaces().unwrap().iter().all(|w| w.id != second.id));
    assert!(vcx.update(|_, cx| wb.read(cx).confirm_delete_workspace.is_none()));
    assert!(team.workspaces().unwrap().iter().any(|w| w.id == current));

    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.delete_workspace_ui(current, cx);
        });
    });
    assert!(
        team.workspaces().unwrap().iter().any(|w| w.id == current),
        "不能删除当前工作区"
    );
    assert!(vcx.update(|_, cx| wb.read(cx).confirm_delete_workspace.is_none()));
}

#[gpui_kit::test]
fn 任务详情能改项目并重新编号(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let project = team
        .create_project(teamai_core::project::Project::new(
            team.workspace().id,
            "目标项目",
            "DST",
        ))
        .unwrap();
    let issue = team.create_issue(NewIssue::new("待换项目")).unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, _cx| {
            this.reload();
            this.selected = Some(issue.id);
            this.reload_detail();
            this.assign_project(issue.id, Some(project.id));
        });
    });
    重画(&mut vcx);
    let moved = team.issue(issue.id).unwrap();
    assert_eq!(moved.project_id, Some(project.id));
    assert_eq!(moved.number, 1, "目标项目内应从 1 开始重新编号");
    assert_eq!(
        vcx.update(|_, cx| wb.read(cx).selected),
        Some(issue.id),
        "改项目后仍选中原任务"
    );
    vcx.update(|_, cx| {
        wb.update(cx, |this, _cx| {
            this.assign_project(issue.id, None);
        });
    });
    let cleared = team.issue(issue.id).unwrap();
    assert!(cleared.project_id.is_none());
}

#[gpui_kit::test]
fn 全局搜索页能搜索并打开任务(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let issue = team.create_issue(NewIssue::new("搜索登录问题")).unwrap();
    team.comment(issue.id, "登录评论").unwrap();
    let project = team.projects().unwrap().into_iter().next().unwrap();
    team.create_project_doc(teamai_core::project::ProjectDoc::new(
        project.id,
        "登录配置",
        "说明文档",
    ))
    .unwrap();
    let thread = team.create_thread("登录会话").unwrap();
    team.send_message(thread.id, "登录失败").unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.view = View::Search;
            cx.notify();
        });
    });
    重画(&mut vcx);
    vcx.update(|window, cx| {
        wb.update(cx, |this, cx| {
            if let Some(input) = this.global_search_box.clone() {
                input.update(cx, |state, cx| state.set_value("登录", window, cx));
            }
            this.run_global_search(cx);
        });
    });
    重画(&mut vcx);
    let results = vcx
        .update(|_, cx| wb.read(cx).global_search_results.clone())
        .expect("应执行过搜索");
    assert_eq!(results.total, 4);
    assert_eq!(results.issues[0].issue.title, "搜索登录问题");
    assert_eq!(results.docs[0].doc.title, "登录配置");
    assert_eq!(results.chat_messages[0].message.body, "登录失败");
    assert_eq!(results.comments[0].issue_id, issue.id);
    assert_eq!(results.comments[0].comment.body, "登录评论");

    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.search_kind = Some("comments".into());
            this.run_global_search(cx);
        });
    });
    let filtered = vcx
        .update(|_, cx| wb.read(cx).global_search_results.clone())
        .unwrap();
    assert_eq!(filtered.total, 1);
    assert_eq!(filtered.comments.len(), 1);
    assert!(filtered.issues.is_empty());
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.toggle_search_kind(Some("issues"), cx);
        });
    });
    let combined = vcx
        .update(|_, cx| wb.read(cx).global_search_results.clone())
        .unwrap();
    assert_eq!(combined.total, 2);
    assert_eq!(combined.issues.len(), 1);
    assert_eq!(combined.comments.len(), 1);
    assert!(combined.docs.is_empty());
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.toggle_search_kind(Some("comments"), cx);
        });
    });
    let comments_removed = vcx
        .update(|_, cx| wb.read(cx).global_search_results.clone())
        .unwrap();
    assert_eq!(comments_removed.total, 1);
    assert_eq!(comments_removed.issues.len(), 1);
    assert!(comments_removed.comments.is_empty());
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.toggle_search_kind(Some("issues"), cx);
        });
    });
    let all_again = vcx
        .update(|_, cx| wb.read(cx).global_search_results.clone())
        .unwrap();
    assert_eq!(all_again.total, 4);
    assert!(vcx.update(|_, cx| wb.read(cx).search_kind.clone()).is_none());
    重画(&mut vcx);

    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.detail_tab = crate::DetailTab::Log;
            this.open_search_issue(issue.id, cx);
        });
    });
    assert_eq!(vcx.update(|_, cx| wb.read(cx).view), View::Board);
    assert_eq!(
        vcx.update(|_, cx| wb.read(cx).detail_tab),
        crate::DetailTab::Detail
    );
    assert_eq!(
        vcx.update(|_, cx| wb.read(cx).selected),
        Some(issue.id)
    );
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.open_search_comment(issue.id, cx);
        });
    });
    assert_eq!(
        vcx.update(|_, cx| wb.read(cx).detail_tab),
        crate::DetailTab::Comment
    );
    assert_eq!(
        vcx.update(|_, cx| wb.read(cx).selected),
        Some(issue.id)
    );
    assert_eq!(
        vcx.update(|_, cx| wb.read(cx).comments.len()),
        1
    );
}

#[gpui_kit::test]
fn 评论删除需要二次确认(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let issue = team.create_issue(NewIssue::new("评论确认")).unwrap();
    let comment = team.comment(issue.id, "待删评论").unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.selected = Some(issue.id);
            this.reload_detail();
            this.request_delete_comment(comment.id, cx);
        });
    });
    assert!(team
        .comments(issue.id, 20)
        .unwrap()
        .iter()
        .any(|c| c.id == comment.id));
    assert_eq!(
        vcx.update(|_, cx| wb.read(cx).confirm_delete_comment),
        Some(comment.id)
    );
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.request_delete_comment(comment.id, cx);
        });
    });
    重画(&mut vcx);
    assert!(team
        .comments(issue.id, 20)
        .unwrap()
        .iter()
        .all(|c| c.id != comment.id));
    assert!(vcx.update(|_, cx| wb.read(cx).confirm_delete_comment.is_none()));
}

#[gpui_kit::test]
fn 设置页能从仓库同步项目文档(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let project = team.projects().unwrap().into_iter().next().unwrap();
    let dir = team.repo().join(".teamai").join("docs");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("spec.md"), "系统架构\n只读 SQLite\n").unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.sync_project_docs(project.id, cx);
        });
    });
    重画(&mut vcx);
    let docs = team.project_docs(project.id).unwrap();
    assert_eq!(docs.len(), 1);
    assert_eq!(docs[0].title, "spec");
    assert!(vcx.update(|_, cx| wb
        .read(cx)
        .project_docs
        .iter()
        .any(|d| d.title == "spec")));
    assert!(vcx.update(|_, cx| {
        wb.read(cx)
            .notice
            .as_deref()
            .is_some_and(|n| n.starts_with("项目文档同步完成"))
    }));
}

#[gpui_kit::test]
fn 工作区能在设置里切换(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let first = team.workspace();
    let second = team.create_workspace("二队", Some("team-b")).unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            cx.notify();
        });
    });
    重画(&mut vcx);
    assert_eq!(vcx.update(|_, cx| wb.read(cx).workspaces.len()), 2);

    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.switch_workspace("team-b");
            cx.notify();
        });
    });
    重画(&mut vcx);
    assert_eq!(team.workspace().id, second.id);
    assert_eq!(team.workspace().slug, "team-b");
    assert_eq!(team.me().workspace_id, second.id);
    assert_eq!(vcx.update(|_, cx| wb.read(cx).workspaces.len()), 2);

    let first_id = first.id.to_string();
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.switch_workspace(&first_id);
            cx.notify();
        });
    });
    重画(&mut vcx);
    assert_eq!(team.workspace().id, first.id);
    assert_eq!(team.me().workspace_id, first.id);
}

#[gpui_kit::test]
fn 项目仓库信息能在设置里编辑(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.open_manage(ManageKind::Project, None, cx);
            let form = this.manage.as_mut().unwrap();
            form.prefill.name = "后端".into();
            form.prefill.sub = "API".into();
            form.prefill.text = "  服务端仓库  ".into();
            form.prefill.extra_a = " https://gitlab.com/acme/backend ".into();
            form.prefill.extra_b = " dev ".into();
            form.filled = false;
        });
    });
    重画(&mut vcx);
    vcx.update(|_, cx| wb.update(cx, |this, cx| this.submit_manage(cx)));
    重画(&mut vcx);
    let project = team
        .projects()
        .unwrap()
        .into_iter()
        .find(|p| p.key == "API")
        .expect("应保存项目");
    assert_eq!(project.description, "服务端仓库");
    assert_eq!(project.default_branch, "dev");
    assert_eq!(
        project.repo_url.as_deref(),
        Some("https://gitlab.com/acme/backend")
    );
    assert_eq!(project.vcs, teamai_core::project::VcsProvider::GitLab);
}

#[gpui_kit::test]
fn 审计事件能在设置里展示(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let issue = team.create_issue(NewIssue::new("审计任务")).unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            cx.notify();
        });
    });
    重画(&mut vcx);
    let has_created = vcx.update(|_, cx| {
        wb.read(cx).audit_events.iter().any(|e| {
            matches!(
                &e.kind,
                teamai_core::event::EventKind::IssueCreated { issue: id, .. } if *id == issue.id
            )
        })
    });
    assert!(has_created, "最近审计事件应包含新建任务");
}

#[gpui_kit::test]
fn 任务编辑模态能修改标题优先级与截止日期(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let issue = team.create_issue(NewIssue::new("旧标题")).unwrap();
    team.set_body(issue.id, "旧正文").unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.open_manage(ManageKind::Issue, Some(issue.id.to_string()), cx);
            let form = this.manage.as_mut().unwrap();
            assert_eq!(form.prefill.name, "旧标题");
            assert_eq!(form.prefill.text, "旧正文");
            form.prefill.name = "新标题".into();
            form.prefill.text = "  新正文  ".into();
            form.prefill.extra_a = " 2026-12-31 ".into();
            form.prefill.extra_b = " 5 ".into();
            form.priority = Some(teamai_core::issue::IssuePriority::High);
            form.filled = false;
        });
    });
    重画(&mut vcx);
    vcx.update(|_, cx| wb.update(cx, |this, cx| this.submit_manage(cx)));
    重画(&mut vcx);
    let updated = team.issue(issue.id).unwrap();
    assert_eq!(updated.title, "新标题");
    assert_eq!(updated.body, "新正文");
    assert_eq!(updated.priority, teamai_core::issue::IssuePriority::High);
    assert_eq!(
        updated.due_at,
        teamai_core::time::parse_date_ms("2026-12-31")
    );
    assert_eq!(updated.estimate, Some(5));
}

#[gpui_kit::test]
fn 收件箱单条已读只影响被点条目(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let make = |title: &str| {
        let item = teamai_core::collab::InboxItem::new(
            team.workspace().id,
            team.me().id,
            teamai_core::collab::InboxKind::Assigned,
            title,
        );
        team.store().insert_inbox(&item).unwrap();
        item
    };
    let first = make("第一条待读");
    let second = make("第二条待读");
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.mark_item_read(first.id);
            cx.notify();
        });
    });
    重画(&mut vcx);
    let items = team.inbox(false, 10).unwrap();
    let first_now = items.iter().find(|i| i.id == first.id).unwrap();
    let second_now = items.iter().find(|i| i.id == second.id).unwrap();
    assert!(!first_now.is_unread(), "被点的条目应当已读");
    assert!(second_now.is_unread(), "其他条目应当保持未读");
}

#[gpui_kit::test]
fn 收件箱侧栏能筛选未读与逾期通知(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let me = team.me().id;
    let normal = teamai_core::collab::InboxItem::new(
        team.workspace().id,
        me,
        teamai_core::collab::InboxKind::Assigned,
        "普通未读",
    );
    let overdue = teamai_core::collab::InboxItem::new(
        team.workspace().id,
        me,
        teamai_core::collab::InboxKind::Overdue,
        "逾期提醒",
    );
    let mut read = teamai_core::collab::InboxItem::new(
        team.workspace().id,
        me,
        teamai_core::collab::InboxKind::Mentioned,
        "已读通知",
    );
    read.read_at = Some(teamai_core::time::now_ms());
    for item in [&normal, &overdue, &read] {
        team.store().insert_inbox(item).unwrap();
    }
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.filters.clear();
            this.filters.insert("unread".into());
            let visible: Vec<String> = this
                .inbox
                .iter()
                .filter(|i| this.inbox_visible(i))
                .map(|i| i.title.clone())
                .collect();
            assert!(visible.contains(&"普通未读".to_string()));
            assert!(visible.contains(&"逾期提醒".to_string()));
            assert!(!visible.contains(&"已读通知".to_string()));

            this.filters.clear();
            this.filters.insert("inbox-overdue".into());
            let visible: Vec<String> = this
                .inbox
                .iter()
                .filter(|i| this.inbox_visible(i))
                .map(|i| i.title.clone())
                .collect();
            assert_eq!(visible, vec!["逾期提醒".to_string()]);

            this.filters.clear();
            this.toggle_inbox_kind_filter(
                teamai_core::collab::InboxKind::Mentioned,
                cx,
            );
            let visible: Vec<String> = this
                .inbox
                .iter()
                .filter(|i| this.inbox_visible(i))
                .map(|i| i.title.clone())
                .collect();
            assert_eq!(visible, vec!["已读通知".to_string()]);

            this.toggle_inbox_kind_filter(
                teamai_core::collab::InboxKind::Assigned,
                cx,
            );
            let visible: Vec<String> = this
                .inbox
                .iter()
                .filter(|i| this.inbox_visible(i))
                .map(|i| i.title.clone())
                .collect();
            assert_eq!(visible.len(), 2);
            assert!(visible.contains(&"普通未读".to_string()));
            assert!(visible.contains(&"已读通知".to_string()));

            this.toggle_inbox_kind_filter(
                teamai_core::collab::InboxKind::Mentioned,
                cx,
            );
            let visible: Vec<String> = this
                .inbox
                .iter()
                .filter(|i| this.inbox_visible(i))
                .map(|i| i.title.clone())
                .collect();
            assert_eq!(visible, vec!["普通未读".to_string()]);

            this.toggle_inbox_kind_filter(
                teamai_core::collab::InboxKind::Assigned,
                cx,
            );
            let visible: Vec<String> = this
                .inbox
                .iter()
                .filter(|i| this.inbox_visible(i))
                .map(|i| i.title.clone())
                .collect();
            assert_eq!(visible.len(), 3);
            cx.notify();
        });
    });
    重画(&mut vcx);
}

#[gpui_kit::test]
fn 收件箱能按当前类型全部标记已读(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let ws = team.workspace().id;
    let me = team.me().id;
    let assigned = teamai_core::collab::InboxItem::new(
        ws,
        me,
        teamai_core::collab::InboxKind::Assigned,
        "派给我的",
    );
    let overdue = teamai_core::collab::InboxItem::new(
        ws,
        me,
        teamai_core::collab::InboxKind::Overdue,
        "逾期提醒",
    );
    team.store().insert_inbox(&assigned).unwrap();
    team.store().insert_inbox(&overdue).unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.filters.clear();
            this.toggle_inbox_kind_filter(
                teamai_core::collab::InboxKind::Assigned,
                cx,
            );
            this.mark_inbox_kinds_read_ui(
                vec![teamai_core::collab::InboxKind::Assigned],
                cx,
            );
            cx.notify();
        });
    });
    重画(&mut vcx);
    let items = team.inbox(false, 20).unwrap();
    let assigned_now = items.iter().find(|i| i.id == assigned.id).unwrap();
    let overdue_now = items.iter().find(|i| i.id == overdue.id).unwrap();
    assert!(!assigned_now.is_unread(), "当前类型的通知应已读");
    assert!(overdue_now.is_unread(), "其他类型应保持未读");
    let notice = vcx
        .update(|_, cx| wb.read(cx).notice.clone())
        .unwrap_or_default();
    assert!(notice.contains("已读 1 条"), "{notice}");
}

#[gpui_kit::test]
fn 收件箱能把多个选中类型标记已读(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let ws = team.workspace().id;
    let me = team.me().id;
    let assigned = teamai_core::collab::InboxItem::new(
        ws,
        me,
        teamai_core::collab::InboxKind::Assigned,
        "派给我的",
    );
    let mentioned = teamai_core::collab::InboxItem::new(
        ws,
        me,
        teamai_core::collab::InboxKind::Mentioned,
        "提到我的",
    );
    let overdue = teamai_core::collab::InboxItem::new(
        ws,
        me,
        teamai_core::collab::InboxKind::Overdue,
        "逾期提醒",
    );
    team.store().insert_inbox(&assigned).unwrap();
    team.store().insert_inbox(&mentioned).unwrap();
    team.store().insert_inbox(&overdue).unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.filters.clear();
            this.toggle_inbox_kind_filter(
                teamai_core::collab::InboxKind::Assigned,
                cx,
            );
            this.toggle_inbox_kind_filter(
                teamai_core::collab::InboxKind::Mentioned,
                cx,
            );
            this.mark_inbox_kinds_read_ui(
                vec![
                    teamai_core::collab::InboxKind::Assigned,
                    teamai_core::collab::InboxKind::Mentioned,
                ],
                cx,
            );
        });
    });
    重画(&mut vcx);
    let items = team.inbox(false, 20).unwrap();
    assert!(!items.iter().find(|i| i.id == assigned.id).unwrap().is_unread());
    assert!(!items.iter().find(|i| i.id == mentioned.id).unwrap().is_unread());
    assert!(items.iter().find(|i| i.id == overdue.id).unwrap().is_unread());
    let notice = vcx
        .update(|_, cx| wb.read(cx).notice.clone())
        .unwrap_or_default();
    assert!(notice.contains("已读 2 条"), "{notice}");
}

#[gpui_kit::test]
fn 评论能在详情里删除(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let issue = team.create_issue(NewIssue::new("评论任务")).unwrap();
    let comment = team.comment(issue.id, "待删除评论").unwrap();
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.selected = Some(issue.id);
            this.detail_tab = crate::DetailTab::Comment;
            this.reload();
            cx.notify();
        });
    });
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.delete_comment(comment.id);
            cx.notify();
        });
    });
    重画(&mut vcx);
    assert!(team.comments(issue.id, 10).unwrap().is_empty());
}

#[gpui_kit::test]
fn 评论能通过编辑模态修改正文(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let issue = team.create_issue(NewIssue::new("评论任务")).unwrap();
    let comment = team.comment(issue.id, "旧评论").unwrap();
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.selected = Some(issue.id);
            this.detail_tab = crate::DetailTab::Comment;
            this.reload();
            this.open_manage(
                ManageKind::Comment,
                Some(format!("{}|{}", issue.id, comment.id)),
                cx,
            );
            let form = this.manage.as_mut().unwrap();
            assert_eq!(form.prefill.name, "旧评论");
            form.prefill.name = "新评论".into();
            form.filled = false;
        });
    });
    重画(&mut vcx);
    vcx.update(|_, cx| wb.update(cx, |this, cx| this.submit_manage(cx)));
    重画(&mut vcx);
    let comments = team.comments(issue.id, 10).unwrap();
    assert_eq!(comments.len(), 1);
    assert_eq!(comments[0].body, "新评论");
}

#[gpui_kit::test]
fn 侧栏能筛选逾期与未指派任务(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let overdue = team
        .create_issue(NewIssue {
            due_at: Some(teamai_core::time::parse_date_ms("2020-01-01").unwrap()),
            ..NewIssue::new("逾期任务")
        })
        .unwrap();
    team.assign(overdue.id, Some(team.me().id)).unwrap();
    let unassigned = team.create_issue(NewIssue::new("未指派任务")).unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.filters.clear();
            this.filters.insert("overdue".into());
            let issues = this.issues.clone();
            let visible: Vec<String> = issues
                .iter()
                .filter(|i| this.is_visible(i, cx))
                .map(|i| i.title.clone())
                .collect();
            assert_eq!(visible, vec!["逾期任务".to_string()]);

            this.filters.clear();
            this.filters.insert("unassigned".into());
            let issues = this.issues.clone();
            let visible: Vec<String> = issues
                .iter()
                .filter(|i| this.is_visible(i, cx))
                .map(|i| i.title.clone())
                .collect();
            assert!(visible.iter().any(|t| t == "未指派任务"));
            assert!(visible.iter().all(|t| t != "逾期任务"));
            let _ = unassigned;
            cx.notify();
        });
    });
    重画(&mut vcx);
}

#[gpui_kit::test]
fn 侧栏能按项目筛选任务(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let project = team
        .create_project(teamai_core::project::Project::new(
            team.workspace().id,
            "筛选项目",
            "PRJ",
        ))
        .unwrap();
    let mut new = NewIssue::new("项目里的任务");
    new.project_id = Some(project.id);
    let in_project = team.create_issue(new).unwrap();
    let other = team.create_issue(NewIssue::new("无项目任务")).unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.filters.clear();
            this.filters.insert(format!("pj:{}", project.id));
            let issues = this.issues.clone();
            let visible: Vec<teamai_core::ids::IssueId> = issues
                .iter()
                .filter(|i| this.is_visible(i, cx))
                .map(|i| i.id)
                .collect();
            assert!(visible.contains(&in_project.id));
            assert!(!visible.contains(&other.id));
            cx.notify();
        });
    });
    重画(&mut vcx);
}

#[gpui_kit::test]
fn 侧栏能按创建人筛选任务(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let zhang = team
        .create_member("张三", None, teamai_core::org::Role::Member)
        .unwrap();
    let state_id = team
        .states()
        .unwrap()
        .into_iter()
        .find(|st| st.category == teamai_core::workflow::StateCategory::Todo)
        .unwrap()
        .id;
    let mut other = teamai_core::issue::Issue::new(
        team.workspace().id,
        None,
        0,
        "张三创建的任务",
        state_id,
    );
    other.creator = Some(zhang.id);
    team.store().insert_issue(&mut other).unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.filters.clear();
            this.filters.insert(format!("cr:{}", zhang.id));
            let visible: Vec<String> = this
                .issues
                .iter()
                .filter(|i| this.is_visible(i, cx))
                .map(|i| i.title.clone())
                .collect();
            assert_eq!(visible, vec!["张三创建的任务".to_string()]);
            cx.notify();
        });
    });
    重画(&mut vcx);
}

#[gpui_kit::test]
fn 看板能按优先级和截止日期排序(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let mut low = NewIssue::new("低优先");
    low.priority = teamai_core::issue::IssuePriority::Low;
    let low = team.create_issue(low).unwrap();
    let state_id = low.state_id;
    let mut high = NewIssue::new("高优先");
    high.priority = teamai_core::issue::IssuePriority::Urgent;
    team.create_issue(high).unwrap();
    let mut early = NewIssue::new("早截止");
    early.due_at = Some(teamai_core::time::parse_date_ms("2020-01-01").unwrap());
    team.create_issue(early).unwrap();
    let mut late = NewIssue::new("晚截止");
    late.due_at = Some(teamai_core::time::parse_date_ms("2030-01-01").unwrap());
    team.create_issue(late).unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.issue_sort = teamai_store::IssueSort::Priority;
            let items = this.board_items(state_id, cx);
            let titles: Vec<&str> = items.iter().map(|i| i.title.as_str()).collect();
            assert_eq!(titles[0], "高优先", "{titles:?}");
            let high_at = titles.iter().position(|t| *t == "高优先").unwrap();
            let low_at = titles.iter().position(|t| *t == "低优先").unwrap();
            assert!(high_at < low_at);

            this.issue_sort = teamai_store::IssueSort::Due;
            let items = this.board_items(state_id, cx);
            let titles: Vec<&str> = items.iter().map(|i| i.title.as_str()).collect();
            assert_eq!(&titles[..2], &["早截止", "晚截止"], "{titles:?}");
            cx.notify();
        });
    });
    重画(&mut vcx);
}

#[gpui_kit::test]
fn 设置页审计事件能按类型过滤(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let issue = team.create_issue(NewIssue::new("审计任务")).unwrap();
    team.comment(issue.id, "审计评论").unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            assert!(this
                .audit_events
                .iter()
                .any(|e| e.kind.type_name() == "issue_created"));
            assert!(this
                .audit_events
                .iter()
                .any(|e| e.kind.type_name() == "comment_added"));

            this.set_audit_kind(Some("comment_added"), cx);
            assert!(!this.audit_events.is_empty());
            assert!(this
                .audit_events
                .iter()
                .all(|e| e.kind.type_name() == "comment_added"));

            this.set_audit_kind(None, cx);
            assert!(this
                .audit_events
                .iter()
                .any(|e| e.kind.type_name() == "issue_created"));

            this.toggle_audit_kind(Some("issue_created"), cx);
            this.toggle_audit_kind(Some("comment_added"), cx);
            assert_eq!(
                this.audit_kind.as_deref(),
                Some("issue_created,comment_added")
            );
            assert!(!this.audit_events.is_empty());
            assert!(this.audit_events.iter().all(|e| matches!(
                e.kind.type_name(),
                "issue_created" | "comment_added"
            )));
            this.toggle_audit_kind(Some("issue_created"), cx);
            assert_eq!(this.audit_kind.as_deref(), Some("comment_added"));
            this.toggle_audit_kind(Some("comment_added"), cx);
            assert!(this.audit_kind.is_none());
        });
    });
    重画(&mut vcx);
}

#[gpui_kit::test]
fn 设置页能轮换webhook密钥(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let mut auto = teamai_core::automation::Autopilot::new(
        team.workspace().id,
        "轮换密钥",
        "检查构建",
    );
    auto.trigger = teamai_core::automation::TriggerKind::Webhook;
    let auto = team.create_autopilot(auto).unwrap();
    let old = auto.webhook_secret.clone().unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.view = View::Settings;
            this.settings_tab = SettingsTab::Autopilots;
            this.rotate_autopilot_secret(auto.id);
            cx.notify();
        });
    });
    重画(&mut vcx);
    let saved = team
        .autopilots()
        .unwrap()
        .into_iter()
        .find(|a| a.id == auto.id)
        .unwrap();
    let new = saved.webhook_secret.unwrap();
    assert_ne!(new, old);
    let notice = vcx
        .update(|_, cx| wb.read(cx).notice.clone())
        .unwrap_or_default();
    assert!(notice.contains("轮换"), "{notice}");
}

#[gpui_kit::test]
fn 任务详情能复制任务并选中副本(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let issue = team.create_issue(NewIssue::new("可复制任务")).unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.selected = Some(issue.id);
            this.clone_issue_ui(issue.id, cx);
            cx.notify();
        });
    });
    重画(&mut vcx);
    let issues = team.issues(&teamai_store::IssueFilter::default()).unwrap();
    assert_eq!(issues.len(), 3);
    let copy = issues
        .iter()
        .find(|i| i.title == "可复制任务（副本）")
        .expect("应创建副本");
    assert_eq!(
        vcx.update(|_, cx| wb.read(cx).selected),
        Some(copy.id)
    );
    let notice = vcx
        .update(|_, cx| wb.read(cx).notice.clone())
        .unwrap_or_default();
    assert!(notice.contains("已复制为"), "{notice}");
}

#[gpui_kit::test]
fn 任务详情能添加阻塞关联(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let target = team.create_issue(NewIssue::new("关联目标")).unwrap();
    let issue = team
        .issues(&teamai_store::IssueFilter::default())
        .unwrap()
        .into_iter()
        .find(|i| i.title == "写一个测试用例")
        .unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.selected = Some(issue.id);
            this.open_manage(ManageKind::Relation, Some(issue.id.to_string()), cx);
            let key = this.issue_key(&target);
            let form = this.manage.as_mut().unwrap();
            form.prefill.name = key;
            form.prefill.sub = "blocks".into();
            form.filled = false;
        });
    });
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| this.submit_manage(cx));
    });
    重画(&mut vcx);
    let relations = team.issue_relations(issue.id).unwrap();
    assert!(relations.iter().any(|rel| {
        rel.from == issue.id
            && rel.to == target.id
            && rel.kind == teamai_core::issue::RelationKind::Blocks
    }));
    let blockers = team.open_blockers(target.id).unwrap();
    assert!(blockers.contains(&issue.id));
}

#[gpui_kit::test]
fn 任务详情能解除阻塞关联(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let target = team.create_issue(NewIssue::new("解除目标")).unwrap();
    let issue = team
        .issues(&teamai_store::IssueFilter::default())
        .unwrap()
        .into_iter()
        .find(|i| i.title == "写一个测试用例")
        .unwrap();
    team.add_issue_relation(
        issue.id,
        target.id,
        teamai_core::issue::RelationKind::Blocks,
    )
    .unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.selected = Some(issue.id);
            this.remove_relation_ui(
                issue.id,
                target.id,
                teamai_core::issue::RelationKind::Blocks,
                cx,
            );
        });
    });
    重画(&mut vcx);
    assert!(team.issue_relations(issue.id).unwrap().is_empty());
    assert!(team.open_blockers(target.id).unwrap().is_empty());
    let notice = vcx
        .update(|_, cx| wb.read(cx).notice.clone())
        .unwrap_or_default();
    assert!(notice.contains("已解除"), "{notice}");
}

#[gpui_kit::test]
fn 任务详情能添加和解除pr关联(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let issue = team
        .issues(&teamai_store::IssueFilter::default())
        .unwrap()
        .into_iter()
        .find(|i| i.title == "写一个测试用例")
        .unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.selected = Some(issue.id);
            this.open_manage(ManageKind::PullRequest, Some(issue.id.to_string()), cx);
            let form = this.manage.as_mut().unwrap();
            form.prefill.name = "github".into();
            form.prefill.sub = "42".into();
            form.prefill.text = "https://github.com/a/b/pull/42".into();
            form.filled = false;
        });
    });
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| this.submit_manage(cx));
    });
    重画(&mut vcx);
    let prs = team.pull_requests(issue.id).unwrap();
    assert_eq!(prs.len(), 1);
    assert_eq!(prs[0].provider, "github");
    assert_eq!(prs[0].number, 42);
    assert_eq!(prs[0].url, "https://github.com/a/b/pull/42");
    let pr_id = prs[0].id;
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.update_pr_status_ui(
                issue.id,
                pr_id,
                teamai_core::integration::PullRequestStatus::Merged,
                cx,
            );
        });
    });
    重画(&mut vcx);
    assert_eq!(
        team.pull_requests(issue.id).unwrap()[0].status,
        teamai_core::integration::PullRequestStatus::Merged
    );
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.unlink_pr_ui(issue.id, pr_id, cx);
        });
    });
    重画(&mut vcx);
    assert!(team.pull_requests(issue.id).unwrap().is_empty());
    let notice = vcx
        .update(|_, cx| wb.read(cx).notice.clone())
        .unwrap_or_default();
    assert!(notice.contains("已解除 PR 关联"), "{notice}");
}

#[gpui_kit::test]
fn 任务详情能设置和清除父任务(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let target = team.create_issue(NewIssue::new("父任务目标")).unwrap();
    let issue = team
        .issues(&teamai_store::IssueFilter::default())
        .unwrap()
        .into_iter()
        .find(|i| i.title == "写一个测试用例")
        .unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.selected = Some(issue.id);
            this.open_manage(ManageKind::Parent, Some(issue.id.to_string()), cx);
            let key = this.issue_key(&target);
            let form = this.manage.as_mut().unwrap();
            form.prefill.name = key;
            form.filled = false;
        });
    });
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| this.submit_manage(cx));
    });
    重画(&mut vcx);
    assert_eq!(team.issue(issue.id).unwrap().parent, Some(target.id));

    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.open_manage(ManageKind::Parent, Some(issue.id.to_string()), cx);
            let form = this.manage.as_mut().unwrap();
            form.prefill.name = "none".into();
            form.filled = false;
        });
    });
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| this.submit_manage(cx));
    });
    重画(&mut vcx);
    assert_eq!(team.issue(issue.id).unwrap().parent, None);
}

#[gpui_kit::test]
fn 任务详情能改负责人并清空(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let issue = team.create_issue(NewIssue::new("待指派")).unwrap();
    let member = team
        .create_member("小王", Some("wang@example.com".into()), teamai_core::org::Role::Member)
        .unwrap();
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.selected = Some(issue.id);
            this.detail_tab = crate::DetailTab::Detail;
            this.reload();
            cx.notify();
        });
    });
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.assign_assignee(issue.id, Some(member.id));
            cx.notify();
        });
    });
    assert_eq!(team.issue(issue.id).unwrap().assignee, Some(member.id));
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.assign_assignee(issue.id, None);
            cx.notify();
        });
    });
    assert_eq!(team.issue(issue.id).unwrap().assignee, None);
}

#[gpui_kit::test]
fn 自定义属性可在桌面新建编辑并设置任务值(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let issue_id = vcx.update(|_, cx| wb.read(cx).issues[0].id);
    重画(&mut vcx);

    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.open_manage(ManageKind::Property, None, cx);
            let form = this.manage.as_mut().unwrap();
            form.prefill.name = "严重度".into();
            form.prefill.sub = "select".into();
            form.prefill.text = "问题级别".into();
            form.prefill.extra_a = "Critical:#ff0000, Major".into();
            form.filled = false;
        });
    });
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| this.submit_manage(cx));
    });
    重画(&mut vcx);

    let prop = team
        .properties(true)
        .unwrap()
        .into_iter()
        .find(|prop| prop.name == "严重度")
        .expect("属性应已创建");
    assert_eq!(prop.config.options.len(), 2);
    assert_eq!(prop.config.options[0].name, "Critical");
    assert_eq!(prop.config.options[0].color, "#ff0000");
    assert_eq!(prop.config.options[1].color, "#6b7280");
    assert_eq!(prop.description, "问题级别");

    // 重新打开编辑时带出当前类型与选项，改名后选项编号保持不变。
    let original_option_id = prop.config.options[0].id.clone();
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.open_manage(
                ManageKind::Property,
                Some(prop.id.to_string()),
                cx,
            );
            let form = this.manage.as_ref().unwrap();
            assert_eq!(form.prefill.name, "严重度");
            assert_eq!(form.prefill.sub, "select");
            assert_eq!(
                form.prefill.extra_a,
                "Critical:#ff0000, Major:#6b7280"
            );
        });
    });
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, _cx| {
            let form = this.manage.as_mut().unwrap();
            form.prefill.name = "优先级等级".into();
            form.filled = false;
        });
    });
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| this.submit_manage(cx));
    });
    重画(&mut vcx);
    let renamed = team
        .properties(true)
        .unwrap()
        .into_iter()
        .find(|item| item.id == prop.id)
        .unwrap();
    assert_eq!(renamed.name, "优先级等级");
    assert_eq!(renamed.config.options[0].id, original_option_id);

    // 任务详情设置属性值：表单输入用可读选项名，保存后存选项编号。
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.open_manage(
                ManageKind::PropertyValue,
                Some(format!("{}|{}", issue_id, prop.id)),
                cx,
            );
            let form = this.manage.as_mut().unwrap();
            assert_eq!(form.prefill.sub, "优先级等级");
            assert_eq!(form.prefill.name, "");
            form.prefill.name = "Major".into();
            form.filled = false;
        });
    });
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| this.submit_manage(cx));
    });
    重画(&mut vcx);
    let stored = team.issue(issue_id).unwrap().properties;
    let major_id = renamed.config.options[1].id.clone();
    assert_eq!(stored.get(&prop.id), Some(&serde_json::json!(major_id)));

    // 再次打开时，输入框带出当前选项名而不是内部编号。
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.open_manage(
                ManageKind::PropertyValue,
                Some(format!("{}|{}", issue_id, prop.id)),
                cx,
            );
            let form = this.manage.as_ref().unwrap();
            assert_eq!(form.prefill.name, "Major");
        });
    });
    重画(&mut vcx);

    // 清除与归档。
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.clear_issue_property_ui(issue_id, prop.id);
            cx.notify();
        });
    });
    assert!(team
        .issue(issue_id)
        .unwrap()
        .properties
        .get(&prop.id)
        .is_none());
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.set_property_archived_ui(prop.id, true);
            cx.notify();
        });
    });
    assert!(!team.properties(false).unwrap().iter().any(|p| p.id == prop.id));
    assert!(team
        .properties(true)
        .unwrap()
        .iter()
        .any(|p| p.id == prop.id && p.archived));
}

#[gpui_kit::test]
fn 看板能按自定义属性排序(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let prop = team
        .create_property(teamai_core::property::IssueProperty::new(
            team.workspace().id,
            "评分",
            teamai_core::property::PropertyType::Number,
        ))
        .unwrap();
    let low = team.create_issue(NewIssue::new("低分")).unwrap();
    let high = team.create_issue(NewIssue::new("高分")).unwrap();
    team.set_issue_property(low.id, prop.id, serde_json::json!(2))
        .unwrap();
    team.set_issue_property(high.id, prop.id, serde_json::json!(9))
        .unwrap();
    let state_id = low.state_id;

    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.issue_sort = teamai_store::IssueSort::Property(prop.id);
            let items = this.board_items(state_id, cx);
            let titles: Vec<&str> = items.iter().map(|i| i.title.as_str()).collect();
            let low_at = titles.iter().position(|t| *t == "低分").unwrap();
            let high_at = titles.iter().position(|t| *t == "高分").unwrap();
            assert!(low_at < high_at, "{titles:?}");
            let missing_at = titles
                .iter()
                .position(|t| *t == "写一个测试用例")
                .unwrap();
            assert!(high_at < missing_at, "没有值的任务应排在最后：{titles:?}");
            cx.notify();
        });
    });
    重画(&mut vcx);
}

#[gpui_kit::test]
fn 看板侧栏能按自定义属性筛选(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let mut prop = teamai_core::property::IssueProperty::new(
        team.workspace().id,
        "严重度",
        teamai_core::property::PropertyType::Select,
    );
    prop.config = teamai_core::property::PropertyConfig {
        options: ["Critical", "Major"]
            .into_iter()
            .map(|name| teamai_core::property::PropertyOption {
                id: String::new(),
                name: name.into(),
                color: "#6b7280".into(),
            })
            .collect(),
    };
    let prop = team.create_property(prop).unwrap();
    let critical = team.create_issue(NewIssue::new("紧急任务")).unwrap();
    let major = team.create_issue(NewIssue::new("普通任务")).unwrap();
    team.set_issue_property(critical.id, prop.id, serde_json::json!("Critical"))
        .unwrap();
    team.set_issue_property(major.id, prop.id, serde_json::json!("Major"))
        .unwrap();
    重画(&mut vcx);
    let critical_option = prop.config.options[0].id.clone();
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.filters.clear();
            this.filters
                .insert(format!("prop:{}:{}", prop.id, critical_option));
            let visible: Vec<String> = this
                .issues
                .iter()
                .filter(|issue| this.is_visible(issue, cx))
                .map(|issue| issue.title.clone())
                .collect();
            assert_eq!(visible, vec!["紧急任务".to_string()]);
            cx.notify();
        });
    });
    重画(&mut vcx);
}

#[gpui_kit::test]
fn 新建任务能带上子任务阶段(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let parent = team.create_issue(NewIssue::new("阶段父任务")).unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.open_compose(cx);
            this.create_issue(
                "阶段子任务".into(),
                String::new(),
                None,
                None,
                &format!("#{}", parent.number),
                Some(2),
            );
            cx.notify();
        })
    });
    重画(&mut vcx);
    let created = team
        .issues(&teamai_store::IssueFilter::default())
        .unwrap()
        .into_iter()
        .find(|issue| issue.title == "阶段子任务")
        .expect("应建出阶段子任务");
    assert_eq!(created.parent, Some(parent.id));
    assert_eq!(created.stage, Some(2));
}

#[gpui_kit::test]
fn 任务编辑模态能带出并修改阶段(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let parent = team.create_issue(NewIssue::new("阶段父任务")).unwrap();
    let mut new_child = NewIssue::new("阶段子任务");
    new_child.parent = Some(parent.id);
    new_child.stage = Some(1);
    let child = team.create_issue(new_child).unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.open_manage(ManageKind::Issue, Some(child.id.to_string()), cx);
        });
    });
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            let form = this.manage.as_ref().unwrap();
            assert_eq!(form.prefill.extra_c, "1", "编辑任务应带出当前阶段");
            let form = this.manage.as_mut().unwrap();
            form.prefill.extra_c = "2".into();
            form.filled = false;
            cx.notify();
        });
    });
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| this.submit_manage(cx));
    });
    重画(&mut vcx);
    assert_eq!(team.issue(child.id).unwrap().stage, Some(2));

    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.set_issue_stage_ui(child.id, None);
            cx.notify();
        });
    });
    assert_eq!(team.issue(child.id).unwrap().stage, None);
}

#[gpui_kit::test]
fn 保存视图能套用并渲染所有布局(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let me = team.me();
    let mut view = IssueView::new(
        team.workspace().id,
        me.id,
        "测试视图",
        IssueViewScopeType::Workspace,
        None,
    );
    view.query = serde_json::json!({"search": "测试", "openOnly": true});
    view.display = serde_json::json!({
        "viewMode": "list",
        "sortBy": "priority",
        "sortDirection": "desc",
        "grouping": "priority"
    });
    let saved = team.create_view(&me, view).expect("保存视图");

    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.apply_view(&saved.id.to_string(), cx);
        });
    });
    重画(&mut vcx);
    let (active, layout, sort, desc, grouping, visible) = vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            let visible = this
                .issues
                .iter()
                .filter(|issue| this.is_visible(issue, cx))
                .map(|issue| issue.title.clone())
                .collect::<Vec<_>>();
            (
                this.active_view_id.clone(),
                this.issue_layout,
                this.issue_sort,
                this.issue_sort_desc,
                this.view_grouping.clone(),
                visible,
            )
        })
    });
    assert_eq!(active.as_deref(), Some(saved.id.to_string().as_str()));
    assert_eq!(layout, IssueLayout::List);
    assert_eq!(sort, teamai_store::IssueSort::Priority);
    assert!(desc, "sortDirection=desc 应反转排序");
    assert_eq!(grouping.as_deref(), Some("priority"));
    assert_eq!(visible, vec!["写一个测试用例".to_string()]);

    vcx.update(|_, cx| {
        wb.update(cx, |this, _| {
            this.reload();
        });
    });
    let (saved_count, preview_count, my_work_total) = vcx.update(|_, cx| {
        let wb = wb.read(cx);
        (
            wb.saved_views.len(),
            wb.view_previews.len(),
            wb.view_previews
                .get("my_work")
                .map(|preview| preview.total)
                .unwrap_or(-1),
        )
    });
    assert_eq!(saved_count, 1, "刷新应带出保存视图");
    assert_eq!(preview_count, 6, "5 个内置视图 + 1 个保存视图都应有预览");
    assert_eq!(my_work_total, 0, "未指派任务不应出现在我的任务预览里");

    for layout in IssueLayout::all() {
        vcx.update(|_, cx| {
            wb.update(cx, |this, _| {
                this.issue_layout = layout;
            });
        });
        重画(&mut vcx);
    }
}

#[gpui_kit::test]
fn 内置视图套用与保存当前设置(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let me = team.me().id;
    let mut mine = NewIssue::new("我的高优任务");
    mine.assignee = Some(me);
    team.create_issue(mine).expect("建指派给我的任务");
    重画(&mut vcx);

    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.apply_view("my_work", cx);
        });
    });
    重画(&mut vcx);
    let (active, visible, assigned_filter, preview_total) = vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            let visible = this
                .issues
                .iter()
                .filter(|issue| this.is_visible(issue, cx))
                .map(|issue| issue.title.clone())
                .collect::<Vec<_>>();
            (
                this.active_view_id.clone(),
                visible,
                this.filters.contains(&format!("as:{me}")),
                this.view_previews
                    .get("my_work")
                    .map(|preview| preview.total)
                    .unwrap_or(-1),
            )
        })
    });
    assert_eq!(active.as_deref(), Some("my_work"));
    assert_eq!(visible, vec!["我的高优任务".to_string()]);
    assert!(assigned_filter, "我的任务应翻译成负责人筛选");
    assert_eq!(preview_total, 1);

    // 套用视图后改手动筛选会脱离视图；搜索、筛选、排序、布局都应被
    // 「保存当前为视图」预填进去。
    vcx.update(|_, cx| {
        wb.update(cx, |this, _| {
            this.pending_search = Some("高优".into());
            this.issue_layout = IssueLayout::Table;
            this.issue_sort = teamai_store::IssueSort::Priority;
            this.issue_sort_desc = true;
            this.toggle_filter("pr:high");
        });
    });
    重画(&mut vcx);
    let (kind, prefill, active, ids) = vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.open_save_view(cx);
            let form = this.manage.as_ref().expect("保存视图表单");
            (
                form.kind,
                form.prefill.clone(),
                this.active_view_id.clone(),
                this.view_issue_ids.clone(),
            )
        })
    });
    assert!(matches!(kind, ManageKind::View));
    assert!(active.is_none(), "手动改筛选应脱离活跃视图");
    assert!(ids.is_none(), "手动改筛选应清掉精确匹配集合");
    let query: serde_json::Value = serde_json::from_str(&prefill.text).expect("query JSON");
    assert_eq!(query["search"], "高优");
    assert_eq!(query["assigneeFilters"][0], me.to_string());
    assert_eq!(query["priorityFilters"][0], "high");
    let display: serde_json::Value =
        serde_json::from_str(&prefill.extra_d).expect("display JSON");
    assert_eq!(display["viewMode"], "table");
    assert_eq!(display["sortBy"], "priority");
    assert_eq!(display["sortDirection"], "desc");

    // 真正提交表单，确认桌面端创建的视图落库并且保留刚才捕获的条件。
    vcx.update(|_, cx| {
        wb.update(cx, |this, _| {
            let form = this.manage.as_mut().expect("保存视图表单");
            form.prefill.name = "我的表格视图".into();
            form.filled = false;
        });
    });
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| this.submit_manage(cx));
    });
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, _| this.reload());
    });
    let saved = vcx.update(|_, cx| wb.read(cx).saved_views.clone());
    let view = saved
        .iter()
        .find(|view| view.name == "我的表格视图")
        .expect("桌面端保存的视图应出现在列表里");
    assert_eq!(view.query["search"], "高优");
    assert_eq!(view.query["priorityFilters"][0], "high");
    assert_eq!(view.query["assigneeFilters"][0], me.to_string());
    assert_eq!(view.display["viewMode"], "table");
    assert_eq!(view.display["sortBy"], "priority");
    assert_eq!(view.display["sortDirection"], "desc");
}

#[gpui_kit::test]
fn 列表和表格可勾选批量编辑并撤销(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    team.create_issue(NewIssue::new("批量编辑目标")).expect("建第二个任务");
    let issues = team
        .issues(&teamai_store::IssueFilter::default())
        .expect("读任务");
    let first = issues.iter().find(|i| i.title == "写一个测试用例").unwrap().id;
    let second = issues.iter().find(|i| i.title == "批量编辑目标").unwrap().id;
    let me = team.me().id;
    重画(&mut vcx);

    vcx.update(|_, cx| {
        wb.update(cx, |this, _| {
            this.toggle_batch_select(first);
            this.toggle_batch_select(second);
        });
    });
    for layout in [IssueLayout::List, IssueLayout::Table] {
        let selected = vcx.update(|_, cx| {
            wb.update(cx, |this, cx| {
                this.issue_layout = layout;
                cx.notify();
                this.batch_selected.len()
            })
        });
        assert_eq!(selected, 2, "{layout:?} 布局应保留勾选");
        重画(&mut vcx);
    }

    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| this.open_batch_edit(cx));
    });
    重画(&mut vcx);
    let kind = vcx.update(|_, cx| wb.read(cx).manage.as_ref().unwrap().kind);
    assert!(matches!(kind, ManageKind::BatchIssue));

    vcx.update(|_, cx| {
        wb.update(cx, |this, _| {
            let form = this.manage.as_mut().expect("批量编辑表单");
            form.prefill.name = "done".into();
            form.prefill.sub = "我".into();
            form.prefill.text = "high".into();
            form.prefill.extra_c = "2".into();
            form.filled = false;
        });
    });
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| this.submit_manage(cx));
    });
    重画(&mut vcx);

    for id in [first, second] {
        let issue = team.issue(id).unwrap();
        assert_eq!(issue.priority, teamai_core::issue::IssuePriority::High);
        assert_eq!(issue.assignee, Some(me));
        assert_eq!(issue.stage, Some(2));
        let state = team
            .states()
            .unwrap()
            .into_iter()
            .find(|state| state.id == issue.state_id)
            .unwrap();
        assert_eq!(state.category, StateCategory::Done);
    }
    let (selected, last_batch) = vcx.update(|_, cx| {
        let wb = wb.read(cx);
        (wb.batch_selected.len(), wb.last_batch.clone())
    });
    assert_eq!(selected, 0, "提交后应清空勾选");
    assert!(last_batch.is_some(), "提交后应留下可撤销的批次");

    vcx.update(|_, cx| {
        wb.update(cx, |this, _| this.undo_last_batch());
    });
    重画(&mut vcx);
    for id in [first, second] {
        let issue = team.issue(id).unwrap();
        assert_eq!(issue.priority, teamai_core::issue::IssuePriority::None);
        assert_eq!(issue.assignee, None);
        assert_eq!(issue.stage, None);
        let state = team
            .states()
            .unwrap()
            .into_iter()
            .find(|state| state.id == issue.state_id)
            .unwrap();
        assert_eq!(state.category, StateCategory::Todo);
    }
    assert!(vcx.update(|_, cx| wb.read(cx).last_batch.is_none()));
}

#[gpui_kit::test]
fn 详情可订阅任务并清理已读收件箱(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    重画(&mut vcx);
    let issue_id = vcx
        .update(|_, cx| wb.read(cx).selected)
        .expect("默认选中任务");
    let owner = team.me();
    assert!(
        vcx.update(|_, cx| wb.read(cx).selected_subscribed),
        "创建者默认订阅任务"
    );
    assert_eq!(vcx.update(|_, cx| wb.read(cx).selected_subscribers.len()), 1);

    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.toggle_issue_subscription_ui(issue_id, cx);
        });
    });
    重画(&mut vcx);
    assert!(!team.is_issue_subscribed(&owner, issue_id).unwrap());
    assert!(!vcx.update(|_, cx| wb.read(cx).selected_subscribed));

    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.toggle_issue_subscription_ui(issue_id, cx);
        });
    });
    重画(&mut vcx);
    assert!(team.is_issue_subscribed(&owner, issue_id).unwrap());
    assert!(vcx.update(|_, cx| wb.read(cx).selected_subscribed));

    let read = teamai_core::collab::InboxItem::new(
        team.workspace().id,
        owner.id,
        teamai_core::collab::InboxKind::Subscribed,
        "已读通知",
    );
    let unread = teamai_core::collab::InboxItem::new(
        team.workspace().id,
        owner.id,
        teamai_core::collab::InboxKind::Mentioned,
        "未读通知",
    );
    team.store().insert_inbox(&read).unwrap();
    team.store().insert_inbox(&unread).unwrap();
    team.mark_inbox_read(read.id).unwrap();
    vcx.update(|_, cx| {
        wb.update(cx, |this, _| this.reload());
    });
    重画(&mut vcx);
    assert_eq!(vcx.update(|_, cx| wb.read(cx).inbox.len()), 2);

    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| this.clear_read_inbox_ui(cx));
    });
    重画(&mut vcx);
    let remaining = vcx.update(|_, cx| wb.read(cx).inbox.clone());
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].id, unread.id);
}

#[gpui_kit::test]
fn 设置页可新建与删除状态列(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.open_manage(ManageKind::State, None, cx);
            let form = this.manage.as_mut().unwrap();
            form.prefill.name = "评审中".into();
            form.prefill.sub = "#123456".into();
            form.prefill.extra_a = "in_review".into();
            form.filled = false;
        });
    });
    重画(&mut vcx);
    vcx.update(|_, cx| wb.update(cx, |this, cx| this.submit_manage(cx)));
    重画(&mut vcx);
    let created = team
        .states()
        .unwrap()
        .into_iter()
        .find(|state| state.name == "评审中")
        .expect("应保存新状态列");
    assert_eq!(created.category, teamai_core::workflow::StateCategory::InReview);
    assert_eq!(created.color, "#123456");
    let notice = vcx
        .update(|_, cx| wb.read(cx).notice.clone())
        .unwrap_or_default();
    assert!(notice.contains("状态列已新建"), "{notice}");
    assert!(
        vcx.update(|_, cx| wb
            .read(cx)
            .states
            .iter()
            .any(|state| state.id == created.id))
    );

    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.delete_state(created.id);
            cx.notify();
        });
    });
    重画(&mut vcx);
    assert!(
        team.states()
            .unwrap()
            .into_iter()
            .all(|state| state.id != created.id)
    );
    let notice = vcx
        .update(|_, cx| wb.read(cx).notice.clone())
        .unwrap_or_default();
    assert!(notice.contains("已删除状态列"), "{notice}");

    // 最后一个类别状态不能删，错误要留在提示里。
    let backlog = team
        .states()
        .unwrap()
        .into_iter()
        .find(|state| state.category == teamai_core::workflow::StateCategory::Backlog)
        .unwrap();
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.delete_state(backlog.id);
            cx.notify();
        });
    });
    重画(&mut vcx);
    assert!(
        team.states()
            .unwrap()
            .into_iter()
            .any(|state| state.id == backlog.id)
    );
    let notice = vcx
        .update(|_, cx| wb.read(cx).notice.clone())
        .unwrap_or_default();
    assert!(notice.contains("删除状态列失败"), "{notice}");
}

#[gpui_kit::test]
fn 项目设置可配置重置工作流并预填(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let defaults = team.states().unwrap();
    let mut base = std::collections::HashMap::new();
    for state in &defaults {
        base.entry(state.category).or_insert(state.id);
    }
    let custom_todo = team
        .create_workflow_state(
            "自定义排队",
            teamai_core::workflow::StateCategory::Todo,
            None,
        )
        .unwrap();
    let custom_done = team
        .create_workflow_state(
            "自定义完成",
            teamai_core::workflow::StateCategory::Done,
            None,
        )
        .unwrap();
    let project = team.projects().unwrap().into_iter().next().unwrap();
    let ids = vec![
        base[&teamai_core::workflow::StateCategory::Backlog],
        custom_todo.id,
        base[&teamai_core::workflow::StateCategory::InProgress],
        base[&teamai_core::workflow::StateCategory::InReview],
        custom_done.id,
        base[&teamai_core::workflow::StateCategory::Cancelled],
    ];
    let names = team
        .set_project_workflow(project.id, &ids)
        .unwrap()
        .states
        .iter()
        .map(|state| state.name.clone())
        .collect::<Vec<_>>()
        .join(",");
    重画(&mut vcx);

    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.open_manage(ManageKind::Project, Some(project.id.to_string()), cx);
            let form = this.manage.as_mut().unwrap();
            assert_eq!(form.prefill.extra_c, names);
            form.prefill.extra_c.clear();
            form.filled = false;
        });
    });
    重画(&mut vcx);
    vcx.update(|_, cx| wb.update(cx, |this, cx| this.submit_manage(cx)));
    重画(&mut vcx);
    assert!(!team.project_workflow_info(project.id).unwrap().custom);

    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.open_manage(ManageKind::Project, Some(project.id.to_string()), cx);
            let form = this.manage.as_mut().unwrap();
            form.prefill.extra_c = names.clone();
            form.filled = false;
        });
    });
    重画(&mut vcx);
    vcx.update(|_, cx| wb.update(cx, |this, cx| this.submit_manage(cx)));
    重画(&mut vcx);
    let workflow = team.project_workflow_info(project.id).unwrap();
    assert!(workflow.custom);
    assert_eq!(
        workflow
            .states
            .iter()
            .map(|state| state.name.clone())
            .collect::<Vec<_>>()
            .join(","),
        names
    );

    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.open_manage(ManageKind::Project, None, cx);
            let form = this.manage.as_mut().unwrap();
            form.prefill.name = "流程项目".into();
            form.prefill.sub = "FLOW".into();
            form.prefill.extra_c = names.clone();
            form.filled = false;
        });
    });
    重画(&mut vcx);
    vcx.update(|_, cx| wb.update(cx, |this, cx| this.submit_manage(cx)));
    重画(&mut vcx);
    let created = team
        .projects()
        .unwrap()
        .into_iter()
        .find(|item| item.key == "FLOW")
        .expect("应保存新项目");
    let workflow = team.project_workflow_info(created.id).unwrap();
    assert!(workflow.custom);
    assert_eq!(
        workflow
            .states
            .iter()
            .map(|state| state.name.clone())
            .collect::<Vec<_>>()
            .join(","),
        names
    );
}

#[gpui_kit::test]
fn 新建任务标题可留空并由描述生成(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    重画(&mut vcx);
    vcx.update(|window, cx| {
        wb.update(cx, |this, cx| {
            this.open_compose(cx);
            let body = this.new_body.clone().expect("描述输入框");
            body.update(cx, |state, cx| {
                state.set_value("自动生成标题", window, cx);
            });
            this.submit_new(cx);
        });
    });
    重画(&mut vcx);
    let created = team
        .issues(&teamai_store::IssueFilter::default())
        .unwrap()
        .into_iter()
        .find(|issue| issue.title == "自动生成标题")
        .expect("应自动生成标题并创建任务");
    assert_eq!(created.body, "");
    assert!(
        !vcx.update(|_, cx| wb.read(cx).composing),
        "普通创建成功后应关闭弹窗"
    );
}

#[gpui_kit::test]
fn 新建任务可带自定义属性与状态(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let prop = team
        .create_property(teamai_core::property::IssueProperty::new(
            team.workspace().id,
            "环境",
            teamai_core::property::PropertyType::Text,
        ))
        .unwrap();
    let in_progress = team
        .states()
        .unwrap()
        .into_iter()
        .find(|state| state.category == StateCategory::InProgress)
        .unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.open_compose(cx);
            cx.notify();
        });
    });
    重画(&mut vcx);
    vcx.update(|window, cx| {
        wb.update(cx, |this, cx| {
            let title = this.new_title.clone().expect("标题输入框");
            title.update(cx, |state, cx| {
                state.set_value("带属性任务", window, cx);
            });
            let input = this
                .new_properties
                .get(&prop.id)
                .cloned()
                .expect("应给启用的自定义属性创建输入框");
            input.update(cx, |state, cx| {
                state.set_value("生产", window, cx);
            });
            this.new_state = Some(in_progress.id);
            this.submit_new(cx);
        });
    });
    重画(&mut vcx);
    let created = team
        .issues(&teamai_store::IssueFilter::default())
        .unwrap()
        .into_iter()
        .find(|issue| issue.title == "带属性任务")
        .expect("应创建任务");
    assert_eq!(created.state_id, in_progress.id);
    assert_eq!(created.properties.get(&prop.id), Some(&serde_json::json!("生产")));
    assert!(!vcx.update(|_, cx| wb.read(cx).composing));
}

#[gpui_kit::test]
fn 新建任务失败会保留草稿(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let prop = team
        .create_property(teamai_core::property::IssueProperty::new(
            team.workspace().id,
            "评分",
            teamai_core::property::PropertyType::Number,
        ))
        .unwrap();
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.open_compose(cx);
            cx.notify();
        });
    });
    重画(&mut vcx);
    vcx.update(|window, cx| {
        wb.update(cx, |this, cx| {
            let title = this.new_title.clone().expect("标题输入框");
            title.update(cx, |state, cx| {
                state.set_value("保留草稿", window, cx);
            });
            let input = this.new_properties.get(&prop.id).cloned().expect("属性输入框");
            input.update(cx, |state, cx| {
                state.set_value("不是数字", window, cx);
            });
            this.submit_new(cx);
        });
    });
    重画(&mut vcx);
    let (composing, title, prop_value, notice) = vcx.update(|_, cx| {
        let this = wb.read(cx);
        (
            this.composing,
            this.new_title
                .as_ref()
                .map(|s| s.read(cx).value().to_string())
                .unwrap_or_default(),
            this.new_properties
                .get(&prop.id)
                .map(|s| s.read(cx).value().to_string())
                .unwrap_or_default(),
            this.notice.clone().unwrap_or_default(),
        )
    });
    assert!(composing, "创建失败应保留弹窗");
    assert_eq!(title, "保留草稿");
    assert_eq!(prop_value, "不是数字");
    assert!(notice.contains("数字"), "{notice}");
    assert!(
        !team
            .issues(&teamai_store::IssueFilter::default())
            .unwrap()
            .iter()
            .any(|issue| issue.title == "保留草稿"),
        "失败时不应创建任务"
    );
}

#[gpui_kit::test]
fn 创建并继续保留选择并清空输入(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let project = team
        .create_project(teamai_core::project::Project::new(
            team.workspace().id,
            "连续创建项目",
            "LOOP",
        ))
        .unwrap();
    let in_progress = team
        .states()
        .unwrap()
        .into_iter()
        .find(|state| state.category == StateCategory::InProgress)
        .unwrap();
    let me = team.me().id;
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.open_compose(cx);
            this.new_project = Some(project.id);
            this.new_state = Some(in_progress.id);
            this.new_assignee = Some(me);
            cx.notify();
        });
    });
    重画(&mut vcx);
    vcx.update(|window, cx| {
        wb.update(cx, |this, cx| {
            let title = this.new_title.clone().expect("标题输入框");
            title.update(cx, |state, cx| {
                state.set_value("第一条", window, cx);
            });
            let body = this.new_body.clone().expect("描述输入框");
            body.update(cx, |state, cx| {
                state.set_value("正文", window, cx);
            });
            this.submit_new_continue(cx);
        });
    });
    重画(&mut vcx);
    let first = team
        .issues(&teamai_store::IssueFilter::default())
        .unwrap()
        .into_iter()
        .find(|issue| issue.title == "第一条")
        .expect("应创建第一条任务");
    assert_eq!(first.project_id, Some(project.id));
    assert_eq!(first.state_id, in_progress.id);
    assert_eq!(first.assignee, Some(me));
    let (composing, kept_project, kept_state, kept_assignee, title, body) = vcx.update(|_, cx| {
        let this = wb.read(cx);
        (
            this.composing,
            this.new_project,
            this.new_state,
            this.new_assignee,
            this.new_title
                .as_ref()
                .map(|s| s.read(cx).value().to_string())
                .unwrap_or_default(),
            this.new_body
                .as_ref()
                .map(|s| s.read(cx).value().to_string())
                .unwrap_or_default(),
        )
    });
    assert!(composing, "创建并继续后弹窗应保持打开");
    assert_eq!(kept_project, Some(project.id));
    assert_eq!(kept_state, Some(in_progress.id));
    assert_eq!(kept_assignee, Some(me));
    assert_eq!(title, "", "标题应在新一轮中清空");
    assert_eq!(body, "", "描述应在新一轮中清空");
}

#[gpui_kit::test]
fn 切换项目会清理不属于工作流的状态(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let defaults = team.states().unwrap();
    let base = |category: StateCategory| {
        defaults
            .iter()
            .find(|state| state.category == category)
            .unwrap()
            .id
    };
    let a_done = team
        .create_workflow_state("A 完成", StateCategory::Done, None)
        .unwrap();
    let b_done = team
        .create_workflow_state("B 完成", StateCategory::Done, None)
        .unwrap();
    let workflow = |done: teamai_core::ids::StateId| {
        vec![
            base(StateCategory::Backlog),
            base(StateCategory::Todo),
            base(StateCategory::InProgress),
            base(StateCategory::InReview),
            done,
            base(StateCategory::Cancelled),
        ]
    };
    let project_a = team
        .create_project(teamai_core::project::Project::new(
            team.workspace().id,
            "项目 A",
            "PA",
        ))
        .unwrap();
    let project_b = team
        .create_project(teamai_core::project::Project::new(
            team.workspace().id,
            "项目 B",
            "PB",
        ))
        .unwrap();
    team.set_project_workflow(project_a.id, &workflow(a_done.id))
        .unwrap();
    team.set_project_workflow(project_b.id, &workflow(b_done.id))
        .unwrap();
    重画(&mut vcx);

    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.select_new_project(Some(project_a.id));
            this.new_state = Some(a_done.id);
            assert!(
                this.compose_states().iter().any(|state| state.id == a_done.id),
                "项目 A 的工作流状态应可选"
            );
            this.select_new_project(Some(project_b.id));
            assert_eq!(this.new_state, None, "切到项目 B 后应清掉 A 专属状态");

            this.select_new_project(Some(project_a.id));
            this.open_compose_in_state(b_done.id, cx);
            assert_eq!(this.new_state, Some(b_done.id));
            assert_eq!(
                this.new_project, None,
                "从看板列头新建不属于当前项目工作流的状态时应取消项目筛选"
            );
        });
    });
}

#[gpui_kit::test]
fn 看板列头新建会预选状态(cx: &mut TestAppContext) {
    let (_team, wb, mut vcx, _rt) = 起工作台(cx);
    let in_progress = vcx.update(|_, cx| {
        wb.read(cx)
            .states
            .iter()
            .find(|state| state.category == StateCategory::InProgress)
            .map(|state| state.id)
            .expect("应有进行中状态")
    });
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| this.open_compose_in_state(in_progress, cx));
    });
    重画(&mut vcx);
    let (composing, state) = vcx.update(|_, cx| {
        let this = wb.read(cx);
        (this.composing, this.new_state)
    });
    assert!(composing);
    assert_eq!(state, Some(in_progress));
}

#[gpui_kit::test]
fn 详情新建子任务会预填项目与负责人(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    let project = team
        .create_project(teamai_core::project::Project::new(
            team.workspace().id,
            "子任务项目",
            "SUB",
        ))
        .unwrap();
    let me = team.me().id;
    let parent = team
        .create_issue(
            NewIssue::new("带上下文父任务")
                .project(project.id)
                .assignee(me),
        )
        .unwrap();
    let agent = team
        .create_agent(Agent::new(team.workspace().id, "小码", "mcode"))
        .unwrap();
    let agent_member = team
        .members()
        .unwrap()
        .into_iter()
        .find(|member| member.agent_id == Some(agent.id))
        .expect("智能体对应成员");
    let agent_parent = team
        .create_issue(NewIssue::new("智能体父任务").assignee(agent_member.id))
        .unwrap();
    重画(&mut vcx);

    let (new_project, new_assignee, new_agent) = vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.reload();
            this.open_subtask_compose(parent.id, cx);
            (this.new_project, this.new_assignee, this.new_agent)
        })
    });
    assert_eq!(new_project, Some(project.id), "应预填父任务项目");
    assert_eq!(new_assignee, Some(me), "应预填人类负责人");
    assert_eq!(new_agent, None);

    let (new_assignee, new_agent) = vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.open_subtask_compose(agent_parent.id, cx);
            (this.new_assignee, this.new_agent)
        })
    });
    assert_eq!(new_assignee, None);
    assert_eq!(new_agent, Some(agent.id), "应预填智能体负责人");
}

#[gpui_kit::test]
fn 任务附件能上传删除并渲染交付物标签(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    重画(&mut vcx);
    let issue_id = vcx
        .update(|_, cx| wb.read(cx).selected)
        .expect("看板应默认选中一个任务");
    let n = 计数器.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "teamai-ui-attach-{}-{n}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let first = dir.join("说明.txt");
    let second = dir.join("清单.md");
    std::fs::write(&first, "任务说明正文").unwrap();
    std::fs::write(&second, "# 清单\n").unwrap();

    let input = vcx
        .update(|_, cx| wb.read(cx).attachment_path.clone())
        .expect("附件路径输入框应已创建");
    let raw = format!("{},{}", first.display(), second.display());
    vcx.update(|window, cx| {
        input.update(cx, |state, cx| state.set_value(raw, window, cx));
    });
    重画(&mut vcx);
    vcx.update(|window, cx| {
        wb.update(cx, |this, cx| this.upload_issue_attachments(window, cx));
    });
    重画(&mut vcx);

    let list = team.attachments(issue_id).unwrap();
    assert_eq!(list.len(), 2, "应上传两个任务描述附件");
    assert_eq!(list[0].filename, "说明.txt");
    assert_eq!(
        team.attachment_data(list[0].id).unwrap(),
        "任务说明正文".as_bytes()
    );
    assert_eq!(
        vcx.update(|_, cx| wb.read(cx).attachments.len()),
        2,
        "工作台应刷新附件列表"
    );
    let cleared = vcx.update(|_, cx| {
        wb.read(cx)
            .attachment_path
            .clone()
            .map(|state| state.read(cx).value().to_string())
            .unwrap_or_default()
    });
    assert_eq!(cleared, "", "上传后应清空路径输入");

    vcx.update(|_, cx| {
        wb.update(cx, |this, _cx| {
            this.detail_tab = crate::DetailTab::Files;
        });
    });
    重画(&mut vcx);

    let first_id = list[0].id;
    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| this.delete_attachment_ui(first_id, cx));
    });
    重画(&mut vcx);
    assert_eq!(team.attachments(issue_id).unwrap().len(), 1);
    assert_eq!(
        vcx.update(|_, cx| wb.read(cx).attachments.len()),
        1,
        "删除后列表应同步刷新"
    );
    let notice = vcx.update(|_, cx| wb.read(cx).notice.clone()).unwrap_or_default();
    assert!(notice.contains("已删除附件"), "实际提示：{notice}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
fn 评论附件形成交付物版本并能切换标签(cx: &mut TestAppContext) {
    let (team, wb, mut vcx, _rt) = 起工作台(cx);
    重画(&mut vcx);
    let issue_id = vcx
        .update(|_, cx| wb.read(cx).selected)
        .expect("看板应默认选中一个任务");
    let n = 计数器.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "teamai-ui-deliverable-{}-{n}",
        std::process::id()
    ));
    std::fs::create_dir_all(dir.join("drafts")).unwrap();
    std::fs::create_dir_all(dir.join("final")).unwrap();
    let draft = dir.join("drafts").join("report.txt");
    let final_report = dir.join("final").join("report.txt");
    std::fs::write(&draft, "draft report v1\n").unwrap();
    std::fs::write(&final_report, "final report v2\n").unwrap();

    for (body, path) in [("先交初稿", &draft), ("更新终稿", &final_report)] {
        let comment = vcx
            .update(|_, cx| wb.read(cx).comment_box.clone())
            .expect("评论框应已创建");
        let attach = vcx
            .update(|_, cx| wb.read(cx).comment_attachment_path.clone())
            .expect("评论附件输入框应已创建");
        let raw = path.display().to_string();
        vcx.update(|window, cx| {
            comment.update(cx, |state, cx| state.set_value(body, window, cx));
            attach.update(cx, |state, cx| state.set_value(raw, window, cx));
        });
        重画(&mut vcx);
        vcx.update(|window, cx| {
            wb.update(cx, |this, cx| this.submit_comment(window, cx));
        });
        重画(&mut vcx);
    }

    let comments = team.comments(issue_id, 10).unwrap();
    assert_eq!(comments.len(), 2, "两条评论都应保存");
    let deliverables = team.deliverables(issue_id).unwrap();
    assert_eq!(deliverables.len(), 1, "同名同类型应归并为一个交付物");
    assert_eq!(deliverables[0].latest_version, 2);
    assert_eq!(deliverables[0].versions.len(), 2);
    assert_eq!(
        vcx.update(|_, cx| wb.read(cx).deliverables.len()),
        1,
        "工作台应刷新交付物列表"
    );
    let latest_id = deliverables[0].versions[1].id;
    let first_version_id = deliverables[0].versions[0].id;
    assert_eq!(
        vcx.update(|_, cx| wb.read(cx).attachment_version(latest_id)),
        Some(2),
        "最新版本应显示为 v2"
    );

    vcx.update(|_, cx| {
        wb.update(cx, |this, _cx| {
            this.detail_tab = crate::DetailTab::Files;
        });
    });
    重画(&mut vcx);
    vcx.update(|_, cx| {
        wb.update(cx, |this, _cx| {
            this.detail_tab = crate::DetailTab::Comment;
        });
    });
    重画(&mut vcx);

    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| this.delete_attachment_ui(first_version_id, cx));
    });
    重画(&mut vcx);
    let deliverables = team.deliverables(issue_id).unwrap();
    assert_eq!(deliverables[0].latest_version, 1, "删除旧版本后应只剩一版");
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
fn 全局快捷键能切换视图新建任务并搜索(cx: &mut TestAppContext) {
    let (_team, wb, mut vcx, _rt) = 起工作台(cx);
    重画(&mut vcx);

    for (keys, expected) in [
        ("ctrl-2", View::Inbox),
        ("ctrl-3", View::Chat),
        ("ctrl-5", View::Agents),
        ("ctrl-6", View::Settings),
        ("ctrl-1", View::Board),
    ] {
        vcx.simulate_keystrokes(keys);
        重画(&mut vcx);
        assert_eq!(
            vcx.update(|_, cx| wb.read(cx).view),
            expected,
            "{keys} 应切到 {expected:?}"
        );
    }

    vcx.simulate_keystrokes("ctrl-n");
    重画(&mut vcx);
    assert!(vcx.update(|_, cx| wb.read(cx).composing), "Ctrl+N 应打开新建任务");
    vcx.simulate_keystrokes("escape");
    重画(&mut vcx);
    assert!(!vcx.update(|_, cx| wb.read(cx).composing), "Esc 应关闭新建任务");
    assert!(vcx.update(|_, cx| wb.read(cx).selected.is_some()), "关闭弹层不应顺手收起详情");

    vcx.simulate_keystrokes("ctrl-k");
    重画(&mut vcx);
    assert_eq!(vcx.update(|_, cx| wb.read(cx).view), View::Search);
    // Ctrl+K 把焦点放到全局搜索框，后续输入应直接进入搜索框。
    vcx.simulate_input("关键字");
    重画(&mut vcx);
    let query = vcx
        .update(|_, cx| {
            wb.read(cx)
                .global_search_box
                .as_ref()
                .map(|input| input.read(cx).value().to_string())
        })
        .unwrap_or_default();
    assert_eq!(query, "关键字");
}

#[gpui_kit::test]
fn 快捷键面板与操作提示可开关且逐层关闭(cx: &mut TestAppContext) {
    let (_team, wb, mut vcx, _rt) = 起工作台(cx);
    重画(&mut vcx);

    vcx.simulate_keystrokes("ctrl-/");
    重画(&mut vcx);
    assert!(vcx.update(|_, cx| wb.read(cx).shortcuts_open), "应打开快捷键面板");
    vcx.simulate_keystrokes("ctrl-2");
    重画(&mut vcx);
    assert_eq!(
        vcx.update(|_, cx| wb.read(cx).view),
        View::Board,
        "面板打开时不应在背后切视图"
    );
    assert!(vcx.update(|_, cx| wb.read(cx).shortcuts_open));
    vcx.simulate_keystrokes("ctrl-/");
    重画(&mut vcx);
    assert!(!vcx.update(|_, cx| wb.read(cx).shortcuts_open), "再次按下应关闭面板");

    vcx.update(|_, cx| {
        wb.update(cx, |this, cx| {
            this.say("操作提示");
            cx.notify();
        });
    });
    vcx.simulate_keystrokes("ctrl-6");
    重画(&mut vcx);
    assert_eq!(vcx.update(|_, cx| wb.read(cx).view), View::Settings);
    assert_eq!(
        vcx.update(|_, cx| wb.read(cx).notice.clone()).as_deref(),
        Some("操作提示"),
        "提示应在其他视图也保留"
    );

    vcx.simulate_keystrokes("escape");
    重画(&mut vcx);
    assert!(vcx.update(|_, cx| wb.read(cx).notice.is_none()), "Esc 应先收起提示");
    assert_eq!(
        vcx.update(|_, cx| wb.read(cx).view),
        View::Settings,
        "收起提示不应切换视图"
    );

    vcx.simulate_keystrokes("ctrl-1");
    重画(&mut vcx);
    assert!(vcx.update(|_, cx| wb.read(cx).selected.is_some()));
    vcx.simulate_keystrokes("escape");
    重画(&mut vcx);
    assert!(
        vcx.update(|_, cx| wb.read(cx).selected.is_none()),
        "没有弹层时 Esc 应收起任务详情"
    );
}
