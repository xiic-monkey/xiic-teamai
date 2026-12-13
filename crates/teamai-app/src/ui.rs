//! 设计令牌：尺寸、间距、配色。
//!
//! 这里的每个常量都是「全局唯一来源」——视图层只从这里取值，
//! 同一个控件在不同页面就不会出现两套高度或两套颜色。
//!
//! 配色分两套：深色（默认）与浅色，语义完全一致，只是取值不同。
//! 应用启动时用 [`apply_theme`] 把它们写进 gpui 的主题，
//! 于是内置组件（按钮、输入框、菜单）也跟着换装。

use gpui_kit::component::Theme;
use gpui_kit::{App, Hsla, rgb};

/// 把 24 位色值转成应用统一用的 [`Hsla`]。
fn col(hex: u32) -> Hsla {
    Hsla::from(rgb(hex))
}

/// 同色但带透明度。用于淡底、淡描边这类弱化的层次。
fn soft(hex: u32, alpha: f32) -> Hsla {
    Hsla::from(rgb(hex)).alpha(alpha)
}

// ---------------------------------------------------------------- 尺寸

/// 左侧图标导航栏宽度（px）。
pub const RAIL_W: f32 = 56.;

/// 侧边栏宽度（px）。
pub const SIDEBAR_W: f32 = 268.;

/// 详情面板宽度（px）。
pub const DETAIL_W: f32 = 480.;

/// 看板单列宽度（px）。
pub const COLUMN_W: f32 = 284.;

/// 顶栏高度（px）。
pub const TOPBAR_H: f32 = 52.;

/// 单行输入框高度（px）。
pub const INPUT_H: f32 = 32.;

/// 卡片圆角（px）。
pub const RADIUS: f32 = 10.;

/// 面板圆角（px）。
pub const RADIUS_LG: f32 = 14.;

/// 头像直径（px）。
pub const AVATAR: f32 = 20.;

/// 状态圆点直径（px）。
pub const DOT: f32 = 8.;

/// 图标按钮尺寸（px）。
pub const ICON_BTN: f32 = 38.;

/// 多行输入框最小行数。
pub const BODY_MIN_ROWS: usize = 3;

/// 多行输入框最大行数。
pub const BODY_MAX_ROWS: usize = 10;

/// 评论输入框最小行数。
pub const COMMENT_MIN_ROWS: usize = 2;

/// 评论输入框最大行数。
pub const COMMENT_MAX_ROWS: usize = 6;

// ---------------------------------------------------------------- 间距

/// 极小间距（px）。
pub const SP_1: f32 = 4.;
/// 小间距（px）。
pub const SP_2: f32 = 6.;
/// 常规间距（px）。
pub const SP_3: f32 = 8.;
/// 元素间距（px）。
pub const SP_4: f32 = 12.;
/// 区块间距（px）。
pub const SP_5: f32 = 16.;
/// 大间距（px）。
pub const SP_6: f32 = 20.;
/// 面板内边距（px）。
pub const PAD_PANEL: f32 = 16.;

/// 列表行上下内边距（px）。
pub const PAD_ROW_Y: f32 = 8.;
/// 列表行左右内边距（px）。
pub const PAD_ROW_X: f32 = 12.;

/// 区块标题与内容之间的间距（px）。
pub const GAP_SECTION: f32 = 20.;

// ---------------------------------------------------------------- 配色

/// 深色主题的语义色。
pub mod dark {
    use super::{col, soft};
    use gpui_kit::Hsla;

    pub const BG: u32 = 0x0d0f13;
    pub const PANEL: u32 = 0x12151b;
    pub const PANEL_2: u32 = 0x171b23;
    pub const RAISED: u32 = 0x1d222c;
    pub const HOVER: u32 = 0x222834;
    pub const LINE: u32 = 0x242a35;
    pub const LINE_SOFT: u32 = 0x1c212a;
    pub const TEXT: u32 = 0xe7eaf0;
    pub const TEXT_2: u32 = 0xa2abbb;
    pub const TEXT_3: u32 = 0x6c7585;
    pub const ACCENT: u32 = 0x4c8dff;
    pub const OK: u32 = 0x3fb950;
    pub const WARN: u32 = 0xd99a2b;
    pub const DANGER: u32 = 0xf2555a;
    pub const NEUTRAL: u32 = 0x7d8797;

    pub fn accent_soft() -> Hsla {
        soft(ACCENT, 0.13)
    }
    pub fn accent_line() -> Hsla {
        soft(ACCENT, 0.42)
    }
    pub fn ok_soft() -> Hsla {
        soft(OK, 0.13)
    }
    pub fn warn_soft() -> Hsla {
        soft(WARN, 0.13)
    }
    pub fn danger_soft() -> Hsla {
        soft(DANGER, 0.13)
    }
    pub fn bg() -> Hsla {
        col(BG)
    }
}

/// 浅色主题的语义色。
pub mod light {
    use super::{col, soft};
    use gpui_kit::Hsla;

