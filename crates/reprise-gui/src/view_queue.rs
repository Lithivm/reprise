//! 队列页：横向状态卡、进度、失败重试与输出位置。

use gpui::{Context, Div, FontWeight, div, prelude::*, px, relative, rgb};

use crate::{ItemStatus, RepriseApp, Tab, fmt_speed, widgets};

impl RepriseApp {
    pub fn view_queue(&mut self, cx: &mut Context<Self>) -> Div {
        let pal = self.pal();
        let mut page = widgets::page().child(widgets::page_header(
            pal,
            self.t("tab_queue"),
            self.t("queue_subtitle"),
        ));
        if self.queue.is_empty() {
            let go = widgets::icon_button(
                "queue-browse",
                "magnifying-glass",
                self.t("tab_download"),
                pal,
                true,
                false,
                cx,
                |this, _, _| {
                    this.tab = Tab::Download;
                    this.open_drop = None;
                },
            );
            return page.child(
                widgets::empty(
                    pal,
                    "queue-list",
                    self.t("queue_empty"),
                    self.t("queue_empty_hint"),
                )
                .child(go),
            );
        }
        let mut summary = div().flex().flex_wrap().gap_2();
        for (status, label, color) in [
            (ItemStatus::Running, "running", pal.accent_text),
            (ItemStatus::Done, "done", pal.ok),
            (ItemStatus::Failed, "failed", pal.danger),
        ] {
            let count = self
                .queue
                .iter()
                .filter(|item| item.status == status)
                .count();
            summary = summary.child(widgets::badge(
                pal.card_hover,
                color,
                format!("{} · {count}", self.t(label)),
            ));
        }
        page = page.child(summary);
        let rows = div()
            .flex()
            .flex_col()
            .gap_2()
            .pb(px(8.0))
            .children((0..self.queue.len()).map(|index| self.render_queue_card(index, cx)));
        page.child(widgets::scroll("queue-scroll").child(rows))
    }

    fn render_queue_card(&self, index: usize, cx: &mut Context<Self>) -> Div {
        let pal = self.pal();
        let item = &self.queue[index];
        let failed = item.status == ItemStatus::Failed;
        let (status, color, fraction) = match item.status {
            ItemStatus::Running => (
                "running",
                pal.bar,
                progress_fraction(item.bytes_done, item.bytes_total),
            ),
            ItemStatus::Done => (
                if item.error.is_some() {
                    "skipped"
                } else {
                    "done"
                },
                pal.ok,
                Some(1.0),
            ),
            ItemStatus::Failed => (
                "failed",
                pal.danger,
                progress_fraction(item.bytes_done, item.bytes_total),
            ),
        };
        let title = div()
            .flex()
            .items_center()
            .gap_3()
            .flex_1()
            .min_w(px(160.0))
            .child(widgets::cover(
                pal,
                widgets::source_symbol(item.source),
                42.0,
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(
                        div()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(item.label.clone()),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(pal.muted))
                            .child(widgets::source_name(self, item.source)),
                    ),
            );
        let mut actions = div().flex().flex_shrink_0().gap_2();
        if let Some(path) = item.out_paths.first().cloned() {
            actions = actions.child(widgets::icon_button(
                ("queue-open", index),
                "folder-open",
                self.t("open_loc"),
                pal,
                false,
                false,
                cx,
                move |_, _, _| Self::open_location(&path),
            ));
        }
        if failed {
            actions = actions.child(widgets::icon_button(
                ("queue-retry", index),
                "arrow-path",
                self.t("retry"),
                pal,
                false,
                false,
                cx,
                move |this, _, _| this.retry_item(index),
            ));
        }
        let progress_label = if item.status == ItemStatus::Running {
            let percentage = fraction.map(|value| format!("{}%", (value * 100.0) as u32));
            let speed = fmt_speed(item.speed_bps);
            percentage
                .into_iter()
                .chain((!speed.is_empty()).then_some(speed))
                .collect::<Vec<_>>()
                .join(" · ")
        } else {
            String::new()
        };
        let progress = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(134.0))
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(widgets::badge(pal.card_hover, color, self.t(status)))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(rgb(pal.muted))
                            .child(progress_label),
                    ),
            )
            .child(
                div()
                    .h(px(5.0))
                    .rounded_full()
                    .bg(rgb(pal.card_hover))
                    .child(
                        div()
                            .w(relative(fraction.unwrap_or(0.0)))
                            .h_full()
                            .rounded_full()
                            .bg(rgb(color)),
                    ),
            );
        let detail = if failed {
            item.error.as_ref()
        } else {
            item.out_paths.first()
        };
        widgets::panel(pal)
            .when(failed, |el| {
                el.bg(rgb(pal.danger_bg)).border_color(rgb(pal.danger))
            })
            .flex()
            .flex_col()
            .gap_3()
            .p(px(14.0))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_3()
                    .child(title)
                    .child(progress)
                    .child(actions),
            )
            .when_some(detail, |el, text| {
                el.child(
                    div()
                        .text_sm()
                        .whitespace_normal()
                        .text_color(rgb(if failed { pal.danger } else { pal.muted }))
                        .child(text.clone()),
                )
            })
    }
}

fn progress_fraction(done: u64, total: u64) -> Option<f32> {
    (total > 0).then(|| (done as f64 / total as f64).min(1.0) as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_preserves_unknown_total_and_clamps_overflow() {
        assert_eq!(progress_fraction(100, 0), None);
        assert_eq!(progress_fraction(25, 100), Some(0.25));
        assert_eq!(progress_fraction(101, 100), Some(1.0));
    }
}
