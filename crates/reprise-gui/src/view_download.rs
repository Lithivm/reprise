//! 下载页：搜索 + 源复选框 + 分组卡片瀑布流 + 居中下载模态。
//!
//! 卡片第一层 = 封面占位 + 标题/艺术家 + 源数徽标；点击就地展开各源行
//! （左=源名，右=格式胶囊）；点源行弹模态（临时质量链 + 并发 + 下载）。

use gpui::{div, px, rgb, rgba, prelude::*, Context, ParentElement, SharedString, Styled};

use crate::icons::icon;
use crate::{ModalState, RepriseApp};
use reprise_runtime::sources::Source;

impl RepriseApp {
    pub fn view_download(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let pal = self.pal();
        let search_btn = {
            let mut btn = div()
                .px(px(12.0))
                .py(px(6.0))
                .rounded_md()
                .cursor_pointer()
                .bg(rgb(pal.card_hover))
                .text_color(rgb(pal.fg))
                .child(icon("magnifying-glass", pal.fg, 16.0));
            btn.interactivity()
                .on_mouse_down(gpui::MouseButton::Left, cx.listener(|this, _, _, cx| this.start_search(cx)));
            btn
        };
        let chips = div().flex().flex_row().gap_2().children(
            ["Apple", "Qobuz", "网易云"]
                .iter()
                .enumerate()
                .map(|(i, name)| {
                    let mut chip = div()
                        .px(px(10.0))
                        .py(px(4.0))
                        .rounded_md()
                        .cursor_pointer()
                        .bg(rgb(if self.sources[i] { pal.accent } else { pal.card }))
                        .text_color(rgb(pal.fg))
                        .child(*name);
                    chip.interactivity().on_mouse_down(gpui::MouseButton::Left, cx.listener(move |this, _, _, _| {
                        this.sources[i] = !this.sources[i];
                    }));
                    chip
                }),
        );

        let body: gpui::Div = if self.searching {
            div().p(px(8.0)).child(SharedString::from(self.t("searching")))
        } else if self.results.is_empty() {
            div().p(px(8.0)).text_color(rgb(pal.muted)).child(SharedString::from(self.t("search_empty")))
        } else {
            self.render_cards(cx)
        };

        div()
            .flex_1()
            .flex()
            .flex_col()
            .gap_3()
            .p(px(16.0))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .w(px(640.0))
                    .child(div().flex_1().child(self.input.clone()))
                    .child(search_btn),
            )
            .child(chips)
            .child(body)
    }

    /// 分组卡片瀑布流 + 展开的源行。
    fn render_cards(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let pal = self.pal();
        // 跨源按 (title, artist) 归组。
        let mut groups: Vec<(String, String, Vec<reprise_runtime::sources::search::SearchHit>)> =
            Vec::new();
        for sr in &self.results {
            for hit in &sr.hits {
                let key = format!(
                    "{}|{}",
                    hit.title.trim().to_lowercase(),
                    hit.artist.trim().to_lowercase()
                );
                match groups.iter_mut().find(|(k, _, _)| *k == key) {
                    Some((_, _, hits)) => hits.push(hit.clone()),
                    None => groups.push((key, hit.title.clone(), vec![hit.clone()])),
                }
            }
        }
        // 源错误条。
        let errors: Vec<String> = self
            .results
            .iter()
            .filter_map(|sr| sr.error.as_ref().map(|e| format!("{}: {e}", sr.source)))
            .collect();

        let cards = div().flex().flex_col().gap_2().children(groups.iter().map(|(key, title, hits)| {
            let expanded = self.expanded.as_deref() == Some(key.as_str());
            let mut card = div()
                .flex()
                .flex_col()
                .gap_1()
                .p(px(8.0))
                .rounded_md()
                .bg(rgb(pal.card))
                .cursor_pointer();
            let artist = hits.first().map(|h| h.artist.clone()).unwrap_or_default();
            let initial = title.chars().next().unwrap_or('?').to_uppercase().collect::<String>();
            let head = div()
                .flex()
                .flex_row()
                .gap_2()
                .items_center()
                .child(
                    div()
                        .w(px(48.0))
                        .h(px(48.0))
                        .rounded_md()
                        .bg(rgb(pal.card_hover))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(SharedString::from(initial)),
                )
                .child(div().flex().flex_col().child(SharedString::from(title.clone())).child(
                    div().text_sm().text_color(rgb(pal.muted)).child(SharedString::from(artist)),
                ))
                .child(
                    div()
                        .px(px(8.0))
                        .rounded_full()
                        .bg(rgb(pal.card_hover))
                        .text_sm()
                        .child(format!("{} src", hits.len())),
                );
            card = card.child(head);
            if expanded {
                let rows = div().flex().flex_col().gap_1().children(hits.iter().map(|hit| {
                    let mut capsules = div();
                    for q in sources_capsules(hit.source) {
                        capsules = capsules.child(
                            div()
                                .px(px(8.0))
                                .py(px(2.0))
                                .rounded_full()
                                .bg(rgb(pal.card_hover))
                                .text_sm()
                                .child(q),
                        );
                    }
                    let mut row = div()
                        .flex()
                        .flex_row()
                        .justify_between()
                        .items_center()
                        .px(px(8.0))
                        .py(px(4.0))
                        .rounded_md()
                        .bg(rgb(pal.bg))
                        .cursor_pointer()
                        .child(div().child(hit.source.to_string()))
                        .child(capsules);
                    let hit = hit.clone();
                    row.interactivity().on_mouse_down(gpui::MouseButton::Left, cx.listener(move |this, _, _, _| {
                        let chain = match hit.source {
                            Source::Apple => this.settings.chain_apple.clone(),
                            Source::Qobuz => this.settings.chain_qobuz.clone(),
                            Source::Netease => this.settings.chain_netease.clone(),
                        };
                        this.modal = Some(ModalState {
                            hit: hit.clone(),
                            chain,
                            concurrency: 4,
                        });
                    }));
                    row
                }));
                card = card.child(rows);
            }
            let key = key.clone();
            card.interactivity().on_mouse_down(gpui::MouseButton::Left, cx.listener(move |this, _, _, _| {
                this.expanded = if this.expanded.as_deref() == Some(key.as_str()) {
                    None
                } else {
                    Some(key.clone())
                };
            }));
            card
        }));

        let err_bar = if errors.is_empty() {
            div()
        } else {
            div()
                .text_sm()
                .text_color(rgb(pal.danger))
                .child(errors.join(" · "))
        };

        div().flex().flex_col().gap_2().child(err_bar).child(cards)
    }

    /// 居中模态：大封面占位 + 信息 + 临时质量链 + 并发下拉 + 下载按钮。
    pub fn render_modal(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let pal = self.pal();
        let Some(modal) = self.modal.as_ref() else {
            return div();
        };
        let (source, title, artist, album, chain_len, concurrency) = (
            modal.hit.source,
            modal.hit.title.clone(),
            modal.hit.artist.clone(),
            modal.hit.album.clone(),
            modal.chain.len(),
            modal.concurrency,
        );
        let _ = chain_len;
        let initial = title.chars().next().unwrap_or('?').to_uppercase().collect::<String>();

        let mut chain_row = div().flex().flex_row().gap_1().items_center().flex_wrap();
        for (i, q) in modal.chain.clone().iter().enumerate() {
            let mut capsule = div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .px(px(8.0))
                .py(px(2.0))
                .rounded_full()
                .bg(rgb(pal.accent))
                .child(SharedString::from(q.clone()));
            let left = {
                let mut b = div()
                    .px(px(4.0))
                    .cursor_pointer()
                    .child(icon("chevron-left", pal.fg, 12.0));
                b.interactivity().on_mouse_down(gpui::MouseButton::Left, cx.listener(move |this, _, _, _| {
                    if let Some(m) = this.modal.as_mut() {
                        if i > 0 {
                            m.chain.swap(i - 1, i);
                        }
                    }
                }));
                b
            };
            let right = {
                let mut b = div().px(px(4.0)).cursor_pointer().child(icon("chevron-right", pal.fg, 12.0));
                b.interactivity().on_mouse_down(gpui::MouseButton::Left, cx.listener(move |this, _, _, _| {
                    if let Some(m) = this.modal.as_mut() {
                        if i + 1 < m.chain.len() {
                            m.chain.swap(i, i + 1);
                        }
                    }
                }));
                b
            };
            let remove = {
                let mut b = div().px(px(4.0)).cursor_pointer().child(icon("x-mark", pal.fg, 12.0));
                b.interactivity().on_mouse_down(gpui::MouseButton::Left, cx.listener(move |this, _, _, _| {
                    if let Some(m) = this.modal.as_mut() {
                        m.chain.remove(i);
                    }
                }));
                b
            };
            capsule = capsule.child(left).child(right).child(remove);
            chain_row = chain_row.child(capsule);
        }
        // 添加：循环补入该源选项列表里尚未在链上的项。
        let add_btn = {
            let mut b = div()
                .px(px(8.0))
                .py(px(2.0))
                .rounded_full()
                .bg(rgb(pal.card_hover))
                .cursor_pointer()
                .child(icon("plus", pal.fg, 12.0));
            b.interactivity().on_mouse_down(gpui::MouseButton::Left, cx.listener(move |this, _, _, _| {
                let Some(m) = this.modal.as_mut() else { return };
                let options = sources_capsules(m.hit.source);
                let next = options
                    .iter()
                    .find(|q| !m.chain.iter().any(|c| c == *q))
                    .cloned();
                if let Some(q) = next {
                    m.chain.push(q.to_owned());
                }
            }));
            b
        };
        chain_row = chain_row.child(add_btn);

        // 并发下拉 1–8。
        let mut drop = div().flex().flex_col().gap_1();
        let mut drop_btn = div()
            .px(px(10.0))
            .py(px(4.0))
            .rounded_md()
            .bg(rgb(pal.card_hover))
            .cursor_pointer()
            .child(format!("{concurrency}"));
        drop_btn.interactivity().on_mouse_down(gpui::MouseButton::Left, cx.listener(|this, _, _, _| {
            this.open_drop = if this.open_drop.as_deref() == Some("modal_conc") {
                None
            } else {
                Some("modal_conc".into())
            };
        }));
        drop = drop.child(drop_btn);
        if self.open_drop.as_deref() == Some("modal_conc") {
            let mut items = div();
            for n in 1u8..=8 {
                let mut item = div()
                    .px(px(10.0))
                    .py(px(4.0))
                    .rounded_sm()
                    .bg(rgb(pal.card))
                    .cursor_pointer()
                    .child(format!("{n}"));
                item.interactivity().on_mouse_down(gpui::MouseButton::Left, cx.listener(move |this, _, _, _| {
                    if let Some(m) = this.modal.as_mut() {
                        m.concurrency = n;
                    }
                    this.open_drop = None;
                }));
                items = items.child(item);
            }
            drop = drop.child(div().flex().flex_col().gap_1().bg(rgb(pal.card)).rounded_md().p(px(4.0)).child(items));
        }

        let download_btn = {
            let mut b = div()
                .px(px(14.0))
                .py(px(6.0))
                .rounded_md()
                .bg(rgb(pal.accent))
                .cursor_pointer()
                .text_color(rgb(0xffffff))
                .child(icon("arrow-down-tray", 0xffffff, 16.0));
            b.interactivity().on_mouse_down(gpui::MouseButton::Left, cx.listener(|this, _, _, _| {
                if let Some(m) = this.modal.take() {
                    let hit = m.hit.clone();
                    let chain = m.chain.clone();
                    this.queue_hit(&hit, &chain);
                }
            }));
            b
        };
        let close_btn = {
            let mut b = div()
                .px(px(14.0))
                .py(px(6.0))
                .rounded_md()
                .bg(rgb(pal.card_hover))
                .cursor_pointer()
                .child(icon("x-mark", pal.fg, 16.0));
            b.interactivity().on_mouse_down(gpui::MouseButton::Left, cx.listener(|this, _, _, _| this.modal = None));
            b
        };
        let apple_hint = if source == Source::Apple {
            div().text_sm().text_color(rgb(pal.muted)).child(SharedString::from(self.t("apple_pending")))
        } else {
            div()
        };

        let card = div()
            .w(px(680.0))
            .flex()
            .flex_row()
            .gap_3()
            .p(px(16.0))
            .rounded_lg()
            .bg(rgb(pal.card))
            .child(
                div()
                    .w(px(160.0))
                    .h(px(160.0))
                    .rounded_md()
                    .bg(rgb(pal.card_hover))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(SharedString::from(initial)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .flex_1()
                    .child(div().text_lg().child(SharedString::from(title)))
                    .child(div().text_color(rgb(pal.muted)).child(SharedString::from(artist)))
                    .child(div().text_sm().text_color(rgb(pal.muted)).child(SharedString::from(album)))
                    .child(div().text_sm().child(SharedString::from(self.t("modal_chain"))))
                    .child(div().text_sm().text_color(rgb(pal.muted)).child(SharedString::from(self.t("chain_hint"))))
                    .child(chain_row)
                    .child(div().flex().flex_row().gap_2().items_center().child(
                        div().text_sm().child(SharedString::from(self.t("modal_concurrency"))),
                    ).child(drop))
                    .child(apple_hint)
                    .child(div().flex().flex_row().gap_2().child(download_btn).child(close_btn)),
            );

        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgba(0x00000099))
            .child(card)
    }
}

/// 各源格式胶囊选项（展示/链编辑用；Qobuz 后端仅单 quality，链取首项）。
pub fn sources_capsules(source: Source) -> Vec<&'static str> {
    match source {
        Source::Apple => vec!["lossless", "hi_res_lossless"],
        Source::Qobuz => vec!["best", "hires", "cd", "mp3"],
        Source::Netease => vec!["lossless", "hires", "exhigh", "higher", "standard"],
    }
}
