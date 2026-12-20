//! 日志页：stderr logger 经 `reprise_net::log` sink 进 UI（mpsc → render 排干）。
//! 列表 + 清空按钮，不做单独抽屉。

use gpui::{div, px, rgb, prelude::*, Context, ParentElement, SharedString, Styled};

use reprise_net::log::{level_label, Level, LogRecord};

use crate::icons::icon;
use crate::RepriseApp;

const LOG_RING: usize = 500;

impl RepriseApp {
    pub fn append_logs(&mut self, lines: Vec<LogRecord>) {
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
        clear.interactivity().on_mouse_down(gpui::MouseButton::Left, cx.listener(|this, _, _, _| this.logs.clear()));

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
            .children(self.logs.iter().map(|rec| {
                // 按级别着色：ERROR 红 / WARN 橙 / DEBUG 灰 / INFO 默认前景色。
                let color = match rec.level {
                    Level::Error | Level::Critical => 0xef4444,
                    Level::Warning => 0xf59e0b,
                    Level::Debug => 0x6b7280,
                    Level::Info => pal.fg,
                };
                let mod_tag = if rec.module.is_empty() {
                    String::new()
                } else {
                    format!("[{}] ", rec.module)
                };
                let text = format!("[{}] {mod_tag}{}", level_label(rec.level), rec.message);
                div()
                    .text_sm()
                    .whitespace_normal()
                    .text_color(rgb(color))
                    .child(SharedString::from(text))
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