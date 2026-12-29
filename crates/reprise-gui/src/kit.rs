//! gpui-kit 局部接入：主题映射、Heroicons 图标适配与试点控件。
//! 不加载 gpui-kit 内置主题/图标资源包，只把我们的 `Palette` 注入 `cx.theme()`，
//! 图标复用 `icons::icon_doc` 的 Heroicons 内联 SVG 字节。

use std::rc::Rc;

use gpui::{
    App, AppContext, Context, ElementId, Entity, FocusHandle, Focusable, IntoElement, Render,
    SharedString, Styled, Subscription, Window, div, prelude::*, px, rgb,
};
use gpui_component::{
    Collapsible, Disableable as _, Icon, Sizable as _, Size,
    button::{Button, ButtonVariants as _},
    input::{Input, InputEvent, InputState},
    sidebar::SidebarItem,
    switch::Switch,
    theme::{Theme, ThemeConfig},
};

use crate::{RepriseApp, icons, theme::{InputStyle, Palette}};

/// 必须在打开窗口前调用一次，注册组件库的浮层/主题等全局状态。
pub fn init(cx: &mut App) {
    gpui_component::init(cx);
}

/// 设置或系统外观变化后，把当前 Palette 注入 gpui-kit 全局主题。
pub fn sync_theme(cx: &mut App, pal: Palette) {
    let config = theme_config(&pal);
    Theme::update(cx, |theme| theme.apply_config(&Rc::new(config)));
}

fn hex(color: u32) -> String {
    format!("#{:06x}", color & 0xffffff)
}

/// 我们的 Palette → gpui-kit `ThemeConfig` 映射（仅写需要的 token，其余取默认）。
pub fn theme_config(pal: &Palette) -> ThemeConfig {
    let bg = hex(pal.bg);
    let border = hex(pal.border);
    let card = hex(pal.card);
    let card_clone = card.clone();
    let control = hex(pal.control_border());
    let danger = hex(pal.danger);
    let danger_bg = hex(pal.danger_bg);
    let fg = hex(pal.fg);
    let focus = hex(pal.focus_accent());
    let accent = hex(pal.accent);
    let accent_text = hex(pal.accent_text);
    let accent_fg = hex(pal.accent_fg);
    let hover = hex(pal.card_hover);
    let muted = hex(pal.muted);
    let sidebar = hex(pal.sidebar);
    let colors: [(&str, String); 51] = [
        ("background", bg.clone()),
        ("foreground", fg.clone()),
        ("border", border.clone()),
        ("accent.background", accent.clone()),
        ("accent.foreground", accent_text.clone()),
        ("primary.background", focus.clone()),
        ("primary.foreground", accent_fg.clone()),
        ("primary.hover.background", focus.clone()),
        ("primary.active.background", focus.clone()),
        ("secondary.background", hover.clone()),
        ("secondary.foreground", fg.clone()),
        ("secondary.hover.background", border.clone()),
        ("muted.background", hover.clone()),
        ("muted.foreground", muted),
        ("button.background", hover.clone()),
        ("button.foreground", fg.clone()),
        ("button.hover.background", border.clone()),
        ("button.primary.background", focus.clone()),
        ("button.primary.foreground", accent_fg.clone()),
        ("button.secondary.background", hover),
        ("button.secondary.foreground", fg.clone()),
        ("button.danger.background", danger_bg.clone()),
        ("button.danger.foreground", danger.clone()),
        ("input.border", control),
        ("selection.background", accent.clone()),
        ("sidebar.background", sidebar.clone()),
        ("sidebar.foreground", fg.clone()),
        ("sidebar.border", border.clone()),
        ("sidebar.accent.background", accent.clone()),
        ("sidebar.accent.foreground", accent_text.clone()),
        ("sidebar.primary.background", focus.clone()),
        ("sidebar.primary.foreground", accent_fg.clone()),
        ("danger.background", danger_bg),
        ("danger.foreground", danger),
        ("switch.background", border.clone()),
        ("switch.thumb.background", accent_fg),
        ("slider.background", border.clone()),
        ("slider.thumb.background", focus.clone()),
        ("tab.active.background", accent.clone()),
        ("tab.active.foreground", accent_text.clone()),
        ("popover.background", card.clone()),
        ("popover.foreground", fg.clone()),
        ("group_box.background", card),
        ("group_box.foreground", fg.clone()),
        ("accordion.background", card_clone),
        ("chart.grid", border),
        ("chart.1", focus.clone()),
        ("chart.2", accent),
        ("link", accent_text),
        ("ring", focus),
        ("tab_bar.background", sidebar),
    ];
    let mut color_map = serde_json::Map::with_capacity(colors.len());
    for (key, value) in colors {
        color_map.insert(key.into(), serde_json::Value::String(value));
    }
    let value = serde_json::json!({
        "name": "reprise",
        "mode": if pal.is_dark() { "dark" } else { "light" },
        "font.family": "Inter",
        "radius": 8,
        "colors": color_map,
    });
    serde_json::from_value(value).expect("reprise theme config")
}