    pub const BG: u32 = 0xf6f7f9;
    pub const PANEL: u32 = 0xffffff;
    pub const PANEL_2: u32 = 0xfbfbfd;
    pub const RAISED: u32 = 0xffffff;
    pub const HOVER: u32 = 0xeef1f6;
    pub const LINE: u32 = 0xe2e6ee;
    pub const LINE_SOFT: u32 = 0xedeff4;
    pub const TEXT: u32 = 0x14181f;
    pub const TEXT_2: u32 = 0x5b6472;
    pub const TEXT_3: u32 = 0x8a93a3;
    pub const ACCENT: u32 = 0x2f6fe4;
    pub const OK: u32 = 0x1f883d;
    pub const WARN: u32 = 0xb4760f;
    pub const DANGER: u32 = 0xd13438;
    pub const NEUTRAL: u32 = 0x8a93a3;

    pub fn accent_soft() -> Hsla {
        soft(ACCENT, 0.09)
    }
    pub fn accent_line() -> Hsla {
        soft(ACCENT, 0.35)
    }
    pub fn ok_soft() -> Hsla {
        soft(OK, 0.10)
    }
    pub fn warn_soft() -> Hsla {
        soft(WARN, 0.12)
    }
    pub fn danger_soft() -> Hsla {
        soft(DANGER, 0.10)
    }
    pub fn bg() -> Hsla {
        col(BG)
    }
}

/// 语义色的一组取值。视图层拿它取颜色，不用每次自己判断明暗。
#[derive(Clone, Copy)]
pub struct Palette {
    pub bg: Hsla,
    pub panel: Hsla,
    pub panel_2: Hsla,
    pub raised: Hsla,
    pub hover: Hsla,
    pub line: Hsla,
    pub line_soft: Hsla,
    pub text: Hsla,
    pub text_2: Hsla,
    pub text_3: Hsla,
    pub accent: Hsla,
    pub accent_soft: Hsla,
    pub accent_line: Hsla,
    pub ok: Hsla,
    pub ok_soft: Hsla,
    pub warn: Hsla,
    pub warn_soft: Hsla,
    pub danger: Hsla,
    pub danger_soft: Hsla,
    pub neutral: Hsla,
}

impl Palette {
    /// 从当前主题推导出应用自己的语义色。
    pub fn from_theme(theme: &Theme) -> Self {
        if theme.is_dark() {
            Self {
                bg: dark::bg(),
                panel: col(dark::PANEL),
                panel_2: col(dark::PANEL_2),
                raised: col(dark::RAISED),
                hover: col(dark::HOVER),
                line: col(dark::LINE),
                line_soft: col(dark::LINE_SOFT),
                text: col(dark::TEXT),
                text_2: col(dark::TEXT_2),
                text_3: col(dark::TEXT_3),
                accent: col(dark::ACCENT),
                accent_soft: dark::accent_soft(),
                accent_line: dark::accent_line(),
                ok: col(dark::OK),
                ok_soft: dark::ok_soft(),
                warn: col(dark::WARN),
                warn_soft: dark::warn_soft(),
                danger: col(dark::DANGER),
                danger_soft: dark::danger_soft(),
                neutral: col(dark::NEUTRAL),
            }
        } else {
            Self {
                bg: col(light::BG),
                panel: col(light::PANEL),
                panel_2: col(light::PANEL_2),
                raised: col(light::RAISED),
                hover: col(light::HOVER),
                line: col(light::LINE),
                line_soft: col(light::LINE_SOFT),
                text: col(light::TEXT),
                text_2: col(light::TEXT_2),
                text_3: col(light::TEXT_3),
                accent: col(light::ACCENT),
                accent_soft: light::accent_soft(),
                accent_line: light::accent_line(),
                ok: col(light::OK),
                ok_soft: light::ok_soft(),
                warn: col(light::WARN),
                warn_soft: light::warn_soft(),
                danger: col(light::DANGER),
                danger_soft: light::danger_soft(),
                neutral: col(light::NEUTRAL),
            }
        }
    }
}

