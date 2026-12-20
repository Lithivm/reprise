//! 队列页：横条瀑布卡。左=信息，右=进度条+自适应速度；右上=打开文件位置；
//! 失败卡变色+原地重试。**不做暂停/继续**（编排层无取消令牌）。

use gpui::{div, px, rgb, prelude::*, Context, ParentElement, SharedString, Styled};

use crate::widgets;
use crate::{ItemStatus, RepriseApp};

impl RepriseApp {
    pub fn view_queue(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let pal = self.pal();
        if self.queue.is_empty() {
            return div()
                .flex_1()
                .p(px(16.0))
                .text_color(rgb(pal.muted))
                .child(SharedString::from(self.t("queue_empty")));
        }
        let mut rows = div().flex().flex_col().gap_2();
        for idx in 0..self.queue.len() {
            let card = self.render_queue_card(idx, cx);
            rows = rows.child(card);
        }
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .p(px(16.0))
            .child(
                div()
                    .id("queue-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(rows),
            )
    }

    fn render_queue_card(&mut self, idx: usize, cx: &mut Context<Self>) -> gpui::Div {
        let pal = self.pal();
        let item = &self.queue[idx];
        let pct = if item.bytes_total > 0 {
            (item.bytes_done as f64 / item.bytes_total as f64).min(1.0)
        } else {
            0.0
        };
        let status_text = match item.status {
            ItemStatus::Running => {
                let speed = if item.speed_bps > 0.0 {
                    format!("{} · ", crate::fmt_speed(item.speed_bps))
                } else {
                    String::new()
                };
                format!("{}{}%", speed, (pct * 100.0) as u32)
            }
            ItemStatus::Done => match item.out_paths.first() {
                Some(path) => format!("{} → {}", self.t("done"), path),
                None => self.t("done").to_owned(),
            },
            ItemStatus::Failed => {
                format!("{}: {}", self.t("failed"), item.error.clone().unwrap_or_default())
            }
        };
        let bar_color = match item.status {
            ItemStatus::Failed => pal.danger,
            ItemStatus::Done => pal.ok,
            ItemStatus::Running => pal.bar,
        };
        let has_path = item.status == ItemStatus::Done && !item.out_paths.is_empty();
        let path = item.out_paths.first().cloned().unwrap_or_default();
        let failed = item.status == ItemStatus::Failed;
        let label = format!("{} · {}", item.source, item.label);

        let mut right = div().flex().flex_row().gap_2().items_center().flex_shrink_0();
        if has_path {
            right = right.child(widgets::icon_button(
                ("queue-open", idx),
                "folder-open",
                self.t("open_loc"),
                pal,
                false,
                false,
                cx,
                move |_, _, _| RepriseApp::open_location(&path),
            ));
        }
        if failed {
            right = right.child(widgets::icon_button(
                ("queue-retry", idx),
                "arrow-path",
                self.t("retry"),
                pal,
                false,
                false,
                cx,
                move |this, _, _| this.retry_item(idx),
            ));
        }

        div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap_2()
            .items_center()
            .justify_between()
            .p(px(8.0))
            .rounded_md()
            .bg(rgb(if failed { pal.danger_bg } else { pal.card }))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .flex_1()
                    .min_w_0()
                    .child(div().child(SharedString::from(label)))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap_2()
                            .items_center()
                            .child(
                                div()
                                    .w(px(240.0))
                                    .h(px(8.0))
                                    .rounded_full()
                                    .bg(rgb(pal.card_hover))
                                    .child(
                                        div()
                                            .h(px(8.0))
                                            .rounded_full()
                                            .w(px((240.0 * pct) as f32))
                                            .bg(rgb(bar_color)),
                                    ),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(rgb(pal.muted))
                                    .child(SharedString::from(status_text)),
                            ),
                    ),
            )
            .child(right)
    }
}
