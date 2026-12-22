//! 全局提示：toast、常驻告警条、通用对话框（含错误详情）。
//!
//! 数据层与渲染分离：`ToastCenter` 只做入队/过期/上限，渲染时按当前时间裁剪，
//! 便于单测；`NoticeBar` 与 `DialogState` 由 `RepriseApp` 持有单实例。

use std::time::{Duration, Instant};

use gpui::{
    ClipboardItem, Context, Div, FontWeight, KeyDownEvent, ParentElement, Styled, Window, div,
    prelude::*, px, relative, rgb, rgba,
};

use crate::widgets::{self, ButtonKind};
use crate::{RepriseApp, Tab};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Info,
    Success,
    Warning,
    Error,
}

impl Tone {
    pub fn color(self, pal: crate::theme::Palette) -> u32 {
        match self {
            Tone::Info => pal.accent_text,
            Tone::Success => pal.ok,
            Tone::Warning => pal.warn,
            Tone::Error => pal.danger,
        }
    }

    fn background(self, pal: crate::theme::Palette) -> u32 {
        match self {
            Tone::Info => pal.accent_soft,
            Tone::Success => pal.card_hover,
            Tone::Warning => pal.card_hover,
            Tone::Error => pal.danger_bg,
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Tone::Info => "information-circle",
            Tone::Success => "check",
            Tone::Warning | Tone::Error => "exclamation-triangle",
        }
    }

    fn ttl(self) -> Duration {
        match self {
            Tone::Info | Tone::Success => Duration::from_secs(4),
            Tone::Warning => Duration::from_secs(8),
            Tone::Error => Duration::from_secs(12),
        }
    }
}

#[derive(Clone)]
pub struct Toast {
    pub id: u64,
    pub tone: Tone,
    pub title: String,
    pub detail: Option<String>,
    expires_at: Instant,
}

impl Toast {
    fn is_expired(&self, now: Instant) -> bool {
        now >= self.expires_at
    }
}

/// toast 栈：最多保留 4 条，超出挤掉最旧一条。
pub struct ToastCenter {
    toasts: Vec<Toast>,
    seq: u64,
}

impl Default for ToastCenter {
    fn default() -> Self {
        Self {
            toasts: Vec::new(),
            seq: 0,
        }
    }
}

impl ToastCenter {
    pub fn toasts(&self) -> &[Toast] {
        &self.toasts
    }

    pub fn is_empty(&self) -> bool {
        self.toasts.is_empty()
    }

    pub fn push(&mut self, tone: Tone, title: impl Into<String>, detail: Option<String>) {
        self.seq += 1;
        self.toasts.push(Toast {
            id: self.seq,
            tone,
            title: title.into(),
            detail,
            expires_at: Instant::now() + tone.ttl(),
        });
        if self.toasts.len() > 4 {
            self.toasts.remove(0);
        }
    }

    pub fn prune(&mut self, now: Instant) {
        self.toasts.retain(|toast| !toast.is_expired(now));
    }

    pub fn remove(&mut self, id: u64) {
        self.toasts.retain(|toast| toast.id != id);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum NoticeAction {
    OpenSettings,
}

pub struct NoticeBar {
    pub id: &'static str,
    pub tone: Tone,
    pub title: String,
    pub text: Option<String>,
    pub action: Option<NoticeAction>,
}

#[derive(Clone, PartialEq, Eq)]
pub enum DialogAction {
    Close,
    OpenSettings,
    DeleteLibraryAlbum {
        paths: Vec<String>,
    },
}

pub struct DialogState {
    pub title: String,
    pub body: String,
    pub tone: Tone,
    pub copy: Option<String>,
    pub confirm_label: String,
    pub cancel_label: Option<String>,
    pub action: DialogAction,
}

impl RepriseApp {
    pub fn toast(&mut self, tone: Tone, title: impl Into<String>, detail: Option<String>) {
        self.toasts.push(tone, title, detail);
    }

    pub fn toast_success(&mut self, title: impl Into<String>) {
        self.toast(Tone::Success, title, None);
    }

    pub fn toast_error(&mut self, title: impl Into<String>, detail: impl Into<String>) {
        self.toast(Tone::Error, title, Some(detail.into()));
    }

    pub fn set_notice(&mut self, notice: NoticeBar) {
        self.notice = Some(notice);
    }

    pub fn dismiss_notice(&mut self) {
        self.notice = None;
    }

    pub fn open_dialog(
        &mut self,
        dialog: DialogState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_drop = None;
        self.dialog = Some(dialog);
        self.dialog_focus.focus(window, cx);
        cx.notify();
    }

    pub fn show_error_detail(
        &mut self,
        title: impl Into<String>,
        body: impl Into<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let body = body.into();
        self.open_dialog(
            DialogState {
                title: title.into(),
                copy: Some(body.clone()),
                body,
                tone: Tone::Error,
                confirm_label: self.t("close").to_owned(),
                cancel_label: None,
                action: DialogAction::Close,
            },
            window,
            cx,
        );
    }

    pub fn close_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dialog = None;
        window.blur(cx);
    }

    fn run_dialog_action(
        &mut self,
        action: DialogAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            DialogAction::OpenSettings => self.select_tab(Tab::Settings, cx),
            DialogAction::DeleteLibraryAlbum { paths } => self.library_delete_album(paths, cx),
            DialogAction::Close => {}
        }
        self.close_dialog(window, cx);
    }

