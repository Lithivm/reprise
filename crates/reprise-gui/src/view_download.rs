//! 下载页：搜索 + 源开关 + 分组卡片瀑布流 + 居中下载模态。
//!
//! 卡片第一层 = 封面占位 + 标题/艺术家 + 源数徽标；点击就地展开各源行
//! （左=源名，右=格式胶囊）；点源行弹模态（临时质量链 + 并发 + 下载）。

use gpui::{div, px, rgb, rgba, prelude::*, Context, ParentElement, SharedString, Styled};

use crate::widgets::{self, ChainEdit};
use crate::{ModalState, RepriseApp};
use reprise_runtime::sources::Source;

impl RepriseApp {
    pub fn view_download(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let pal = self.pal();
        let search_btn = widgets::icon_button(
            "search-btn",
            "magnifying-glass",
            self.t("search"),
            pal,
            false,
            false,
            cx,
            |this, _, cx| this.start_search(cx),
        );
        let mut chips = div().flex().flex_row().gap_2().items_center().child(
            div().text_sm().text_color(rgb(pal.muted)).child(SharedString::from(self.t("sources"))),
        );
        for (i, name) in ["Apple", "Qobuz", "网易云"].iter().enumerate() {
            let active = self.sources[i];
            chips = chips.child(widgets::chip(
                ("src-chip", i),
                *name,
                active,
                pal,
                cx,
                move |this, _, _| this.sources[i] = !this.sources[i],
            ));
        }

        let body: gpui::Div = if self.searching {
            div()
                .p(px(8.0))
                .text_color(rgb(pal.muted))
                .child(SharedString::from(self.t("searching")))
        } else if self.results.is_empty() {
            div()
                .p(px(8.0))
                .text_color(rgb(pal.muted))
                .child(SharedString::from(self.t("search_empty")))
        } else {
            self.render_cards(cx)
        };

        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_3()
            .p(px(16.0))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .items_center()
                    .child(div().flex_1().child(self.input.clone()))
                    .child(search_btn),
            )
            .child(chips)
            .child(
                div()
                    .id("download-scroll")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scroll()
                    .child(body),
            )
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