/// 用现有 Heroicons 内联 SVG 字节构造 gpui-kit 图标。
pub fn heroicon(name: &str) -> Icon {
    Icon::empty().data(icons::icon_doc(name).as_bytes())
}

/// 指定像素尺寸的 Heroicons 图标（用于保持原有图标视觉大小）。
pub fn heroicon_size(name: &str, size: f32) -> Icon {
    heroicon(name).with_size(Size::Size(px(size)))
}

/// 图标动作按钮（设置页试点）：Heroicons + 组件库 tooltip，点击走 RepriseApp entity。
pub fn icon_button(
    id: impl Into<ElementId>,
    icon_name: &'static str,
    tooltip: impl Into<SharedString>,
    _pal: Palette,
    primary: bool,
    disabled: bool,
    cx: &mut Context<RepriseApp>,
    handler: impl Fn(&mut RepriseApp, &mut Window, &mut Context<RepriseApp>) + 'static,
) -> Button {
    let entity = cx.entity();
    let mut btn = Button::new(id)
        .icon(heroicon(icon_name))
        .tooltip(tooltip)
        .disabled(disabled);
    if primary {
        btn = btn.primary();
    }
    btn.on_click(move |_, window, cx| {
        entity.update(cx, |this, cx| handler(this, window, cx));
    })
}

/// 受控开关（设置页试点）：调用方写回状态并触发重绘。
pub fn switch(
    id: impl Into<ElementId>,
    label: impl Into<gpui_component::text::Text>,
    on: bool,
    cx: &mut Context<RepriseApp>,
    handler: impl Fn(&mut RepriseApp, &mut Window, &mut Context<RepriseApp>) + 'static,
) -> Switch {
    let entity = cx.entity();
    Switch::new(id)
        .label(label)
        .checked(on)
        .on_change(move |_, window, cx| {
            entity.update(cx, |this, cx| handler(this, window, cx));
        })
}

/// gpui-kit `Input` 适配层：对外保留原 `TextInput` 的 API，内部统一使用 `InputState`。
/// 中文 IME、密码掩码、剪贴板与选择均由组件库处理；`set_content`/`set_placeholder`/
/// `set_style` 在异步回调中无 `Window`，故暂存到下一次 `render` 时应用。
pub struct TextInput {
    state: Entity<InputState>,
    content: SharedString,
    style: InputStyle,
    pending_content: Option<String>,
    pending_placeholder: Option<SharedString>,
    pending_masked: Option<bool>,
    _change_sub: Subscription,
}

impl TextInput {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = cx.new(|cx| InputState::new(window, cx));
        let change_sub = cx.subscribe(&state, |this, state: Entity<InputState>, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.content = state.read(cx).value();
                cx.notify();
            }
        });
        Self {
            state,
            content: SharedString::default(),
            style: Palette::for_theme("dark").input_style(false),
            pending_content: None,
            pending_placeholder: None,
            pending_masked: None,
            _change_sub: change_sub,
        }
    }

    pub fn set_style(&mut self, style: InputStyle) {
        self.style = style;
        self.pending_masked = Some(style.masked);
    }

    pub fn set_placeholder(&mut self, text: &str) {
        self.pending_placeholder = Some(SharedString::from(text));
    }

    pub fn content(&self) -> String {
        if let Some(text) = &self.pending_content {
            return text.clone();
        }
        self.content.to_string()
    }

    pub fn is_composing(&self, cx: &App) -> bool {
        self.state.read(cx).is_composing()
    }

    pub fn set_content(&mut self, text: &str) {
        self.content = SharedString::from(text);
        self.pending_content = Some(text.to_owned());
    }

    pub fn input_state(&self) -> &Entity<InputState> {
        &self.state
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(text) = self.pending_content.take() {
            self.state.update(cx, |state, cx| state.set_value(text, window, cx));
        }
        if let Some(placeholder) = self.pending_placeholder.take() {
            self.state.update(cx, |state, cx| state.set_placeholder(placeholder, window, cx));
        }
        if let Some(masked) = self.pending_masked.take() {
            self.state.update(cx, |state, cx| state.set_masked(masked, window, cx));
        }
        let style = self.style;
        Input::new(&self.state)
            .h(px(style.line_height))
            .text_size(px(style.font_size))
            .bg(rgb(style.bg))
            .border_color(rgb(style.border))
            .text_color(rgb(style.fg))
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.state.read(cx).presentation().focus_handle().clone()
    }
}