    pub fn render_noticebar(&mut self, cx: &mut Context<Self>) -> Option<gpui::Stateful<Div>> {
        let pal = self.pal();
        let notice = self.notice.as_ref()?;
        let tone = notice.tone;
        let accent = tone.color(pal);
        let mut bar = div()
            .id(notice.id)
            .flex()
            .items_center()
            .gap_3()
            .mx(px(24.0))
            .mt(px(16.0))
            .px(px(14.0))
            .py(px(10.0))
            .rounded_lg()
            .border_1()
            .border_color(rgb(accent))
            .bg(rgb(tone.background(pal)))
            .child(crate::icons::icon(tone.icon(), accent, 20.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(notice.title.clone()),
                    )
                    .when_some(notice.text.clone(), |el, text| {
                        el.child(
                            div()
                                .text_sm()
                                .text_color(rgb(pal.muted))
                                .child(text),
                        )
                    }),
            );
        if let Some(action) = notice.action {
            let label = match action {
                NoticeAction::OpenSettings => self.t("notice_open_settings"),
            };
            bar = bar.child(widgets::text_button(
                ("notice-action", action as usize),
                None,
                label,
                pal,
                ButtonKind::Secondary,
                false,
                cx,
                move |this, window, cx| {
                    match action {
                        NoticeAction::OpenSettings => this.select_tab(Tab::Settings, cx),
                    }
                    this.dismiss_notice();
                    let _ = window;
                },
            ));
        }
        bar = bar.child(widgets::icon_button(
            "notice-close",
            "x-mark",
            self.t("close"),
            pal,
            false,
            false,
            cx,
            move |this, _, cx| {
                this.dismiss_notice();
                cx.notify();
            },
        ));
        Some(bar)
    }