        let src_count_label = self.t("sources");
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
                        .child(SharedString::from(format!("{} {}", hits.len(), src_count_label))),
                );
            card = card.child(head);
            if expanded {
                let rows = div().flex().flex_col().gap_1().children(hits.iter().map(|hit| {
                    let mut capsules = div().flex().flex_row().gap_1();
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
                    let row = div()
                        .flex()
                        .flex_row()
                        .justify_between()
                        .items_center()
                        .px(px(8.0))
                        .py(px(4.0))
                        .rounded_md()
                        .bg(rgb(pal.bg))
                        .cursor_pointer()
                        .hover(move |s| s.bg(rgb(pal.card_hover)))
                        .child(div().child(hit.source.to_string()))
                        .child(capsules);
                    let hit = hit.clone();
                    // 源行点击打开模态并阻止冒泡，避免同时收起卡片。
                    widgets::click(row, cx, move |this, _, _| {
                        let chain = match hit.source {
                            Source::Apple => this.settings.chain_apple.clone(),
                            Source::Qobuz => this.settings.chain_qobuz.clone(),
                            Source::Netease => this.settings.chain_netease.clone(),
                        };
                        this.open_drop = None;
                        this.modal = Some(ModalState {
                            hit: hit.clone(),
                            chain,
                            concurrency: this.settings.concurrency.clamp(1, 8) as u8,
                        });
                    })
                }));
                card = card.child(rows);
            }
            let key = key.clone();
            card = widgets::click(card, cx, move |this, _, _| {
                this.expanded = if this.expanded.as_deref() == Some(key.as_str()) {
                    None
                } else {
                    Some(key.clone())
                };
            });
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

    /// 居中模态：大封面占位 + 信息 + 临时拖拽质量链 + 并发下拉 + 下载按钮。
    pub fn render_modal(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let pal = self.pal();
        let Some(modal) = self.modal.as_ref() else {
            return div();
        };
        let (source, title, artist, album, chain, concurrency) = (
            modal.hit.source,
            modal.hit.title.clone(),
            modal.hit.artist.clone(),
            modal.hit.album.clone(),
            modal.chain.clone(),
            modal.concurrency,
        );
        let initial = title.chars().next().unwrap_or('?').to_uppercase().collect::<String>();
        let chain_editor = widgets::chain_editor(
            cx,
            pal,
            "modal-chain",
            &chain,
            self.t("chain_hint"),
            move |this, edit: ChainEdit| {
                let Some(m) = this.modal.as_mut() else { return };
                let opts = sources_capsules(m.hit.source);
                widgets::apply_chain_edit(&mut m.chain, edit, &opts);
            },
        );

        // 并发下拉 1–8。
        let mut drop = div().flex().flex_col().gap_1();
        let drop_btn = div()
            .id("modal-conc-btn")
            .px(px(10.0))
            .py(px(4.0))
            .rounded_md()
            .bg(rgb(pal.card_hover))
            .cursor_pointer()
            .hover(move |s| s.bg(rgb(pal.border)))
            .child(format!("{concurrency}"));
        drop = drop.child(widgets::click(drop_btn, cx, |this, _, _| {
            this.open_drop = if this.open_drop.as_deref() == Some("modal_conc") {
                None
            } else {
                Some("modal_conc".into())
            };
        }));
        if self.open_drop.as_deref() == Some("modal_conc") {
            let mut items = div().flex().flex_col();
            for n in 1u8..=8 {
                let item = div()
                    .px(px(10.0))
                    .py(px(4.0))
                    .rounded_sm()
                    .cursor_pointer()
                    .hover(move |s| s.bg(rgb(pal.card_hover)))
                    .child(format!("{n}"));
                items = items.child(widgets::click(item, cx, move |this, _, _| {
                    if let Some(m) = this.modal.as_mut() {
                        m.concurrency = n;
                    }
                    this.open_drop = None;
                }));
            }
            drop = drop.child(
                div()
                    .flex()
                    .flex_col()
                    .bg(rgb(pal.card))
                    .rounded_md()
                    .p(px(4.0))
                    .child(items),
            );
        }

        let apple_disabled = source == Source::Apple;
        let download_btn = widgets::icon_button(
            "modal-download",
            "arrow-down-tray",
            self.t("modal_download"),
            pal,
            true,
            apple_disabled,
            cx,
            |this, _, _| {
                // Apple 入队未接线：不关模态、不入队。
                if let Some(m) = this.modal.as_ref() {
                    if m.hit.source == Source::Apple {
                        return;
                    }
                }
                if let Some(m) = this.modal.take() {
                    let hit = m.hit.clone();
                    let chain = m.chain.clone();
                    this.open_drop = None;
                    this.queue_hit(&hit, &chain, m.concurrency);
                }
            },
        );
        let close_btn = widgets::icon_button(
            "modal-close",
            "x-mark",
            self.t("close"),
            pal,
            false,
            false,
            cx,
            |this, _, _| {
                this.modal = None;
                this.open_drop = None;
            },
        );
        let apple_hint = if apple_disabled {
            div()
                .text_sm()
                .text_color(rgb(pal.warn))
                .child(SharedString::from(self.t("apple_pending")))
        } else {
            div()
        };

        let card = div()
            .w(px(680.0))
            .max_w_full()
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
                    .flex_shrink_0()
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
                    .min_w_0()
                    .child(div().text_lg().child(SharedString::from(title)))
                    .child(div().text_color(rgb(pal.muted)).child(SharedString::from(artist)))
                    .child(div().text_sm().text_color(rgb(pal.muted)).child(SharedString::from(album)))
                    .child(div().text_sm().child(SharedString::from(self.t("modal_chain"))))
                    .child(chain_editor)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap_2()
                            .items_center()
                            .child(
                                div()
                                    .text_sm()
                                    .child(SharedString::from(self.t("modal_concurrency"))),
                            )
                            .child(drop),
                    )
                    .child(apple_hint)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap_2()
                            .child(download_btn)
                            .child(close_btn),
                    ),
            );

        let overlay = div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgba(pal.overlay))
            .child(widgets::swallow(card));
        widgets::click(overlay, cx, |this, _, _| {
            this.modal = None;
            this.open_drop = None;
        })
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
