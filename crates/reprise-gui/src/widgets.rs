//! 通用交互/展示组件：统一鼠标点击（on_mouse_down + stop_propagation + notify）、
//! 图标按钮（tooltip/禁用态）、toggle chip、质量链拖拽编辑器、tooltip 视图。

use gpui::{
    Animation, AnimationExt, AnyView, Context, Div, ElementId, Half, InteractiveElement, IntoElement,
    KeyDownEvent, MouseButton, MouseDownEvent, ParentElement, Pixels, Point, Render, SharedString,
    Stateful, StatefulInteractiveElement, Styled, Window, div, prelude::*, px, relative, rgb, rgba,
    size,
};

use crate::RepriseApp;
use crate::icons::icon;
use crate::theme::{Palette, metrics};
use crate::i18n::{Lang, quality_label};
use std::cell::Cell;
use std::collections::HashMap;
use std::time::Instant;
use std::rc::Rc;

pub struct Dropdown {
    id: SharedString,
    bounds: gpui::Bounds<Pixels>,
    options: Vec<(String, String)>,
    current: String,
    /// 键盘导航当前高亮的选项下标（打开时定位到当前选中项）。
    highlighted: usize,
    /// 字母 type-ahead 前缀与上次输入时间（gpui-kit Select 规范：<1s 连续输入组成前缀）。
    typeahead: String,
    typeahead_at: std::time::Instant,
    select: fn(&mut RepriseApp, &mut Context<RepriseApp>, &str, &str),
}

