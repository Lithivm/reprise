//! 日志页：stderr logger 经 `reprise_net::log` sink 进 UI（mpsc → render 排干）。
//! 列表 + 清空按钮，不做单独抽屉。

use gpui::{div, px, rgb, prelude::*, Context, ParentElement, SharedString, Styled};

use crate::icons::icon;
use crate::RepriseApp;

const LOG_RING: usize = 500;

impl RepriseApp {
    pub fn append_logs(&mut self, lines: Vec<String>) {
        self.logs.extend(lines);
        if self.logs.len() > LOG_RING {
            let drop = self.logs.len() - LOG_RING;
            self.logs.drain(..drop);
        }
    }

    pub fn view_logs(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let pal = self.pal();
        let mut clear = div()
            .px(px(10.0))
            .py(px(4.0))
            .rounded_md()
            .bg(rgb(pal.card_hover))
            .cursor_pointer()
            .child(icon("trash", pal.fg, 16.0));
        clear.interactivity().on_click(cx.listener(|this, _, _, _| this.logs.clear()));

        if self.logs.is_empty() {
            return div()
                .flex_1()
                .flex()
                .flex_col()
                .gap_2()
                .p(px(16.0))
                .child(clear)
                .child(div().text_color(rgb(pal.muted)).child(SharedString::from(self.t("log_empty"))));
        }

        let lines = div()
            .flex()
            .flex_col()
            .gap_0()
            .children(self.logs.iter().map(|line| {
                div()
                    .text_sm()
                    .whitespace_normal()
                    .child(SharedString::from(line.clone()))
            }));

        div()
            .flex_1()
            .flex()
            .flex_col()
            .gap_2()
            .p(px(16.0))
            .child(clear)
            .child(lines)
    }
}