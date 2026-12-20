//! 队列页：横条瀑布卡。左=信息，右=进度条+自适应速度；右上=打开文件位置；
//! 失败卡变色+重试。**不做暂停/继续**（编排层无取消令牌）。

use gpui::{div, px, rgb, prelude::*, Context, ParentElement, SharedString, Styled};

use crate::icons::icon;
use crate::{ItemStatus, QueueItem, RepriseApp};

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
        div().flex_1().flex().flex_col().gap_2().p(px(16.0)).child(rows)
    }

    fn render_queue_card(
        &mut self,
        idx: usize,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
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
            ItemStatus::Done => format!(
                "{} → {}",
                self.t("done"),
                item.out_paths.first().cloned().unwrap_or_default()
            ),
            ItemStatus::Failed => format!("{}: {}", self.t("failed"), item.error.clone().unwrap_or_default()),
        };
        let bar_color = match item.status {
            ItemStatus::Failed => pal.danger,
            ItemStatus::Done => pal.ok,
            ItemStatus::Running => 0x3f6f8f,
        };

        let mut card = div()
            .flex()
            .flex_col()
            .gap_1()
            .p(px(8.0))
            .rounded_md()
            .bg(rgb(if item.status == ItemStatus::Failed { pal.danger_bg } else { pal.card }))
            .child(div().child(SharedString::from(format!("{} · {}", item.source, item.label))))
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
                    .child(div().text_sm().child(SharedString::from(status_text))),
            );

        // 右上操作区：打开文件位置（完成时）/ 重试（失败时）。
        let mut actions = div().flex().flex_row().gap_2();
        let mut has_actions = false;
        if item.status == ItemStatus::Done {
            let path = item.out_paths.first().cloned().unwrap_or_default();
            let mut open = div()
                .px(px(10.0))
                .py(px(4.0))
                .rounded_md()
                .bg(rgb(pal.card_hover))
                .cursor_pointer()
                .child(icon("folder-open", pal.fg, 16.0));
            open.interactivity().on_mouse_down(gpui::MouseButton::Left, cx.listener(move |_, _, _, _| {
                RepriseApp::open_location(&path);
            }));
            actions = actions.child(open);
            has_actions = true;
        }
        if item.status == ItemStatus::Failed {
            let mut retry = div()
                .px(px(10.0))
                .py(px(4.0))
                .rounded_md()
                .bg(rgb(pal.card_hover))
                .cursor_pointer()
                .child(icon("arrow-path", pal.fg, 16.0));
            retry.interactivity().on_mouse_down(gpui::MouseButton::Left, cx.listener(move |this, _, _, _| {
                let Some(old) = this.queue.get(idx) else { return };
                let params = old.params.clone();
                let label = old.label.clone();
                let source = old.source;
                let new_idx = this.queue.len();
                this.queue.push(QueueItem {
                    params: params.clone(),
                    label,
                    source,
                    status: ItemStatus::Running,
                    bytes_done: 0,
                    bytes_total: 0,
                    sample: None,
                    speed_bps: 0.0,
                    error: None,
                    out_paths: Vec::new(),
                });
                crate::spawn_worker(new_idx, params, this.events_tx.clone());
            }));
            actions = actions.child(retry);
            has_actions = true;
        }
        if has_actions {
            card = card.child(actions);
        }
        card
    }
}