pub fn dropdown(
    cx: &mut Context<RepriseApp>,
    pal: Palette,
    id: &'static str,
    current: &str,
    options: Vec<(&'static str, String)>,
    select: fn(&mut RepriseApp, &mut Context<RepriseApp>, &str, &str),
) -> Stateful<Div> {
    dropdown_owned(
        cx,
        pal,
        id,
        current,
        options
            .into_iter()
            .map(|(key, label)| (key.to_owned(), label))
            .collect(),
        select,
    )
}

pub fn dropdown_owned(
    cx: &mut Context<RepriseApp>,
    pal: Palette,
    id: impl Into<SharedString>,
    current: &str,
    options: Vec<(String, String)>,
    select: fn(&mut RepriseApp, &mut Context<RepriseApp>, &str, &str),
) -> Stateful<Div> {
    let id: SharedString = id.into();
    let display = options
        .iter()
        .find(|(key, _)| *key == current)
        .map_or_else(|| current.to_owned(), |(_, label)| label.clone());
    let current = current.to_owned();
    let measured = std::rc::Rc::new(std::cell::Cell::new(gpui::Bounds::<Pixels>::default()));
    let capture = measured.clone();
    let trigger_id = id.clone();
    let trigger = div()
        .id(trigger_id)
        .relative()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .min_w(px(152.0))
        .px(px(10.0))
        .py(px(7.0))
        .rounded_md()
        .border_1()
        .border_color(rgb(pal.control_border()))
        .bg(rgb(pal.card_hover))
        .hover(move |style| style.border_color(rgb(pal.muted)))
        .cursor_pointer()
        .child(display)
        .child(icon("chevron-down", pal.muted, 12.0))
        .child(
            gpui::canvas(move |bounds, _, _| capture.set(bounds), |_, _, _, _| {})
                .absolute()
                .inset_0(),
        );
    click(trigger, cx, move |this, window, cx| {
        // 打开时键盘高亮定位到当前选中项（Select 规范：Enter 直接确认当前项）。
        let highlighted = options
            .iter()
            .position(|(key, _)| key == &current)
            .unwrap_or(0);
        this.open_drop = Some(Dropdown {
            id: id.clone(),
            bounds: measured.get(),
            options: options.clone(),
            current: current.clone(),
            highlighted,
            typeahead: String::new(),
            typeahead_at: std::time::Instant::now(),
            select,
        });
        this.dropdown_focus.focus(window, cx);
    })
}

impl RepriseApp {
    fn close_dropdown(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_drop = None;
        if self.modal.is_some() {
            self.modal_focus.focus(window, cx);
        } else {
            window.blur(cx);
        }
    }

    pub fn dropdown_overlay(&self, cx: &mut Context<Self>) -> Option<Div> {
        let menu = self.open_drop.as_ref()?;
        let pal = self.pal();
        let (id, select, highlighted) = (menu.id.clone(), menu.select, menu.highlighted);
        let rows = menu
            .options
            .iter()
            .enumerate()
            .map(|(index, (key, label))| {
                let id = id.clone();
                let selected = key == &menu.current;
                let key = key.clone();
                let row = div()
                    .id(gpui::ElementId::named_usize(id.clone(), index))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .h(px(30.0))
                    .px(px(9.0))
                    .rounded_md()
                    .cursor_pointer()
                    // 选中项中性亮底 + fg 勾号；键盘高亮同色（勾号已足够区分）。
                    .bg(rgb(if selected {
                        pal.card_hover
                    } else if index == highlighted {
                        pal.card_hover
                    } else {
                        pal.card
                    }))
                    .hover(move |style| style.bg(rgb(pal.card_hover)))
                    .child(label.clone())
                    .when(selected, |el| {
                        el.child(icon("check", pal.fg, 13.0))
                    });
                click(row, cx, move |this, window, cx| {
                    select(this, cx, id.as_ref(), &key);
                    this.close_dropdown(window, cx);
                })
            });
        let panel = panel(pal)
            .min_w(menu.bounds.size.width)
            .p(px(metrics::XS))
            .flex()
            .flex_col()
            .text_sm()
            .shadow_lg()
            .child(scroll(id.clone()).max_h(px(220.0)).children(rows));
        let anchored = gpui::anchored()
            .attach(menu.bounds, gpui::Anchor::BottomLeft)
            .offset(gpui::point(px(0.0), px(metrics::XS)))
            .child(swallow(panel));
        let layer = div()
            .absolute()
            .inset_0()
            .occlude()
            .track_focus(&self.dropdown_focus)
            .on_key_down(cx.listener(
                |this, event: &gpui::KeyDownEvent, window, cx| {
                    // Select 规范的菜单内键盘导航：Up/Down 移动、Enter/Space 确认、
                    // ESC 关闭、字母 type-ahead 高亮下一匹配项。
                    let Some(menu) = this.open_drop.as_mut() else {
                        return;
                    };
                    match event.keystroke.key.as_str() {
                        "escape" => {
                            this.close_dropdown(window, cx);
                        }
                        "up" => {
                            if menu.highlighted > 0 {
                                menu.highlighted -= 1;
                            }
                            cx.notify();
                        }
                        "down" => {
                            if menu.highlighted + 1 < menu.options.len() {
                                menu.highlighted += 1;
                            }
                            cx.notify();
                        }
                        "enter" | "space" => {
                            let index = menu.highlighted.min(menu.options.len().saturating_sub(1));
                            let (id, key, select) = (
                                menu.id.clone(),
                                menu.options[index].0.clone(),
                                menu.select,
                            );
                            select(this, cx, &id, &key);
                            this.close_dropdown(window, cx);
                        }
                        key
                            if key.len() == 1
                                && key.chars().next().is_some_and(char::is_alphanumeric) =>
                        {
                            let ch = key.chars().next().unwrap();
                            let now = std::time::Instant::now();
                            if now.duration_since(menu.typeahead_at)
                                > std::time::Duration::from_secs(1)
                            {
                                menu.typeahead.clear();
                            }
                            menu.typeahead.push(ch);
                            menu.typeahead_at = now;
                            // 先试 <1s 连续输入组成的前缀；无匹配且为重复同一字母时，
                            // 按单字母推进到下一个匹配项（Select 规范）。
                            let find = |menu: &Dropdown, prefix: &str, skip_current: bool| {
                                let n = menu.options.len();
                                for step in 0..n {
                                    let i = if skip_current {
                                        (menu.highlighted + 1 + step) % n
                                    } else {
                                        step
                                    };
                                    if menu.options[i]
                                        .1
                                        .to_lowercase()
                                        .starts_with(&prefix.to_lowercase())
                                    {
                                        return Some(i);
                                    }
                                }
                                None
                            };
                            let matched = find(menu, &menu.typeahead.clone(), false)
                                .or_else(|| {
                                    let chars: Vec<char> = menu.typeahead.chars().collect();
                                    if chars.len() > 1
                                        && chars.iter().all(|&c| c == chars[0])
                                    {
                                        find(menu, &chars[0].to_string(), true)
                                    } else {
                                        None
                                    }
                                });
                            if let Some(index) = matched {
                                menu.highlighted = index;
                            }
                            cx.notify();
                        }
                        _ => {}
                    }
                    if matches!(
                        event.keystroke.key.as_str(),
                        "escape" | "up" | "down" | "enter" | "space"
                    ) || event.keystroke.key.len() == 1 {
                        cx.stop_propagation();
                    }
                },
            ))
            .child(anchored);
        Some(click(layer, cx, |this, window, cx| {
            this.close_dropdown(window, cx)
        }))
    }
}

pub fn page() -> Div {
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .gap(px(metrics::LG))
        .p(px(metrics::XXL))
        // Windows 无边框自绘标题栏，顶部额外留白统一为 MD（与资料库页目检基准一致）。
        .when(cfg!(windows), |el| el.pt(px(metrics::MD)))
}

/// 水平细分隔线（1px，全宽）。
pub fn divider(pal: Palette) -> Div {
    div()
        .w_full()
        .h(px(1.0))
        .flex_shrink_0()
        .bg(rgb(pal.border))
}

/// 单选圆点（gpui-kit radio 规范）：16px 圆形轨道，选中时内实心圆点；label 右置。
/// 配色用中性灰白（与 switch 一致，不用 accent）。
pub fn radio(
    label: impl Into<SharedString>,
    checked: bool,
    pal: Palette,
) -> Div {
    let label: SharedString = label.into();
    div()
        .flex()
        .items_center()
        .gap_2()
        .text_sm()
        .child(label)
        .child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .size(px(16.0))
                .flex_shrink_0()
                .rounded_full()
                .border_1()
                .border_color(rgb(if checked { pal.fg } else { pal.control_border() }))
                .when(checked, |el| {
                    el.child(div().size(px(8.0)).rounded_full().bg(rgb(pal.fg)))
                }),
        )
}

pub fn panel(pal: Palette) -> Div {
    div()
        .bg(rgb(pal.card))
        .border_1()
        .border_color(rgb(pal.border))
        .rounded_xl()
        .min_w_0()
}

pub fn modal_base(pal: Palette, focus: &gpui::FocusHandle, panel: Div) -> Div {
    div()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .p(px(metrics::OVERLAY))
        .bg(rgba(pal.overlay))
        .occlude()
        .track_focus(focus)
        .child(swallow(panel))
}