/// 把应用配色写进 gpui 主题。
///
/// 内置组件（按钮、输入框、下拉菜单）读的就是主题色，
/// 所以只改颜色不改结构，组件库与应用看起来就是一套东西。
pub fn apply_theme(cx: &mut App) {
    Theme::update(cx, |theme| {
        let dark = theme.is_dark();
        let bg = if dark {
            dark::bg()
        } else {
            col(light::BG)
        };
        let (accent, ok, warn, danger) = if dark {
            (
                col(dark::ACCENT),
                col(dark::OK),
                col(dark::WARN),
                col(dark::DANGER),
            )
        } else {
            (
                col(light::ACCENT),
                col(light::OK),
                col(light::WARN),
                col(light::DANGER),
            )
        };
        let (panel, line, text, text_2, text_3, hover) = if dark {
            (
                col(dark::PANEL),
                col(dark::LINE),
                col(dark::TEXT),
                col(dark::TEXT_2),
                col(dark::TEXT_3),
                col(dark::HOVER),
            )
        } else {
            (
                col(light::PANEL),
                col(light::LINE),
                col(light::TEXT),
                col(light::TEXT_2),
                col(light::TEXT_3),
                col(light::HOVER),
            )
        };

        theme.colors.background = bg;
        theme.colors.foreground = text;
        theme.colors.popover = panel;
        theme.colors.border = line;
        theme.colors.muted_foreground = text_3;
        theme.colors.secondary_foreground = text_2;
        theme.colors.sidebar = panel;
        theme.colors.sidebar_foreground = text;
        theme.colors.sidebar_border = line;
        theme.colors.list = panel;
        theme.colors.list_hover = hover;
        theme.colors.input = if dark {
            col(dark::PANEL_2)
        } else {
            col(light::PANEL_2)
        };

        // 主色与状态色：按钮、下拉、选中态都跟着走
        theme.colors.primary = accent;
        theme.colors.primary_foreground = if dark {
            col(0xffffff)
        } else {
            col(0xffffff)
        };
        theme.colors.primary_hover = accent;
        theme.colors.primary_active = accent;
        theme.colors.accent = accent;
        theme.colors.accent_foreground = text;
        theme.colors.success = ok;
        theme.colors.success_foreground = col(0xffffff);
        theme.colors.warning = warn;
        theme.colors.warning_foreground = col(0xffffff);
        theme.colors.danger = danger;
        theme.colors.danger_foreground = col(0xffffff);
        theme.colors.info = accent;
        theme.colors.info_foreground = col(0xffffff);
        theme.colors.link = accent;
        theme.colors.link_hover = accent;
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::component::{Theme, ThemeMode};

    #[test]
    fn 间距与尺寸令牌单调递增() {
        assert!(SP_1 < SP_2 && SP_2 < SP_3 && SP_3 < SP_4);
        assert!(SP_4 < SP_5 && SP_5 < SP_6);
        assert!(RADIUS < RADIUS_LG);
        assert!(INPUT_H < TOPBAR_H);
        assert!(DOT < AVATAR && AVATAR < ICON_BTN);
        assert!(RAIL_W < SIDEBAR_W && SIDEBAR_W < DETAIL_W);
        assert!(COLUMN_W > 200.);
    }

    #[test]
    fn 深浅两套配色取值不同但语义键齐全() {
        let dark = Palette {
            bg: dark::bg(),
            panel: col(dark::PANEL),
            panel_2: col(dark::PANEL_2),
            raised: col(dark::RAISED),
            hover: col(dark::HOVER),
            line: col(dark::LINE),
            line_soft: col(dark::LINE_SOFT),
            text: col(dark::TEXT),
            text_2: col(dark::TEXT_2),
            text_3: col(dark::TEXT_3),
            accent: col(dark::ACCENT),
            accent_soft: dark::accent_soft(),
            accent_line: dark::accent_line(),
            ok: col(dark::OK),
            ok_soft: dark::ok_soft(),
            warn: col(dark::WARN),
            warn_soft: dark::warn_soft(),
            danger: col(dark::DANGER),
            danger_soft: dark::danger_soft(),
            neutral: col(dark::NEUTRAL),
        };
        let light = Palette {
            bg: col(light::BG),
            panel: col(light::PANEL),
            panel_2: col(light::PANEL_2),
            raised: col(light::RAISED),
            hover: col(light::HOVER),
            line: col(light::LINE),
            line_soft: col(light::LINE_SOFT),
            text: col(light::TEXT),
            text_2: col(light::TEXT_2),
            text_3: col(light::TEXT_3),
            accent: col(light::ACCENT),
            accent_soft: light::accent_soft(),
            accent_line: light::accent_line(),
            ok: col(light::OK),
            ok_soft: light::ok_soft(),
            warn: col(light::WARN),
            warn_soft: light::warn_soft(),
            danger: col(light::DANGER),
            danger_soft: light::danger_soft(),
            neutral: col(light::NEUTRAL),
        };

        // 浅色底更深、字更黑；深色反之。
        assert_ne!(dark.bg, light.bg);
        assert_ne!(dark.text, light.text);
        assert_ne!(dark.accent, light.accent);
    }

    #[test]
    fn 主题决定配色深浅() {
        let mut theme = Theme::default();
        let light = Palette::from_theme(&theme);
        assert_eq!(light.bg, col(light::BG));

        theme.mode = ThemeMode::Dark;
        assert!(theme.is_dark());
        let dark = Palette::from_theme(&theme);
        assert_eq!(dark.bg, dark::bg());
        assert_ne!(dark.bg, light.bg);
    }

    #[test]
    fn 半透明色保留原色相只降不透明度() {
        let soft = dark::accent_soft();
        let solid = col(dark::ACCENT);
        assert!(soft.a > 0.0 && soft.a < 1.0);
        assert!((soft.h - solid.h).abs() < 0.01);
        assert!((soft.s - solid.s).abs() < 0.01);
        assert!((soft.l - solid.l).abs() < 0.01);
    }
}
