//! 队列页：横向状态卡、进度、失败重试与输出位置。

use std::hash::Hash;

use gpui::{ClipboardItem, Context, Div, FontWeight, div, prelude::*, px, relative, rgb};

use crate::{ItemStatus, RepriseApp, fmt_speed, widgets};

impl RepriseApp {
    pub fn view_queue(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) -> Div {
        let pal = self.pal();
        let mut page = widgets::page().child(widgets::page_header(
            pal,
            self.t("tab_download_tasks"),
            self.t("queue_subtitle"),
        ));
        if self.queue.is_empty() {
            return page.child(widgets::empty(
                pal,
                "queue-list",
                self.t("queue_empty"),
                self.t("queue_empty_hint"),
            ));
        }
        let mut summary = div()
            .flex()
            .flex_wrap()
            .gap_2()
            .pb(px(12.0))
            .border_b_1()
            .border_color(rgb(pal.border))
            .flex_shrink_0();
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
            .children(
                (0..self.queue.len()).map(|index| self.render_queue_card(index, window, cx)),
            );
        page.child(widgets::scroll("queue-scroll").child(rows))
    }

    fn render_queue_card(
        &mut self,
        index: usize,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let pal = self.pal();
        let url = self.queue[index].cover_url.clone();
        let cover = self.cover_tile(url.as_deref(), 42.0, cx);
        let item = &self.queue[index];
        // 队列条目可能被移除（下标不稳），以标签+输出目录哈希作稳定元素 ID。
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        format!("{}|{}", item.label, item.params.out_dir()).hash(&mut hasher);
        let item_hash = std::hash::Hasher::finish(&hasher);
        // 箭头与展开面板共用同一进度：动画期间（含收起）面板仍需构建。
        let expanded = item.album && item.expanded;
        let reveal =
            widgets::reveal_progress(("queue-reveal", item_hash), expanded, window, cx);
        let failed = item.status == ItemStatus::Failed;
        let album_fraction = || {
            if item.tracks.is_empty() || item.track_total == 0 {
                return progress_fraction(item.bytes_done, item.bytes_total);
            }
            let done: f32 = item
                .tracks
                .values()
                .map(|track| {
                    if track.result.is_some() {
                        1.0
                    } else {
                        progress_fraction(track.done, track.total).unwrap_or_default()
                    }
                })
                .sum();
            Some((done / item.track_total as f32).min(1.0))
        };
        let (status, color, fraction) = match item.status {
            ItemStatus::Running => ("running", pal.bar, album_fraction()),
            ItemStatus::Done => (
                if item.error.is_some() {
                    "skipped"
                } else {
                    "done"
                },
                pal.ok,
                Some(1.0),
            ),
            ItemStatus::Failed => ("failed", pal.danger, album_fraction()),
        };
        let title = div()
            .flex()
            .items_center()
            .gap_3()
            .flex_1()
            .min_w(px(160.0))
            .child(cover)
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
        let title = if item.album {
            widgets::click(
                title
                    .id(("queue-album", index))
                    .cursor_pointer()
                    .child(widgets::reveal_chevron_right(reveal, pal.muted, 14.0)),
                cx,
                move |this, _, _| {
                    this.queue[index].expanded = !this.queue[index].expanded;
                },
            )
            .into_any_element()
        } else {
            title.into_any_element()
        };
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
        let progress_label =
            if item.status == ItemStatus::Running && item.last_activity.elapsed().as_secs() >= 30 {
                self.t("queue_waiting").to_owned()
            } else if item.status == ItemStatus::Running {
                fraction
                    .map(|value| format!("{}%", (value * 100.0) as u32))
                    .unwrap_or_default()
            } else {
                String::new()
            };
        let total_speed = if item.status != ItemStatus::Running {
            String::new()
        } else if item.tracks.is_empty() {
            fmt_speed(item.speed_bps)
        } else {
            fmt_speed(
                item.tracks
                    .values()
                    .filter(|track| {
                        track.result.is_none()
                            && track
                                .sample
                                .or(track.byte_sample)
                                .is_some_and(|(_, time)| time.elapsed().as_secs() < 5)
                    })
                    .map(|track| track.speed)
                    .sum(),
            )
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
        let error_text = if failed { item.error.clone() } else { None };
        let out_path_text = item
            .out_paths
            .first()
            .cloned()
            .unwrap_or_else(|| item.params.out_dir().to_owned());
        let mut panel = widgets::panel(pal)
            .when(failed, |el| {
                el.bg(rgb(pal.danger_bg)).border_color(rgb(pal.danger))
            })
            .flex()
            .flex_col()
            .gap_3()
            .p(px(16.0))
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
            .when(item.album && reveal > 0.0, |panel| {
                let mut rows = div().flex().flex_col().gap_2().text_sm();
                if item.tracks.is_empty() {
                    rows = rows.child(self.t("queue_no_tracks"));
                }
                for track in item.tracks.values() {
                    let fraction = if track.result == Some(true) {
                        Some(1.0)
                    } else {
                        progress_fraction(track.done, track.total)
                    };
                    let (status, color) = match track.result {
                        Some(true) => (self.t("done").to_owned(), pal.ok),
                        Some(false) => (self.t("failed").to_owned(), pal.danger),
                        None => (
                            format!(
                                "{}%",
                                (fraction.unwrap_or_default() * 100.0) as u32
                            ),
                            pal.bar,
                        ),
                    };
                    rows = rows.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().flex_1().min_w_0().truncate().child(track.label.clone()))
                            .child(
                                div()
                                    .w(px(120.0))
                                    .h(px(4.0))
                                    .rounded_full()
                                    .bg(rgb(pal.card_hover))
                                    .child(
                                        div()
                                            .h_full()
                                            .w(relative(fraction.unwrap_or_default()))
                                            .rounded_full()
                                            .bg(rgb(color)),
                                    ),
                            )
                            .child(
                                div()
                                    .w(px(56.0))
                                    .flex()
                                    .justify_end()
                                    .text_color(rgb(pal.muted))
                                    .child(status),
                            ),
                    );
                }
                panel.child(widgets::reveal(
                    ("queue-reveal-panel", item_hash),
                    reveal,
                    rows,
                ))
            })
            ;
        if let Some(text) = error_text {
            let key = format!("queue-error-{index}");
            let copied = self.copied_error.as_deref() == Some(key.as_str());
            let label = if copied {
                self.t("error_copied")
            } else {
                self.t("copy_error")
            };
            let copy_text = text.clone();
            let key_for_click = key.clone();
            let copy = widgets::chip(
                ("queue-error-copy", index),
                label,
                false,
                pal,
                cx,
                move |this, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(copy_text.clone()));
                    this.copied_error = Some(key_for_click.clone());
                    cx.notify();
                },
            );
            panel = panel.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_sm()
                            .whitespace_normal()
                            .text_color(rgb(pal.danger))
                            .child(text),
                    )
                    .child(copy),
            );
        }
        panel = panel.child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_sm()
                        .whitespace_normal()
                        .text_color(rgb(pal.muted))
                        .child(out_path_text),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_sm()
                        .text_color(rgb(pal.muted))
                        .child(total_speed),
                ),
        );
        panel
    }
}

pub(crate) fn progress_fraction(done: u64, total: u64) -> Option<f32> {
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