/// 模态标题栏：统一左右内边距、字级、底部分隔线与右上角关闭按钮位置。
pub fn modal_header(pal: Palette, title: impl IntoElement, close: impl IntoElement) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .px(px(metrics::MODAL_X))
        .py(px(metrics::MD))
        .flex_shrink_0()
        .border_b_1()
        .border_color(rgb(pal.border))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_lg()
                .font_weight(gpui::FontWeight::BOLD)
                .child(title),
        )
        .child(close)
}

/// 模态内容区：统一左右内边距与滚动。
pub fn modal_body<B>(body: B) -> B
where
    B: ParentElement + StatefulInteractiveElement + gpui::Styled,
{
    body.flex()
        .flex_col()
        .gap_3()
        .flex_1()
        .px(px(metrics::MODAL_X))
        .py(px(metrics::MD))
        .min_h_0()
        .overflow_y_scroll()
}

/// 模态按钮栏：统一左右内边距、顶部分隔线与按钮右对齐。
pub fn modal_footer(
    pal: Palette,
    leading: Option<gpui::Stateful<Div>>,
    buttons: impl IntoIterator<Item = impl IntoElement>,
) -> Div {
    let mut row = div()
        .flex()
        .items_center()
        .gap_2()
        .px(px(metrics::MODAL_X))
        .py(px(metrics::MD))
        .flex_shrink_0()
        .border_t_1()
        .border_color(rgb(pal.border));
    if let Some(leading) = leading {
        row = row.child(leading).child(div().flex_1());
    } else {
        row = row.child(div().flex_1());
    }
    for button in buttons {
        row = row.child(button);
    }
    row
}

pub fn scroll(id: impl Into<ElementId>) -> Stateful<Div> {
    div().id(id).flex_1().min_h_0().w_full().overflow_y_scroll()
}

/// 旋转加载图标（gpui-kit spinner 规范：0.8s ease-in-out 循环 360°，默认 16px）。
/// 图标为 feather loader（MIT，8 根辐条，线形风格与 Heroicons 一致）。
pub fn spinner(color: u32, size: f32) -> gpui::AnyElement {
    crate::icons::icon("loader", color, size)
        .with_animation(
            "spinner",
            Animation::new(std::time::Duration::from_millis(800)).repeat_synced(),
            |el, delta| el.with_transformation(gpui::Transformation::rotate(gpui::percentage(delta))),
        )
        .into_any_element()
}

pub fn empty(pal: Palette, symbol: &'static str, title: &'static str, hint: &'static str) -> Div {
    div()
        .flex()
        .flex_1()
        .flex_col()
        .items_center()
        .justify_center()
        .text_center()
        .gap_2()
        .p(px(28.0))
        .min_h(px(168.0))
        .child(cover(pal, symbol, 46.0))
        .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(title))
        .child(div().text_sm().text_color(rgb(pal.muted)).child(hint))
}

/// 加载中空态：spinner 替代静态图标，其余布局与 empty 一致。
pub fn empty_loading(pal: Palette, title: &'static str, hint: &'static str) -> Div {
    div()
        .flex()
        .flex_1()
        .flex_col()
        .items_center()
        .justify_center()
        .text_center()
        .gap_2()
        .p(px(28.0))
        .min_h(px(168.0))
        .child(spinner(pal.muted, 22.0))
        .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(title))
        .child(div().text_sm().text_color(rgb(pal.muted)).child(hint))
}

pub fn cover(pal: Palette, symbol: &'static str, edge: f32) -> Div {
    div()
        .size(px(edge))
        .flex_shrink_0()
        .rounded_lg()
        .bg(rgb(pal.card_hover))
        .flex()
        .items_center()
        .justify_center()
        .child(icon(symbol, pal.muted, edge * 0.47))
}

pub fn badge(bg: u32, fg: u32, label: impl Into<SharedString>) -> Div {
    div()
        .flex_shrink_0()
        .rounded_full()
        .px(px(9.0))
        .py(px(3.0))
        .text_size(px(12.0))
        .bg(rgb(bg))
        .text_color(rgb(fg))
        .child(label.into())
}

/// gpui-kit progress 规范的线性进度条：value 0–1（超出自动裁剪）；loading 时
/// 显示不确定进度动画并忽略 value；轨道/填充色走我们 Palette。
pub fn progress_bar(
    id: impl Into<ElementId>,
    fraction: Option<f32>,
    loading: bool,
    fill: u32,
    pal: Palette,
) -> gpui::AnyElement {
    let id = id.into();
    let track = div()
        .w_full()
        .h(px(5.0))
        .rounded_full()
        .bg(rgb(pal.card_hover))
        .overflow_hidden();
    if loading {
        // 不确定进度：短填充块在轨道内往复滑动，忽略 fraction。
        track.child(
            div()
                .w(relative(0.3))
                .h_full()
                .rounded_full()
                .bg(rgb(fill))
                .with_animation(
                    id,
                    Animation::new(std::time::Duration::from_millis(1400)).repeat(),
                    move |el, delta| el.ml(relative(delta * 1.3 - 0.3)),
                ),
        )
        .into_any_element()
    } else {
        track
            .child(
                div()
                    .w(relative(fraction.unwrap_or(0.0).clamp(0.0, 1.0)))
                    .h_full()
                    .rounded_full()
                    .bg(rgb(fill)),
            )
            .into_any_element()
    }
}

pub fn source_name(app: &RepriseApp, source: reprise_runtime::sources::Source) -> &'static str {
    use reprise_runtime::sources::Source;
    match source {
        Source::Apple => "Apple Music",
        Source::Qobuz => "Qobuz",
        Source::Netease => app.t("source_netease"),
    }
}

