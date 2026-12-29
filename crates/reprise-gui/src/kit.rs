//! gpui-kit 局部接入：主题映射、Heroicons 图标适配与试点控件。
//! 不加载 gpui-kit 内置主题/图标资源包，只把我们的 `Palette` 注入 `cx.theme()`，
//! 图标复用 `icons::icon_doc` 的 Heroicons 内联 SVG 字节。

use std::rc::Rc;

use gpui::{App, Context, ElementId, SharedString, Window};
use gpui_component::{
    Disableable as _, Icon,
    button::{Button, ButtonVariants as _},
    switch::Switch,
    theme::{Theme, ThemeConfig},
};

use crate::{RepriseApp, icons, theme::Palette};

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
        ("switch.background", focus.clone()),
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
}