    pub fn render_dialog(&mut self, cx: &mut Context<Self>) -> Option<Div> {
        let pal = self.pal();
        let dialog = self.dialog.as_ref()?;
        let tone = dialog.tone;
        let accent = tone.color(pal);
        let copy = dialog.copy.clone();
        let action = dialog.action.clone();
        let cancel_label = dialog.cancel_label.clone();
        let mut buttons = div().flex().items_center().gap_2();
        if let Some(copy) = copy {
            let copied = self.dialog_copied;
            let label = if copied { self.t("copied") } else { self.t("copy") };
            buttons = buttons.child(widgets::text_button(
                "dialog-copy",
                Some("document-text"),
                label,
                pal,
                ButtonKind::Secondary,
                false,
                cx,
                move |this, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                    this.dialog_copied = true;
                    cx.notify();
                },
            ));
        }
        buttons = buttons.child(div().flex_1());
        if let Some(cancel_label) = cancel_label {
            buttons = buttons.child(widgets::text_button(
                "dialog-cancel",
                None,
                cancel_label,
                pal,
                ButtonKind::Secondary,
                false,
                cx,
                |this, window, cx| this.close_dialog(window, cx),
            ));
        }
        buttons = buttons.child(widgets::text_button(
            "dialog-confirm",
            None,
            dialog.confirm_label.clone(),
            pal,
            if tone == Tone::Error {
                ButtonKind::Danger
            } else {
                ButtonKind::Primary
            },
            false,
            cx,
            move |this, window, cx| this.run_dialog_action(action.clone(), window, cx),
        ));
        let panel = div()
            .flex()
            .flex_col()
            .w(px(640.0))
            .max_h(relative(0.78))
            .min_h_0()
            .gap_4()
            .p(px(20.0))
            .rounded_xl()
            .border_1()
            .border_color(rgb(accent))
            .bg(rgb(pal.card))
            .shadow_lg()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(crate::icons::icon(tone.icon(), accent, 20.0))
                    .child(
                        div()
                            .flex_1()
                            .text_lg()
                            .font_weight(FontWeight::BOLD)
                            .child(dialog.title.clone()),
                    ),
            )
            .child(
                div()
                    .id("dialog-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .rounded_lg()
                    .border_1()
                    .border_color(rgb(pal.border))
                    .bg(rgb(pal.bg))
                    .p(px(12.0))
                    .font_family("Consolas")
                    .text_sm()
                    .text_color(rgb(pal.fg))
                    .child(dialog.body.clone()),
            )
            .child(buttons);
        let overlay = div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .p(px(24.0))
            .bg(rgba(pal.overlay))
            .occlude()
            .track_focus(&self.dialog_focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    this.close_dialog(window, cx);
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .child(widgets::swallow(panel));
        Some(overlay)
    }

    pub fn render_toasts(&mut self, cx: &mut Context<Self>) -> Option<Div> {
        self.toasts.prune(Instant::now());
        if self.toasts.is_empty() {
            return None;
        }
        let pal = self.pal();
        let mut stack = div()
            .absolute()
            .right(px(20.0))
            .bottom(px(20.0))
            .flex()
            .flex_col()
            .gap_2()
            .w(px(360.0));
        for toast in self.toasts.toasts() {
            let tone = toast.tone;
            let accent = tone.color(pal);
            let id = toast.id;
            let detail = toast.detail.clone();
            let title = toast.title.clone();
            let close = widgets::click(
                div()
                    .id(("toast-close", id))
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(22.0))
                    .rounded_md()
                    .text_color(rgb(pal.muted))
                    .hover(move |s| s.bg(rgb(pal.card_hover)).text_color(rgb(pal.fg)))
                    .cursor_pointer()
                    .child(crate::icons::icon("x-mark", pal.muted, 14.0)),
                cx,
                move |this, _, cx| {
                    this.toasts.remove(id);
                    cx.notify();
                },
            );
            let mut card = div()
                .id(("toast", id))
                .flex()
                .flex_col()
                .gap_2()
                .p(px(12.0))
                .rounded_lg()
                .border_1()
                .border_color(rgb(accent))
                .bg(rgb(pal.card))
                .shadow_lg()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(crate::icons::icon(tone.icon(), accent, 16.0))
                        .child(
                            div()
                                .flex_1()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(title),
                        )
                        .child(close),
                );
            if let Some(detail) = detail {
                card = card.child(
                    div()
                        .text_sm()
                        .text_color(rgb(pal.muted))
                        .line_height(relative(1.35))
                        .child(detail),
                );
                card = card.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(rgb(accent))
                        .child(self.t("toast_error_hint")),
                );
                card = widgets::click(card.cursor_pointer(), cx, move |this, window, cx| {
                    let Some(toast) = this
                        .toasts
                        .toasts()
                        .iter()
                        .find(|toast| toast.id == id)
                        .cloned()
                    else {
                        return;
                    };
                    this.toasts.remove(id);
                    let title = toast.title;
                    let detail = toast.detail.unwrap_or_default();
                    this.show_error_detail(title, detail, window, cx);
                });
            }
            stack = stack.child(card);
        }
        Some(stack)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toast_center_keeps_latest_four() {
        let mut center = ToastCenter::default();
        for index in 0..6 {
            center.push(Tone::Info, format!("toast {index}"), None);
        }
        let titles: Vec<_> = center
            .toasts()
            .iter()
            .map(|toast| toast.title.as_str())
            .collect();
        assert_eq!(titles, ["toast 2", "toast 3", "toast 4", "toast 5"]);
    }

    #[test]
    fn toast_center_prunes_expired() {
        let mut center = ToastCenter::default();
        center.push(Tone::Info, "short", None);
        center.toasts[0].expires_at = Instant::now() - Duration::from_secs(1);
        center.prune(Instant::now());
        assert!(center.is_empty());
    }

    #[test]
    fn toast_center_remove_by_id() {
        let mut center = ToastCenter::default();
        center.push(Tone::Info, "keep", None);
        center.push(Tone::Error, "drop", Some("detail".into()));
        let id = center.toasts()[1].id;
        center.remove(id);
        assert_eq!(center.toasts().len(), 1);
        assert_eq!(center.toasts()[0].title, "keep");
    }
}