/// 统一点击语义：执行 handler → 阻止冒泡 → 标脏重绘（不依赖根节点的兜底监听）。
pub fn click<T: 'static, E: InteractiveElement>(
    el: E,
    cx: &mut Context<T>,
    handler: impl Fn(&mut T, &mut Window, &mut Context<T>) + 'static,
) -> E {
    el.on_mouse_down(
        MouseButton::Left,
        cx.listener(move |this, _: &MouseDownEvent, window, cx| {
            handler(this, window, cx);
            cx.stop_propagation();
            cx.notify();
        }),
    )
}

/// 吞掉鼠标按下事件（模态卡片内点击不穿透到遮罩）。
pub fn swallow<E: InteractiveElement>(el: E) -> E {
    el.on_mouse_down(MouseButton::Left, |_, _, cx| {
        cx.stop_propagation();
    })
}

struct TooltipView {
    text: SharedString,
    pal: Palette,
}

impl Render for TooltipView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        // gpui-kit tooltip 样式规范：popover 背景 + 边框 + 中等投影 + 约 6px 圆角；
        // 长内容在 max_w 内换行。
        div()
            .max_w(px(320.0))
            .px(px(metrics::SM))
            .py(px(metrics::XS))
            .rounded(px(6.0))
            .border_1()
            .border_color(rgb(self.pal.border))
            .bg(rgb(self.pal.card))
            .text_color(rgb(self.pal.fg))
            .text_sm()
            .shadow_md()
            .child(self.text.clone())
    }
}

/// 给交互元素挂 tooltip（元素需带 id 以便 hover 命中）。
/// 显示延迟对齐 gpui-kit 规范的 500ms；离开后的宽限期由 Root 级管理，
/// gpui 原生机制不支持（已知偏差，见 gpui_kit_plan）。
pub fn attach_tooltip<E: InteractiveElement + StatefulInteractiveElement>(
    el: E,
    text: impl Into<SharedString>,
    pal: Palette,
) -> E {
    let text: SharedString = text.into();
    el.tooltip(move |_, cx| -> AnyView {
        cx.new(|_| TooltipView {
            text: text.clone(),
            pal,
        })
        .into()
    })
    .tooltip_show_delay(std::time::Duration::from_millis(500))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ButtonKind {
    Primary,
    Secondary,
    Danger,
    /// 分段/模式切换的选中态：中性反白（fg 底 bg 字），不用 accent 蓝。
    Selected,
}

/// gpui-kit switch 规范的药丸开关（36×20 轨道 + 16px 滑块，label 左置）。
/// 已知偏差：Tab 多停靠点未做（共享焦点）。
/// 开关切换动画注册表：记录每个开关上次 checked 与动画版本号，
/// checked 翻转时用递增 version 的动态 id 重播 150ms 滑块位移（with_animation）。
struct SwitchRegistry {
    entries: HashMap<String, (bool, u64)>,
}

impl Default for SwitchRegistry {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
        }
    }
}

impl gpui::Global for SwitchRegistry {}