/// 侧栏导航条目：接入 gpui-kit Sidebar 的列表键盘导航，视觉沿用现有 Heroicons 条目。
#[derive(Clone)]
pub struct NavSidebarItem {
    pub app: Entity<RepriseApp>,
    pub pal: Palette,
    pub tab: crate::Tab,
    pub label: SharedString,
    pub icon: &'static str,
    pub active: bool,
    pub badge: Option<String>,
}

impl Collapsible for NavSidebarItem {
    fn is_collapsed(&self) -> bool {
        false
    }

    fn collapsed(self, _: bool) -> Self {
        self
    }
}

impl SidebarItem for NavSidebarItem {
    fn render(
        self,
        id: impl Into<ElementId>,
        _window: &mut Window,
        _cx: &mut App,
    ) -> impl IntoElement {
        let pal = self.pal;
        let fg = if self.active { pal.accent_text } else { pal.fg };
        let app = self.app.clone();
        let tab = self.tab;
        let mut row = div()
            .id(id)
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .pl(px(12.0))
            .pr(px(12.0))
            .h(px(42.0))
            .rounded_lg()
            .cursor_pointer()
            .bg(rgb(if self.active { pal.accent_soft } else { pal.sidebar }))
            .text_color(rgb(fg))
            .hover(move |s| {
                s.bg(rgb(if self.active {
                    pal.accent_soft
                } else {
                    pal.card_hover
                }))
            })
            .child(icons::icon(self.icon, fg, 19.0))
            .child(
                div()
                    .flex_1()
                    .text_size(px(18.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(self.label),
            );
        if let Some(badge) = self.badge {
            row = row.child(crate::widgets::badge(pal.card, pal.accent_text, badge));
        }
        row.on_mouse_down(gpui::MouseButton::Left, move |_, _window, cx| {
            app.update(cx, |this, cx| {
                if tab == crate::Tab::Library && this.tab == crate::Tab::Library {
                    this.library_close_album();
                }
                this.select_tab(tab, cx);
                cx.notify();
            });
            cx.stop_propagation();
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::WindowAppearance;

    #[test]
    fn theme_config_maps_our_palette() {
        let pal = Palette::preset("nethub", "dark", WindowAppearance::Dark);
        let config = theme_config(&pal);
        assert!(config.mode.is_dark());
        let colors = serde_json::to_value(&config.colors).unwrap();
        assert_eq!(colors["background"], hex(pal.bg));
        assert_eq!(colors["primary.background"], hex(pal.focus_accent()));
        assert_eq!(colors["sidebar.background"], hex(pal.sidebar));
    }

    #[test]
    fn theme_config_light_mode() {
        let pal = Palette::preset("nethub", "light", WindowAppearance::Light);
        assert!(!theme_config(&pal).mode.is_dark());
    }

    #[test]
    fn switch_off_track_is_neutral_and_distinct_from_on_track() {
        for mode in ["dark", "light"] {
            let pal = Palette::preset("nethub", mode, if mode == "dark" {
                WindowAppearance::Dark
            } else {
                WindowAppearance::Light
            });
            let colors = serde_json::to_value(theme_config(&pal).colors).unwrap();
            assert_eq!(colors["switch.background"], hex(pal.border));
            assert_eq!(colors["primary.background"], hex(pal.focus_accent()));
            assert_ne!(colors["switch.background"], colors["primary.background"]);
        }
    }
}
