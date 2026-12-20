//! 日志页：接收运行时日志，按级别筛选最近 500 条记录。

use gpui::{ClipboardItem, Context, Div, FontWeight, div, prelude::*, px, rgb};
use reprise_net::log::{Level, LogRecord, level_label};

use crate::{RepriseApp, widgets};

const LOG_RING: usize = 500;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LogFilter {
    All,
    Exact(Level),
    Errors,
}

impl LogFilter {
    fn shows(self, level: Level) -> bool {
        match self {
            Self::All => true,
            Self::Exact(expected) => expected == level,
            Self::Errors => matches!(level, Level::Error | Level::Critical),
        }
    }
}

impl RepriseApp {
    pub fn append_logs(&mut self, lines: Vec<LogRecord>) {
        self.logs.extend(lines);
        let excess = self.logs.len().saturating_sub(LOG_RING);
        self.logs.drain(..excess);
    }

    fn visible_logs(&self, query: &str) -> impl Iterator<Item = &LogRecord> {
        let query = query.trim().to_lowercase();
        self.logs.iter().filter(move |record| {
            self.log_filter.shows(record.level) && matches_query(record, &query)
        })
    }

    pub fn view_logs(&mut self, cx: &mut Context<Self>) -> Div {
        let pal = self.pal();
        let clear = widgets::icon_button(
            "logs-clear",
            "trash",
            self.t("clear"),
            pal,
            false,
            self.logs.is_empty(),
            cx,
            |this, _, _| this.logs.clear(),
        );
        let mut controls = div()
            .flex()
            .flex_wrap()
            .gap_2()
            .items_center()
            .flex_1()
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(pal.muted))
                    .child(self.t("log_level")),
            );
        for (index, (name, filter)) in [
            (self.t("log_all"), LogFilter::All),
            ("DEBUG", LogFilter::Exact(Level::Debug)),
            ("INFO", LogFilter::Exact(Level::Info)),
            ("WARN", LogFilter::Exact(Level::Warning)),
            ("ERROR", LogFilter::Errors),
        ]
        .into_iter()
        .enumerate()
        {
            controls = controls.child(widgets::chip(
                ("log-filter", index),
                name,
                self.log_filter == filter,
                pal,
                cx,
                move |this, _, _| this.log_filter = filter,
            ));
        }
        let query = self.log_query.read(cx).content();
        let shown = self.visible_logs(&query).count();
        let copy = widgets::chip(
            "logs-copy",
            self.t("log_copy"),
            false,
            pal,
            cx,
            |this, _, cx| {
                let query = this.log_query.read(cx).content();
                let text = this
                    .visible_logs(&query)
                    .map(format_record)
                    .collect::<Vec<_>>()
                    .join("\n");
                if !text.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
            },
        );
        let mut page = widgets::page()
            .child(widgets::page_header(
                pal,
                self.t("tab_logs"),
                self.t("logs_subtitle"),
            ))
            .child(
                widgets::panel(pal)
                    .flex()
                    .gap_3()
                    .p(px(12.0))
                    .items_center()
                    .child(controls)
                    .child(widgets::badge(
                        pal.card_hover,
                        pal.muted,
                        format!("{shown} / {}", self.logs.len()),
                    ))
                    .when(shown > 0, |el| el.child(copy))
                    .child(clear),
            )
            .child(div().flex_shrink_0().child(self.log_query.clone()));
        if shown == 0 {
            page = page.child(widgets::empty(
                pal,
                "document-text",
                self.t("log_empty"),
                self.t(if self.logs.is_empty() {
                    "log_empty_hint"
                } else {
                    "log_filter_empty"
                }),
            ));
        } else {
            let lines = widgets::panel(pal).flex().flex_col().children(
                self.visible_logs(&query)
                    .enumerate()
                    .map(|(index, record)| {
                        let color = match record.level {
                            Level::Error | Level::Critical => pal.danger,
                            Level::Warning => pal.warn,
                            Level::Debug => pal.muted,
                            Level::Info => pal.fg,
                        };
                        div()
                            .flex()
                            .items_start()
                            .gap_3()
                            .px(px(12.0))
                            .py(px(9.0))
                            .when(index > 0, |el| {
                                el.border_t_1().border_color(rgb(pal.border))
                            })
                            .child(div().w(px(66.0)).flex_shrink_0().child(widgets::badge(
                                pal.card_hover,
                                color,
                                level_label(record.level),
                            )))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_sm()
                                    .whitespace_normal()
                                    .when(!record.module.is_empty(), |el| {
                                        el.child(
                                            div()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_size(px(12.0))
                                                .text_color(rgb(pal.muted))
                                                .child(record.module.clone()),
                                        )
                                    })
                                    .child(div().child(record.message.clone())),
                            )
                    }),
            );
            page = page.child(widgets::scroll("logs-scroll").child(lines));
        }
        page
    }
}

fn matches_query(record: &LogRecord, query: &str) -> bool {
    query.is_empty()
        || record.module.to_lowercase().contains(query)
        || record.message.to_lowercase().contains(query)
}

fn format_record(record: &LogRecord) -> String {
    if record.module.is_empty() {
        format!("[{}] {}", level_label(record.level), record.message)
    } else {
        format!(
            "[{}] [{}] {}",
            level_label(record.level),
            record.module,
            record.message
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_matches_module_and_message_and_copy_preserves_context() {
        let record = LogRecord {
            level: Level::Warning,
            module: "Worker".into(),
            message: "Request timed out".into(),
        };
        assert!(matches_query(&record, "worker"));
        assert!(matches_query(&record, "timed out"));
        assert!(!matches_query(&record, "success"));
        assert_eq!(format_record(&record), "[WARN] [Worker] Request timed out");
    }

    #[test]
    fn error_filter_keeps_critical_records() {
        assert!(LogFilter::Errors.shows(Level::Error));
        assert!(LogFilter::Errors.shows(Level::Critical));
        assert!(!LogFilter::Errors.shows(Level::Warning));
        assert!(!LogFilter::Exact(Level::Debug).shows(Level::Info));
        assert!(LogFilter::All.shows(Level::Info));
    }
}