pub fn switch(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    checked: bool,
    pal: Palette,
    focus: gpui::FocusHandle,
    cx: &mut Context<RepriseApp>,
    handler: impl Fn(&mut RepriseApp, &mut Window, &mut Context<RepriseApp>) + 'static,
) -> Stateful<Div> {
    let label: SharedString = label.into();
    let handler = std::rc::Rc::new(handler);
    let key_handler = handler.clone();
    let key_focus = focus.clone();
    let id: ElementId = id.into();
    let track_id = format!("switch-track-{:?}", id);
    click(
        div()
            .id(id)
            .flex()
            .items_center()
            .gap_2()
            .cursor_pointer()
            .text_sm()
            .child(label)
            .track_focus(&focus)
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                // gpui-kit switch 键盘规范：Space/Enter 切换。
                if matches!(event.keystroke.key.as_str(), "space" | "enter") {
                    key_focus.focus(window, cx);
                    key_handler(this, window, cx);
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .child(switch_track(cx, track_id, checked, pal)),
        cx,
        move |this, window, cx| {
            focus.focus(window, cx);
            handler(this, window, cx);
        },
    )
}

/// 开关滑块：position 0=左（关），1=右（开）。
/// 注意：绝对定位相对内边距盒（扣掉轨道 1px 边框），偏移按 34x18 内容盒计算，
/// 否则圆会偏下/偏右（外沿上下间隙 3px/1px）。
fn switch_thumb(position: f32, color: u32) -> Div {
    const TRACK_W: f32 = 36.0;
    const KNOB: f32 = 16.0;
    div()
        .absolute()
        .left(px(1.0 + (TRACK_W - KNOB - 6.0) * position))
        .top(px(1.0))
        .size(px(KNOB))
        .rounded_full()
        .bg(rgb(color))
}

/// 开关轨道 + 滑块：灰白配色（开态 fg 轨道/bg 滑块，关态 card_hover 底/muted 滑块），
/// checked 翻转时用递增版本号的动态 id 重播 150ms 滑块位移动画。
fn switch_track(cx: &mut Context<RepriseApp>, key: String, checked: bool, pal: Palette) -> gpui::AnyElement {
    const TRACK_W: f32 = 36.0;
    const TRACK_H: f32 = 20.0;
    // 开/关态均用中性色，不再用 accent 蓝。
    let (track, knob_color, border) = if checked {
        (pal.fg, pal.bg, pal.fg)
    } else {
        (pal.card_hover, pal.muted, pal.control_border())
    };
    let target = if checked { 1.0 } else { 0.0 };
    let (from, version) = cx
        .update_default_global(
            |registry: &mut SwitchRegistry, _| {
                let entry = registry.entries.entry(key).or_insert((checked, 0));
                if entry.0 == checked {
                    // 无变化：静止，直接渲染目标位置。
                    (target, 0u64)
                } else {
                    // 翻转：记录旧值并递增版本号，动画由 with_animation 自驱。
                    let from = if entry.0 { 1.0 } else { 0.0 };
                    entry.0 = checked;
                    entry.1 += 1;
                    (from, entry.1)
                }
            },
        );
    let track_div = div()
        .relative()
        .flex_shrink_0()
        .w(px(TRACK_W))
        .h(px(TRACK_H))
        .rounded_full()
        .border_1()
        .border_color(rgb(border))
        .bg(rgb(track));
    if version == 0 {
        track_div.child(switch_thumb(target, knob_color)).into_any_element()
    } else {
        // 递增 version 的动态 id 使每次翻转都重播 150ms 位移动画。
        track_div
            .with_animation(
                ("switch-anim", version),
                Animation::new(std::time::Duration::from_millis(150)),
                move |el, delta| {
                    el.children([switch_thumb(from + (target - from) * delta, knob_color)])
                },
            )
            .into_any_element()
    }
}

/// 纯图标按钮（无边框无底色，32px，悬停浅底 + tooltip）——工具类动作用。
pub fn ghost_icon_button(
    id: impl Into<ElementId>,
    icon_name: &'static str,
    tooltip: impl Into<SharedString>,
    pal: Palette,
    cx: &mut Context<RepriseApp>,
    handler: impl Fn(&mut RepriseApp, &mut Window, &mut Context<RepriseApp>) + 'static,
) -> Stateful<Div> {
    let btn = div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .size(px(32.0))
        .rounded_md()
        .cursor_pointer()
        .hover(move |s| s.bg(rgb(pal.card_hover)))
        .child(icon(icon_name, pal.muted, 16.0));
    click(attach_tooltip(btn, tooltip, pal), cx, handler)
}

pub fn text_button(
    id: impl Into<ElementId>,
    icon_name: Option<&'static str>,
    label: impl Into<SharedString>,
    pal: Palette,
    kind: ButtonKind,
    disabled: bool,
    cx: &mut Context<RepriseApp>,
    handler: impl Fn(&mut RepriseApp, &mut Window, &mut Context<RepriseApp>) + 'static,
) -> Stateful<Div> {
    let (bg, fg, border) = if disabled {
        (pal.card_hover, pal.muted, pal.control_border())
    } else {
        match kind {
            ButtonKind::Primary => (pal.focus_accent(), pal.accent_fg, pal.focus_accent()),
            ButtonKind::Secondary => (pal.card_hover, pal.fg, pal.control_border()),
            ButtonKind::Danger => (pal.danger_bg, pal.danger, pal.danger),
            ButtonKind::Selected => (pal.fg, pal.bg, pal.fg),
        }
    };
    let mut btn = div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .gap_1()
        .h(px(36.0))
        .min_w(px(104.0))
        .px(px(16.0))
        .flex_shrink_0()
        .rounded_lg()
        .border_1()
        .border_color(rgb(border))
        .bg(rgb(bg))
        .text_sm()
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(rgb(fg));
    if let Some(icon_name) = icon_name {
        btn = btn.child(icon(icon_name, fg, 16.0));
    }
    btn = btn.child(label.into());
    if disabled {
        btn
    } else {
        click(
            btn.hover(move |s| {
                let (hover_bg, hover_border) = match kind {
                    ButtonKind::Primary => (pal.focus_accent(), pal.focus_accent()),
                    ButtonKind::Secondary => (pal.border, pal.focus_accent()),
                    ButtonKind::Danger => (pal.border, pal.danger),
                    ButtonKind::Selected => (pal.fg, pal.fg),
                };
                s.bg(rgb(hover_bg)).border_color(rgb(hover_border))
            })
            .cursor_pointer(),
            cx,
            handler,
        )
    }
}

/// 纯图标动作按钮（可带 tooltip / primary / 禁用态）。
pub fn icon_button(
    id: impl Into<ElementId>,
    icon_name: &'static str,
    tooltip: impl Into<SharedString>,
    pal: Palette,
    primary: bool,
    disabled: bool,
    cx: &mut Context<RepriseApp>,
    handler: impl Fn(&mut RepriseApp, &mut Window, &mut Context<RepriseApp>) + 'static,
) -> Stateful<Div> {
    let (bg, fg) = if disabled {
        (pal.card_hover, pal.muted)
    } else if primary {
        (pal.focus_accent(), pal.accent_fg)
    } else {
        (pal.card_hover, pal.fg)
    };
    let mut btn = div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .size(px(36.0))
        .flex_shrink_0()
        .rounded_lg()
        .border_1()
        .border_color(rgb(if primary && !disabled {
            pal.focus_accent()
        } else {
            pal.control_border()
        }))
        .bg(rgb(bg))
        .child(icon(icon_name, fg, 16.0));
    btn = attach_tooltip(btn, tooltip, pal);
    if disabled {
        btn
    } else {
        click(
            btn.hover(move |s| {
                s.bg(rgb(if primary {
                    pal.focus_accent()
                } else {
                    pal.border
                }))
                .border_color(rgb(pal.focus_accent()))
            })
            .cursor_pointer(),
            cx,
            handler,
        )
    }
}

/// toggle chip（源开关/设置开关）。
pub fn chip(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    pal: Palette,
    cx: &mut Context<RepriseApp>,
    handler: impl Fn(&mut RepriseApp, &mut Window, &mut Context<RepriseApp>) + 'static,
) -> Stateful<Div> {
    let el = div()
        .id(id)
        .flex()
        .items_center()
        .gap_1()
        .px(px(11.0))
        .py(px(5.0))
        .rounded_full()
        .border_1()
        .border_color(rgb(pal.control_border()))
        .text_sm()
        .cursor_pointer()
        .bg(rgb(if active { pal.card_hover } else { pal.card }))
        .text_color(rgb(if active { pal.fg } else { pal.muted }))
        .when(active, |el| el.child(icon("check", pal.fg, 12.0)))
        .child(label.into())
        .hover(move |s| s.bg(rgb(pal.card_hover)));
    click(el, cx, handler)
}

/// 复选框（勾选/取消，点击回调）。
pub fn checkbox(
    id: impl Into<ElementId>,
    checked: bool,
    pal: Palette,
    cx: &mut Context<RepriseApp>,
    handler: impl Fn(&mut RepriseApp, &mut Window, &mut Context<RepriseApp>) + 'static,
) -> Stateful<Div> {
    let mut box_el = div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .size(px(18.0))
        .flex_shrink_0()
        .rounded_sm()
        .border_1()
        .border_color(rgb(if checked {
            pal.focus_accent()
        } else {
            pal.control_border()
        }))
        .bg(rgb(if checked {
            pal.focus_accent()
        } else {
            pal.card
        }));
    if checked {
        box_el = box_el.child(icon("check", pal.accent_fg, 12.0));
    }
    click(
        box_el
            .cursor_pointer()
            .hover(move |s| s.border_color(rgb(pal.focus_accent()))),
        cx,
        handler,
    )
}

// ---------------------------------------------------------------------------
// 质量链拖拽编辑器
// ---------------------------------------------------------------------------

/// 拖拽载荷：owner 区分不同链（模态临时链 / 设置页各源链）。
#[derive(Clone)]
pub struct ChainDrag {
    pub owner: &'static str,
    pub from: usize,
    pub label: SharedString,
    pub bg: u32,
    pub fg: u32,
}

#[derive(Clone)]
pub enum ChainEdit {
    Move(usize, usize),
    Remove(usize),
    Add,
}

/// 应用链编辑：Move(from,to) 把 from 取出插到 to（drop 在目标位置）。
pub fn apply_chain_edit(chain: &mut Vec<String>, edit: ChainEdit, options: &[&'static str]) {
    match edit {
        ChainEdit::Move(from, to) => {
            if from < chain.len() && to < chain.len() && from != to {
                let item = chain.remove(from);
                chain.insert(to.min(chain.len()), item);
            }
        }
        ChainEdit::Remove(i) => {
            if i < chain.len() {
                chain.remove(i);
            }
        }
        ChainEdit::Add => {
            if let Some(q) = options
                .iter()
                .copied()
                .find(|q| !chain.iter().any(|c| c == *q))
            {
                chain.push(q.to_owned());
            }
        }
    }
}

struct ChainGhost {
    label: SharedString,
    bg: u32,
    fg: u32,
    position: Point<Pixels>,
}

impl Render for ChainGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let ghost = size(px(110.0), px(26.0));
        div()
            .pl(self.position.x - ghost.width.half())
            .pt(self.position.y - ghost.height.half())
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(ghost.width)
                    .h(ghost.height)
                    .px(px(8.0))
                    .rounded_full()
                    .bg(rgb(self.bg))
                    .text_color(rgb(self.fg))
                    .text_sm()
                    .shadow_md()
                    .child(self.label.clone()),
            )
    }
}

