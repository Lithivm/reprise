//! 日志页：stderr logger 经 `reprise_net::log` sink 进 UI（mpsc → render 排干）。
//! 列表 + 清空按钮，不做单独抽屉。

use gpui::{div, px, rgb, prelude::*, Context, ParentElement, SharedString, Styled};

use reprise_net::log::{level_label, Level, LogRecord};

use crate::widgets;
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
        let clear = widgets::icon_button(
            "logs-clear",
            "trash",
            self.t("clear"),
            pal,
            false,
            false,
            cx,
            |this, _, _| this.logs.clear(),
        );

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

        let lines = div().flex().flex_col().children(self.logs.iter().map(|rec| {
            // 按级别着色：ERROR 危险色 / WARN 警告色 / DEBUG 灰 / INFO 默认前景色。
            let color = match rec.level {
                Level::Error | Level::Critical => pal.danger,
                Level::Warning => pal.warn,
                Level::Debug => pal.muted,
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
            .min_w_0()
            .flex()
            .flex_col()
            .gap_2()
            .p(px(16.0))
            .child(clear)
            .child(
                div()
                    .id("logs-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(lines),
            )
    }
}
