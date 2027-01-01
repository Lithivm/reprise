//! 日志页：接收运行时日志，按显示级别筛选最近 500 条记录。

use gpui::{ClipboardItem, Context, Div, FontWeight, div, prelude::*, px, relative, rgb};
use reprise_net::log::{Level, LogRecord, level_label};

use crate::{RepriseApp, widgets};

const LOG_RING: usize = 500;
const AUTO_SCROLL_SLACK: f32 = 24.0;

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
    /// 日志级别筛选菜单覆盖层：单选（选中后关闭），当前筛选项勾选态。
    pub fn render_log_filter_menu_overlay(&mut self, cx: &mut Context<Self>) -> Option<Div> {
        if !self.log_filter_menu_open {
            return None;
        }
        let pal = self.pal();
        let bounds = self.log_filter_menu_bounds?;
        let current = self.log_filter;
        let options = [
            ("log-filter-all", self.t("log_all").to_owned(), LogFilter::All),
            (
                "log-filter-debug",
                "DEBUG".to_owned(),
                LogFilter::Exact(Level::Debug),
            ),
            (
                "log-filter-info",
                "INFO".to_owned(),
                LogFilter::Exact(Level::Info),
            ),
            (
                "log-filter-warn",
                "WARN".to_owned(),
                LogFilter::Exact(Level::Warning),
            ),
            ("log-filter-error", "ERROR".to_owned(), LogFilter::Errors),
        ];
        let entries = options
            .into_iter()
            .map(|(id, label, filter)| crate::view_library::MenuEntry {
                id,
                icon_name: "funnel",
                label,
                danger: false,
                sep_before: false,
                checked: current == filter,
                keep_open: false,
                on_remove: None,
                action: std::rc::Rc::new(move |this, _, cx| {
                    this.log_filter = filter;
                    cx.notify();
                }),
            })
            .collect();
        let panel = self.render_menu_panel(entries, pal, cx);
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(|this, _, window, cx| this.close_app_menu(window, cx)),
                )
                .on_mouse_down(
                    gpui::MouseButton::Right,
                    cx.listener(|this, _, window, cx| this.close_app_menu(window, cx)),
                )
                .child(
                    gpui::anchored()
                        .attach(bounds, gpui::Anchor::BottomLeft)
                        .offset(gpui::point(px(0.0), px(4.0)))
                        .child(widgets::swallow(panel)),
                ),
        )
    }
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

    fn log_near_bottom(&self) -> bool {
        let max = f32::from(self.log_scroll.max_offset().y);
        let offset = f32::from(self.log_scroll.offset().y);
        max + offset <= AUTO_SCROLL_SLACK
    }

    pub fn view_logs(&mut self, cx: &mut Context<Self>) -> Div {
        let pal = self.pal();
        let near_bottom = self.log_near_bottom();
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
        // 筛选收为搜索框右侧的纯图标按钮（勾选态用 accent 色），级别菜单展开同目录菜单形态。
        let filter_icon_color = if self.log_filter == LogFilter::All {
            pal.muted
        } else {
            pal.fg
        };
        let filter_bounds =
            std::rc::Rc::new(std::cell::Cell::new(gpui::Bounds::<gpui::Pixels>::default()));
        let filter_capture = filter_bounds.clone();
        let filter_button = div()
            .id("log-filter-btn")
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .size(px(32.0))
            .rounded_md()
            .cursor_pointer()
            .hover(move |s| s.bg(rgb(pal.card_hover)))
            .child(crate::icons::icon("funnel", filter_icon_color, 15.0))
            .child(
                gpui::canvas(move |bounds, _, _| filter_capture.set(bounds), |_, _, _, _| {})
                    .absolute()
                    .inset_0(),
            );
        let filter_bounds_for_open = filter_bounds.clone();
        let filter_button = widgets::click(
            widgets::attach_tooltip(filter_button, self.t("log_level"), pal),
            cx,
            move |this, window, cx| {
                // gpui-kit menu：打开时键盘高亮定位首项并接管焦点。
                this.log_filter_menu_open = true;
                this.log_filter_menu_bounds = Some(filter_bounds_for_open.get());
                this.menu_highlight = 0;
                this.menu_focus.focus(window, cx);
                cx.notify();
            },
        );
        let controls = div()
            .flex()
            .flex_wrap()
            .gap_2()
            .items_center()
            .flex_shrink_0()
            .child(
                div()
                    .w(px(220.0))
                    .flex_shrink_0()
                    .child(self.log_query.clone()),
            )
            .child(filter_button);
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
                    this.toast_success(this.t("copied"));
                }
            },
        );
        let sort_desc = self.settings.log_sort_desc;
        // 控件与表头合并为一行：列标签 + 右侧计数/复制/清空/搜索/筛选。
        let mut page = widgets::page().child(
            div()
                .flex()
                .gap_3()
                .pb(px(12.0))
                .border_b_1()
                .border_color(rgb(pal.border))
                .items_center()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px(px(4.0))
                        .h(px(28.0))
                        .text_xs()
                        .text_color(rgb(pal.muted))
                        .flex_1()
                        .min_w_0()
                        .child(widgets::click(
                            div()
                                .w(px(64.0))
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .gap_1()
                                .text_color(rgb(if sort_desc { pal.fg } else { pal.muted }))
                                .child(self.t("log_col_time"))
                                // DataTable 排序指示器语义：明确的方向箭头（降序向下、升序向上）。
                                .child(crate::icons::icon(
                                    if sort_desc {
                                        "bars-arrow-down"
                                    } else {
                                        "bars-arrow-up"
                                    },
                                    pal.fg,
                                    11.0,
                                )),
                            cx,
                            |this, _, cx| {
                                this.settings.log_sort_desc = !this.settings.log_sort_desc;
                                if let Err(error) = this
                                    .settings
                                    .save(std::path::Path::new(crate::settings::CONFIG_PATH))
                                {
                                    this.toast_error(this.t("save_failed"), error.to_string());
                                }
                                cx.notify();
                            },
                        ))
                        .child(div().w(px(46.0)).flex_shrink_0().child(self.t("log_level")))
                        .child(div().w(px(150.0)).flex_shrink_0().child(self.t("log_col_module")))
                        .child(self.t("log_col_message")),
                )
                .child(widgets::badge(
                    pal.card_hover,
                    pal.muted,
                    format!("{shown} / {}", self.logs.len()),
                ))
                .when(shown > 0, |el| el.child(copy))
                .child(clear)
                .child(controls),
        );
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
            // 降序时不自动滚底（新日志在顶部）。
            if !self.settings.log_sort_desc && near_bottom {
                self.log_scroll.scroll_to_bottom();
            }
            let mut records: Vec<&LogRecord> = self.visible_logs(&query).collect();
            if sort_desc {
                records.reverse();
            }
            let lines = div().flex().flex_col().children(
                records
                    .into_iter()
                    .enumerate()
                    .map(|(index, record)| {
                        let (row_bg, color) = match record.level {
                            Level::Error | Level::Critical => {
                                (Some(pal.danger_bg), pal.danger)
                            }
                            Level::Warning => (Some(pal.card_hover), pal.warn),
                            Level::Debug => (None, pal.muted),
                            Level::Info => (None, pal.fg),
                        };
                        div()
                            .flex()
                            .items_start()
                            .gap_2()
                            .px(px(4.0))
                            .py(px(6.0))
                            .font_family("Consolas")
                            .text_size(px(12.0))
                            .line_height(relative(1.4))
                            .when_some(row_bg, |el, bg| el.bg(rgb(bg)))
                            .when(index > 0, |el| {
                                el.border_t_1().border_color(rgb(pal.border))
                            })
                            .child(
                                div()
                                    .w(px(64.0))
                                    .flex_shrink_0()
                                    .text_color(rgb(pal.muted))
                                    .child(record.timestamp.clone()),
                            )
                            .child(
                                div()
                                    .w(px(46.0))
                                    .flex_shrink_0()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(color))
                                    .child(level_label(record.level)),
                            )
                            .child(
                                div()
                                    .w(px(150.0))
                                    .flex_shrink_0()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(rgb(pal.muted))
                                    .child(record.module.clone()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .whitespace_normal()
                                    .text_color(rgb(match record.level {
                                        Level::Warning => pal.warn,
                                        Level::Error | Level::Critical => pal.danger,
                                        _ => pal.fg,
                                    }))
                                    .child(record.message.clone()),
                            )
                    }),
            );
            page = page.child(
                widgets::scroll("logs-scroll")
                    .track_scroll(&self.log_scroll)
                    .child(lines),
            );
        }
        page.child(
            div()
                .flex_shrink_0()
                .text_size(px(12.0))
                .text_color(rgb(pal.muted))
                .child(self.t("log_file_hint")),
        )
    }
}

fn matches_query(record: &LogRecord, query: &str) -> bool {
    query.is_empty()
        || record.module.to_lowercase().contains(query)
        || record.message.to_lowercase().contains(query)
}

fn format_record(record: &LogRecord) -> String {
    if record.module.is_empty() {
        format!(
            "[{}] [{}] {}",
            record.timestamp,
            level_label(record.level),
            record.message
        )
    } else {
        format!(
            "[{}] [{}] [{}] {}",
            record.timestamp,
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
            timestamp: "12:34:56".into(),
            level: Level::Warning,
            module: "Worker".into(),
            message: "Request timed out".into(),
        };
        assert!(matches_query(&record, "worker"));
        assert!(matches_query(&record, "timed out"));
        assert!(!matches_query(&record, "success"));
        assert_eq!(
            format_record(&record),
            "[12:34:56] [WARN] [Worker] Request timed out"
        );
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