/// 横向可拖拽质量链：胶囊可拖到另一胶囊上重排；× 移除；+ 补齐未在链上的选项。
pub fn chain_editor<T: 'static>(
    cx: &mut Context<T>,
    pal: Palette,
    owner: &'static str,
    chain: &[String],
    t_hint: &'static str,
    lang: Lang,
    on_edit: impl Fn(&mut T, &mut Context<T>, ChainEdit) + Clone + 'static,
) -> Div {
    let mut caps = div().flex().flex_row().gap_1().items_center().flex_wrap();
    for (i, q) in chain.iter().enumerate() {
        let remove = {
            let on_edit = on_edit.clone();
            let el = div()
                .px(px(4.0))
                .rounded_sm()
                .cursor_pointer()
                .text_color(rgb(pal.muted))
                .child(SharedString::from("×"));
            let mut el = el;
            // 子按钮不触发父级拖拽：点击即移除。
            el.interactivity().on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                    on_edit(this, cx, ChainEdit::Remove(i));
                    cx.stop_propagation();
                    cx.notify();
                }),
            );
            el
        };
        let drag = ChainDrag {
            owner,
            from: i,
            label: quality_label(lang, q).into(),
            bg: pal.card_hover,
            fg: pal.fg,
        };
        let drop_edit = on_edit.clone();
        let cap = div()
            .id((owner, i))
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .pl(px(10.0))
            .pr(px(6.0))
            .py(px(3.0))
            .rounded_full()
            .bg(rgb(pal.card_hover))
            .text_color(rgb(pal.fg))
            .text_sm()
            .cursor_move()
            .child(SharedString::from(quality_label(lang, q)))
            .child(remove)
            .on_drag(drag, move |info: &ChainDrag, position, _, cx| {
                cx.new(|_| ChainGhost {
                    label: info.label.clone(),
                    bg: info.bg,
                    fg: info.fg,
                    position,
                })
            })
            .on_drop(cx.listener(move |this, info: &ChainDrag, _, cx| {
                if info.owner == owner && info.from != i {
                    drop_edit(this, cx, ChainEdit::Move(info.from, i));
                    cx.stop_propagation();
                    cx.notify();
                }
            }));
        caps = caps.child(cap);
    }
    let add = {
        let on_edit = on_edit.clone();
        let mut el = div()
            .px(px(8.0))
            .py(px(3.0))
            .rounded_full()
            .bg(rgb(pal.card_hover))
            .cursor_pointer()
            .child(icon("plus", pal.fg, 12.0));
        el.interactivity().on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                on_edit(this, cx, ChainEdit::Add);
                cx.stop_propagation();
                cx.notify();
            }),
        );
        el
    };
    caps = caps.child(add);
    div().flex().flex_col().gap_1().child(caps).child(
        div()
            .text_sm()
            .text_color(rgb(pal.muted))
            .child(SharedString::from(t_hint)),
    )
}

