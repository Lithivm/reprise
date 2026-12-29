//! 通用交互/展示组件：统一鼠标点击（on_mouse_down + stop_propagation + notify）、
//! 图标按钮（tooltip/禁用态）、toggle chip、质量链拖拽编辑器、tooltip 视图。

use gpui::{
    AnyView, Context, Div, ElementId, Half, InteractiveElement, IntoElement, MouseButton,
    MouseDownEvent, ParentElement, Pixels, Point, Render, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Window, div, prelude::*, px, rgb, rgba, size,
};

use crate::RepriseApp;
use crate::icons::icon;
use crate::theme::{Palette, metrics};
use crate::i18n::{Lang, quality_label};

pub struct Dropdown {
    id: &'static str,
    bounds: gpui::Bounds<Pixels>,
    options: Vec<(String, String)>,
    current: String,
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
    id: &'static str,
    current: &str,
    options: Vec<(String, String)>,
    select: fn(&mut RepriseApp, &mut Context<RepriseApp>, &str, &str),
) -> Stateful<Div> {
    let display = options
        .iter()
        .find(|(key, _)| *key == current)
        .map_or_else(|| current.to_owned(), |(_, label)| label.clone());
    let current = current.to_owned();
    let measured = std::rc::Rc::new(std::cell::Cell::new(gpui::Bounds::<Pixels>::default()));
    let capture = measured.clone();
    let trigger = div()
        .id(id)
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
        .hover(move |style| style.border_color(rgb(pal.focus_accent())))
        .cursor_pointer()
        .child(display)
        .child(icon("chevron-down", pal.muted, 12.0))
        .child(
            gpui::canvas(move |bounds, _, _| capture.set(bounds), |_, _, _, _| {})
                .absolute()
                .inset_0(),
        );
    click(trigger, cx, move |this, window, cx| {
        this.open_drop = Some(Dropdown {
            id,
            bounds: measured.get(),
            options: options.clone(),
            current: current.clone(),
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
        let (id, select) = (menu.id, menu.select);
        let rows = menu
            .options
            .iter()
            .enumerate()
            .map(|(index, (key, label))| {
                let selected = key == &menu.current;
                let key = key.clone();
                let row = div()
                    .id((id, index))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .h(px(30.0))
                    .px(px(9.0))
                    .rounded_md()
                    .cursor_pointer()
                    .bg(rgb(if selected { pal.accent_soft } else { pal.card }))
                    .hover(move |style| style.bg(rgb(pal.card_hover)))
                    .child(label.clone())
                    .when(selected, |el| {
                        el.child(icon("check", pal.accent_text, 13.0))
                    });
                click(row, cx, move |this, window, cx| {
                    select(this, cx, id, &key);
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
            .child(scroll(id).max_h(px(220.0)).children(rows));
        let anchored = gpui::anchored()
            .attach(menu.bounds, gpui::Anchor::BottomLeft)
            .offset(gpui::point(px(0.0), px(metrics::XS)))
            .child(swallow(panel));
        let layer = div()
            .absolute()
            .inset_0()
            .occlude()
            .track_focus(&self.dropdown_focus)
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    this.close_dropdown(window, cx);
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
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
        .when(cfg!(windows), |el| el.pt(px(metrics::XS)))
}

pub fn page_header(pal: Palette, title: &'static str, subtitle: &'static str) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .flex_shrink_0()
        .child(
            div()
                .text_size(px(30.0))
                .font_weight(gpui::FontWeight::BOLD)
                .child(title),
        )
        .child(div().text_sm().text_color(rgb(pal.muted)).child(subtitle))
}

pub fn panel(pal: Palette) -> gpui_component::group_box::GroupBox {
    use gpui_component::group_box::GroupBox;
    // GroupBox 默认给内部 surface 加 16px gap；这里清零，让各调用方仍用自己的间距。
    let mut inner = div().gap(px(0.0));
    let inner_style = inner.style().clone();
    GroupBox::new()
        .content_style(inner_style)
        .bg(rgb(pal.card))
        .border_1()
        .border_color(rgb(pal.border))
        .rounded_xl()
        .min_w_0()
}

pub fn modal_base(pal: Palette, focus: &gpui::FocusHandle, panel: impl IntoElement) -> Div {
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
        .child(
            div()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(panel),
        )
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

pub fn scroll(id: &'static str) -> Stateful<Div> {
    div().id(id).flex_1().min_h_0().w_full().overflow_y_scroll()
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
pub fn swallow<E: IntoElement>(el: E) -> Div {
    div()
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .child(el)
}

struct TooltipView {
    text: SharedString,
    pal: Palette,
}

impl Render for TooltipView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(metrics::SM))
            .py(px(metrics::XS))
            .rounded_md()
            .bg(rgb(self.pal.card_hover))
            .text_color(rgb(self.pal.fg))
            .text_sm()
            .shadow_md()
            .child(self.text.clone())
    }
}

/// 给交互元素挂 tooltip（元素需带 id 以便 hover 命中）。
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
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ButtonKind {
    Primary,
    Secondary,
    Danger,
}

/// 文字按钮（可带图标 / 禁用态），用于登录、弹窗确认等主要操作。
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
        .bg(rgb(if active { pal.accent_soft } else { pal.card }))
        .text_color(rgb(if active { pal.fg } else { pal.muted }))
        .when(active, |el| el.child(icon("check", pal.accent_text, 12.0)))
        .child(label.into())
        .hover(move |s| {
            s.bg(rgb(if active {
                pal.accent_soft
            } else {
                pal.card_hover
            }))
        });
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

#[cfg(test)]
mod tests {
    use super::*;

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
