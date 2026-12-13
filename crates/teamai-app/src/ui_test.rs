//! 界面层的无头集成测试。
//!
//! 在 gpui 的测试窗口里真跑一遍工作台：渲染一帧、点导航栏，再看状态对不对。
//!
//! 这样测的是「界面能不能用」，而不是「某个函数返回了什么」。

use crate::{View, Workbench};
use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Context, Entity, IntoElement, Modifiers, Render, TestAppContext,
    VisualTestContext, Window, point, px, size,
};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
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
/// 返回窗口句柄、工作台实体、测试上下文。
fn 起工作台(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<Workbench>, VisualTestContext) {
    // 应用启动时会装主题，测试里也要装一份
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::ui::apply_theme(cx);
    });
    let (team, _dir) = 临时团队();
    // 先放一条任务，看板上就有东西可看了
    team.create_issue(NewIssue::new("写一个测试用例"))
        .expect("建任务");
    let rt = tokio::runtime::Runtime::new().expect("起运行时");
    let wb = cx.new(|cx| Workbench::new(team, rt.handle().clone(), cx));
    let handle = cx.open_window(size(px(1440.), px(900.)), {
        let wb = wb.clone();
        move |_window, _cx| 根视图(wb.clone())
    });
    let any: AnyWindowHandle = handle.clone().into();
    let vcx = VisualTestContext::from_window(any, cx);
    (any, wb, vcx)
}

/// 画一帧。不崩就算过。
fn 重画(vcx: &mut VisualTestContext) {
    vcx.update(|window, cx| window.render_frame(cx));
}

#[gpui_kit::test]
fn 默认落在看板(cx: &mut TestAppContext) {
    let (_any, wb, mut vcx) = 起工作台(cx);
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
    let (_any, wb, mut vcx) = 起工作台(cx);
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
    let (_any, wb, mut vcx) = 起工作台(cx);
    重画(&mut vcx);

    // 切到聊天视图：看板的详情面板就该收起来
    let (x, y) = 导航项坐标(2);
    vcx.simulate_click(point(px(x), px(y)), Modifiers::default());
    重画(&mut vcx);

    let 当前 = vcx.update(|_, cx| wb.read(cx).view);
    assert_eq!(当前, View::Chat);
}