/// 展开动效：自研阻尼弹簧（周期 0.28s、阻尼比 0.7），展开时略微过冲后回落。
///
/// 不依赖 gpui-kit：只借用 GPUI 自身的渲染原语（测量 + 裁剪）。
pub struct RevealSpring {
    position: f32,
    velocity: f32,
    /// 目标进度（1=展开，0=收起）。
    target: f32,
}

/// 弹簧周期（秒）：越小越快。
const REVEAL_PERIOD: f32 = 0.28;
/// 阻尼比：1.0 为临界阻尼（无过冲），小于 1 会回弹。
const REVEAL_DAMPING_RATIO: f32 = 0.7;

impl RevealSpring {
    /// 从 `position` 起步（速度为零）。
    pub fn new(position: f32) -> Self {
        Self {
            position,
            velocity: 0.0,
            target: position,
        }
    }

    pub fn position(&self) -> f32 {
        self.position
    }

    /// 设定目标进度；保留当前速度，便于动画中途反向。
    pub fn set_target(&mut self, target: f32) {
        self.target = target;
    }

    /// 向目标推进 `dt` 秒，返回是否已到位。
    ///
    /// 固定步长子步进（1/240s），避免帧长波动导致积分发散。
    pub fn advance(&mut self, dt: f32) -> bool {
        let target = self.target;
        let omega = std::f32::consts::TAU / REVEAL_PERIOD;
        let stiffness = omega * omega;
        let damping = 2.0 * REVEAL_DAMPING_RATIO * omega;
        let mut remaining = dt.min(0.1);
        let step = 1.0 / 240.0;
        while remaining > 0.0 {
            let h = remaining.min(step);
            let accel = -stiffness * (self.position - target) - damping * self.velocity;
            self.velocity += accel * h;
            self.position += self.velocity * h;
            remaining -= h;
        }
        self.settled()
    }

    /// 位置与速度都到位才算停。
    pub fn settled(&self) -> bool {
        (self.position - self.target).abs() < 0.001 && self.velocity.abs() < 0.02
    }
}

/// 展开箭头：与面板共用同一进度，`chevron-down` 旋转 0°→180°。
///
/// 进度允许略微超过 1（弹簧过冲）：箭头会越过 180° 再回落，形成回弹。
pub fn reveal_chevron(progress: f32, color: u32, size: f32) -> gpui::Svg {
    icon("chevron-down", color, size).with_transformation(gpui::Transformation::rotate(
        gpui::radians(progress.clamp(0.0, 1.08) * std::f32::consts::PI),
    ))
}

/// 展开进度注册表：按元素 ID 索引的弹簧 + 各自的上一帧时间。
///
/// 存为 gpui 全局状态，让「哪一行在展开」与动效进度脱离视图状态存活，
/// 多视图共用同一套驱动（gpui-kit Accordion 的自绘等价物）。
struct RevealRegistry {
    springs: HashMap<String, (RevealSpring, Instant)>,
}

impl Default for RevealRegistry {
    fn default() -> Self {
        Self {
            springs: HashMap::new(),
        }
    }
}

impl gpui::Global for RevealRegistry {}

/// 取某条目的展开进度（0=收起，1=展开），并把弹簧推向目标。
///
/// 每帧渲染时对每行各调用一次：首次调用创建弹簧并从 0 起步展开；
/// 之后每帧由动画循环（`window.request_animation_frame`）驱动推进。
/// 收起完成（进度归零并静止）的条目会被移除，面板内容随之卸载。
pub fn reveal_progress(
    id: impl Into<ElementId>,
    expanded: bool,
    window: &mut Window,
    cx: &mut gpui::App,
) -> f32 {
    let key = format!("{:?}", id.into());
    cx.update_default_global(|registry: &mut RevealRegistry, _| {
        let now = Instant::now();
        let entry = registry
            .springs
            .entry(key.clone())
            .or_insert_with(|| (RevealSpring::new(0.0), now));
        let (spring, last) = entry;
        let dt = now.duration_since(*last).as_secs_f32().min(0.1);
        *last = now;
        spring.set_target(if expanded { 1.0 } else { 0.0 });
        spring.advance(dt);
        let position = spring.position();
        // 收起完成（归零且静止）→ 移除条目，面板内容随之卸载。
        let settled = spring.settled() && !expanded;
        if settled {
            registry.springs.remove(&key);
        } else {
            window.request_animation_frame();
        }
        position
    })
}

/// 展开箭头（横向变体）：`chevron-right` 旋转 0°→90°（右→下），其余同 `reveal_chevron`。
pub fn reveal_chevron_right(progress: f32, color: u32, size: f32) -> gpui::Svg {
    icon("chevron-right", color, size).with_transformation(gpui::Transformation::rotate(
        gpui::radians(progress.clamp(0.0, 1.08) * std::f32::consts::FRAC_PI_2),
    ))
}

/// 展开容器：按 `progress` 裁剪内容高度（内容高度取自上一帧测量，首次展开先量后放）。
///
/// 高度进度夹在 1.0 内：过冲只体现在箭头上，避免面板高出内容、让下方列表抖动。
pub fn reveal(id: impl Into<ElementId>, progress: f32, content: impl IntoElement) -> Reveal {
    Reveal {
        id: id.into(),
        progress: progress.max(0.0),
        content: content.into_any_element(),
    }
}

pub struct Reveal {
    id: ElementId,
    progress: f32,
    content: gpui::AnyElement,
}

#[derive(Clone, Copy, Default)]
struct RevealState {
    height: Option<Pixels>,
    width: Option<Pixels>,
}

impl gpui::Element for Reveal {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        global_id: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut gpui::App,
    ) -> (gpui::LayoutId, Self::RequestLayoutState) {
        let height = window.with_element_state(
            global_id.expect("Reveal must have an id"),
            |state: Option<RevealState>, _| {
                let state = state.unwrap_or_default();
                (state.height, state)
            },
        );
        let mut style = gpui::Style::default();
        style.size.width = gpui::relative(1.0).into();
        style.size.height = px(height.map_or(0.0, |height| f32::from(height) * self.progress.min(1.0))).into();
        (window.request_layout(style, None, cx), ())
    }

    fn prepaint(
        &mut self,
        global_id: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: gpui::Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut gpui::App,
    ) -> Self::PrepaintState {
        if self.progress == 0.0 {
            return;
        }
        // 高度/宽度缓存：动画期间面板高度恒定，只有首帧或宽度变化才重新做
        // min-content 测量（两遍布局）；其余帧用缓存高度单遍布局，避免每帧测量开销。
        let cached = window.with_element_state(
            global_id.expect("Reveal must have an id"),
            |state: Option<RevealState>, _| {
                let state = state.unwrap_or_default();
                let width_unchanged = state.width == Some(bounds.size.width);
                let space = state
                    .height
                    .filter(|_| width_unchanged)
                    .map_or(gpui::AvailableSpace::MinContent, gpui::AvailableSpace::Definite);
                (space, state)
            },
        );
        let space = cached;
        let measured = self.content.layout_as_root(
            size(
                gpui::AvailableSpace::Definite(bounds.size.width),
                space,
            ),
            window,
            cx,
        );
        let changed = window.with_element_state(
            global_id.expect("Reveal must have an id"),
            |state: Option<RevealState>, _| {
                let mut state = state.unwrap_or_default();
                let changed = state.height != Some(measured.height)
                    || state.width != Some(bounds.size.width);
                state.height = Some(measured.height);
                state.width = Some(bounds.size.width);
                (changed, state)
            },
        );
        if changed {
            window.request_animation_frame();
        }
        window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
            self.content.prepaint_at(bounds.origin, window, cx);
        });
    }

    fn paint(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: gpui::Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        _: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut gpui::App,
    ) {
        if self.progress == 0.0 {
            return;
        }
        window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
            self.content.paint(window, cx);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reveal_spring_overshoots_then_settles() {
        let mut spring = RevealSpring::new(0.0);
        spring.set_target(1.0);
        let mut max: f32 = 0.0;
        let mut settled = false;
        for _ in 0..240 {
            settled = spring.advance(1.0 / 60.0);
            max = max.max(spring.position());
            if settled {
                break;
            }
        }
        assert!(settled, "弹簧应收敛到位");
        assert!(max > 1.0, "应有过冲（回弹），实际最大 {max}");
        assert!((spring.position() - 1.0).abs() < 0.01);
    }

    #[test]
    fn reveal_spring_collapses_back_to_zero() {
        let mut spring = RevealSpring::new(1.0);
        spring.set_target(0.0);
        let mut settled = false;
        for _ in 0..240 {
            settled = spring.advance(1.0 / 60.0);
            if settled {
                break;
            }
        }
        assert!(settled);
        assert!(spring.position().abs() < 0.01);
    }

    #[test]
    fn chain_move_remove_add() {
        let opts = ["best", "hires", "cd"];
        let mut chain: Vec<String> = vec!["best".into(), "cd".into()];
        apply_chain_edit(&mut chain, ChainEdit::Move(0, 1), &opts);
        assert_eq!(chain, vec!["cd".to_string(), "best".to_string()]);
        apply_chain_edit(&mut chain, ChainEdit::Remove(0), &opts);
        assert_eq!(chain, vec!["best".to_string()]);
        apply_chain_edit(&mut chain, ChainEdit::Add, &opts);
        assert_eq!(chain, vec!["best".to_string(), "hires".to_string()]);
        apply_chain_edit(&mut chain, ChainEdit::Add, &opts);
        assert_eq!(chain.len(), 3);
        apply_chain_edit(&mut chain, ChainEdit::Add, &opts);
        assert_eq!(chain.len(), 3);
    }
}
