//! 下载页：跨源搜索、分列结果与下载设置弹窗。

use std::path::Path;
use std::sync::Arc;

use gpui::{
    ClipboardItem,
    AnyElement, Context, Div, FontWeight, KeyDownEvent, ObjectFit, div, prelude::*, px, rgb, rgba,
};
use reprise_net::http::HttpAll;
use reprise_runtime::sources::netease::session::Session;
use reprise_runtime::sources::netease::{ClientOptions, NeteaseClient};
use reprise_runtime::sources::{
    Source,
    search::{self, SearchHit, SearchKind, SourceResult},
};

use crate::{
    ModalState, RepriseApp, STATE_DIR, SearchFilter, Tab, UiEvent, build_http_client, icons::icon,
    qobuz_client, widgets, i18n::quality_label,
};

pub(crate) const PROVIDERS: [Source; 3] = [Source::Apple, Source::Qobuz, Source::Netease];

pub(crate) type GroupKey = (SearchKind, String, String);

fn group_hits(results: &[SourceResult]) -> Vec<(GroupKey, Vec<SearchHit>)> {
    let mut groups: Vec<(GroupKey, Vec<SearchHit>)> = Vec::new();
    for hit in results.iter().flat_map(|result| &result.hits) {
        let key = (
            hit.kind,
            hit.title.trim().to_lowercase(),
            hit.artist.trim().to_lowercase(),
        );
        if let Some((_, hits)) = groups.iter_mut().find(|(existing, _)| *existing == key) {
            if !hits.iter().any(|existing| existing.source == hit.source) {
                hits.push(hit.clone());
            }
        } else {
            groups.push((key, vec![hit.clone()]));
        }
    }
    groups
}

impl RepriseApp {
    pub fn view_download(&mut self, content_width: f32, cx: &mut Context<Self>) -> Div {
        let pal = self.pal();
        let can_search = self.sources.contains(&true);
        let search = widgets::icon_button(
            "search-btn",
            "magnifying-glass",
            self.t("search"),
            pal,
            true,
            self.searching || !can_search,
            cx,
            |this, _, cx| this.start_search(cx),
        );
        let mut sources = div().flex().flex_wrap().gap_2().items_center().child(
            div()
                .text_sm()
                .text_color(rgb(pal.muted))
                .child(self.t("sources")),
        );
        for (index, source) in PROVIDERS.into_iter().enumerate() {
            sources = sources.child(widgets::chip(
                ("search-source", index),
                widgets::source_name(self, source),
                self.sources[index],
                pal,
                cx,
                move |this, _, _| {
                    this.sources[index] = !this.sources[index];
                    this.persist_search_state();
                },
            ));
        }
        let mut kinds = div().flex().flex_wrap().gap_2().items_center().child(
            div()
                .text_sm()
                .text_color(rgb(pal.muted))
                .child(self.t("search_type")),
        );
        for (index, (filter, label)) in [
            (SearchFilter::All, "type_all"),
            (SearchFilter::Tracks, "kind_track"),
            (SearchFilter::Albums, "kind_album"),
            (SearchFilter::Artists, "kind_artist"),
        ]
        .into_iter()
        .enumerate()
        {
            let label = self.t(label);
            kinds = kinds.child(widgets::chip(
                ("search-type", index),
                label,
                self.filter == filter,
                pal,
                cx,
                move |this, _, _| {
                    this.filter = filter;
                    this.persist_search_state();
                },
            ));
        }
        let controls = div()
            .flex()
            .flex_col()
            .gap_3()
            .pb(px(12.0))
            .border_b_1()
            .border_color(rgb(pal.border))
            .flex_shrink_0()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                        if event.keystroke.key == "enter" && !this.input.read(cx).is_composing() {
                            this.start_search(cx);
                            cx.stop_propagation();
                            cx.notify();
                        }
                    }))
                    .child(div().flex_1().min_w_0().child(self.input.clone()))
                    .child(search),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_3()
                    .child(sources)
                    .child(kinds),
            )
            .when(!can_search, |el| {
                el.child(
                    div()
                        .text_sm()
                        .text_color(rgb(pal.warn))
                        .child(self.t("search_select_source")),
                )
            });
        let page = widgets::page()
            .child(widgets::page_header(
                pal,
                self.t("tab_download"),
                self.t("download_subtitle"),
            ))
            .child(controls);
        if self.searching {
            return page.child(widgets::empty(
                pal,
                "arrow-path",
                self.t("searching"),
                self.t("searching_hint"),
            ));
        }
        if self.search_gen == 0 {
            return page.child(widgets::empty(
                pal,
                "musical-note",
                self.t("search_ready"),
                self.t("search_empty"),
            ));
        }
        page.child(
            widgets::scroll("download-scroll").child(self.render_cards(content_width, cx)),
        )
    }

    fn render_cards(&mut self, content_width: f32, cx: &mut Context<Self>) -> Div {
        let pal = self.pal();
        let groups = group_hits(&self.results);
        let mut area = div().flex().flex_col().gap_3().pb(px(12.0));
        for (index, result) in self.results.iter().enumerate() {
            if let Some(error) = &result.error {
                let text = format!("{} · {error}", widgets::source_name(self, result.source));
                let key = format!("search-error-{index}");
                let copied = self.copied_error.as_deref() == Some(key.as_str());
                let label = if copied {
                    self.t("error_copied")
                } else {
                    self.t("copy_error")
                };
                let copy_text = text.clone();
                let key_for_click = key.clone();
                let copy = widgets::chip(
                    ("search-error-copy", index),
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
                area = area.child(
                    widgets::panel(pal)
                        .bg(rgb(pal.danger_bg))
                        .p(px(12.0))
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_sm()
                                .text_color(rgb(pal.danger))
                                .child(text),
                        )
                        .child(copy),
                );
            }
        }
        if groups.is_empty() {
            return area.child(widgets::empty(
                pal,
                "magnifying-glass",
                self.t("no_results"),
                self.t("search_retry_hint"),
            ));
        }
        area = area.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(self.t("search_results")),
                )
                .child(widgets::badge(
                    pal.card_hover,
                    pal.muted,
                    groups.len().to_string(),
                )),
        );
        let column_count = if content_width >= 740.0 { 2 } else { 1 };
        let mut columns: Vec<Vec<Div>> = (0..column_count).map(|_| Vec::new()).collect();
        for (index, (key, hits)) in groups.into_iter().enumerate() {
            columns[index % column_count].push(self.result_card(index, key, &hits, cx));
        }
        area.child(
            div()
                .flex()
                .items_start()
                .gap_3()
                .children(columns.into_iter().map(|cards| {
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .gap_3()
                        .children(cards)
                })),
        )
    }

    pub(crate) fn cover_tile(
        &mut self,
        url: Option<&str>,
        size: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pal = self.pal();
        if let Some(url) = url.filter(|u| !u.is_empty()) {
            if let Some(image) = self.cover_image(url, cx) {
                return div()
                    .size(px(size))
                    .flex_shrink_0()
                    .rounded_lg()
                    .overflow_hidden()
                    .child(gpui::img(image).size(px(size)).object_fit(ObjectFit::Cover))
                    .into_any_element();
            }
        }
        widgets::cover(pal, "musical-note", size).into_any_element()
    }

    fn result_card(
        &mut self,
        index: usize,
        key: GroupKey,
        hits: &[SearchHit],
        cx: &mut Context<Self>,
    ) -> Div {
        let pal = self.pal();
        let first = &hits[0];
        let cover_url = hits
            .iter()
            .find_map(|hit| hit.cover_url.as_deref().filter(|url| !url.is_empty()));
        let is_album = first.kind.is_album();
        let is_artist = first.kind.is_artist();
        let cover = if is_artist {
            widgets::cover(pal, "user-circle", 88.0).into_any_element()
        } else {
            self.cover_tile(cover_url, 88.0, cx)
        };
        let kind_colors = if is_album || is_artist {
            (pal.accent_soft, pal.accent_text)
        } else {
            (pal.card_hover, pal.muted)
        };
        let kind_label = self.t(if is_album {
            "kind_album"
        } else if is_artist {
            "kind_artist"
        } else {
            "kind_track"
        });
        let expanded = !is_album && !is_artist && self.expanded.as_ref() == Some(&key);
        let providers = PROVIDERS
            .iter()
            .filter(|&&source| hits.iter().any(|hit| hit.source == source))
            .count();
        let headline = div()
            .id(("result", index))
            .flex()
            .items_center()
            .gap_3()
            .p(px(12.0))
            .rounded_lg()
            .cursor_pointer()
            .hover(move |style| style.bg(rgb(pal.card_hover)))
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
                            .flex()
                            .items_center()
                            .gap_2()
                            .min_w_0()
                            .child(widgets::badge(kind_colors.0, kind_colors.1, kind_label))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(18.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .whitespace_normal()
                                    .child(first.title.clone()),
                            ),
                    )
                    .when(!first.artist.is_empty(), |el| {
                        el.child(
                            div()
                                .text_size(px(16.0))
                                .text_color(rgb(pal.muted))
                                .whitespace_normal()
                                .child(first.artist.clone()),
                        )
                    }),
            )
            .child(widgets::badge(
                pal.card_hover,
                pal.muted,
                format!("{providers} {}", self.t("source_count")),
            ))
            .child(icon(
                if expanded {
                    "chevron-down"
                } else {
                    "chevron-right"
                },
                pal.muted,
                14.0,
            ));
        let header_hits = hits.to_vec();
        let mut card = widgets::panel(pal)
            .border_color(rgb(if expanded {
                pal.accent_text
            } else {
                pal.border
            }))
            .child(widgets::click(headline, cx, move |this, window, cx| {
                if is_artist {
                    this.open_artist_modal(header_hits.clone(), window, cx);
                } else if is_album {
                    this.open_album_modal(header_hits.clone(), window, cx);
                } else {
                    this.expanded = if this.expanded.as_ref() == Some(&key) {
                        None
                    } else {
                        Some(key.clone())
                    };
                }
            }));
        if expanded {
            let rows = hits.iter().enumerate().map(|(row_index, hit)| {
                let source = hit.source;
                let row = div()
                    .id(("provider-row", row_index))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .p(px(8.0))
                    .rounded_lg()
                    .bg(rgb(pal.bg))
                    .cursor_pointer()
                    .hover(move |style| style.bg(rgb(pal.card_hover)))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .flex_1()
                            .flex_shrink_0()
                            .text_sm()
                            .child(crate::branding::provider_small(source, 18.0))
                            .child(widgets::source_name(self, source)),
                    )
                    .child(div().flex().flex_wrap().gap_1().children(
                        sources_capsules(source).into_iter().map(|quality| {
                            widgets::badge(pal.card_hover, pal.muted, quality_label(self.lang(), quality))
                        }),
                    ));
                let mut hit = (*hit).clone();
                if hit.cover_url.as_deref().is_none_or(str::is_empty) {
                    hit.cover_url = cover_url.map(str::to_owned);
                }
                widgets::click(row, cx, move |this, window, cx| {
                    let chain = match source {
                        Source::Apple => &this.settings.chain_apple,
                        Source::Qobuz => &this.settings.chain_qobuz,
                        Source::Netease => &this.settings.chain_netease,
                    };
                    this.open_drop = None;
                    this.modal = Some(ModalState {
                        hit: hit.clone(),
                        chain: chain.clone(),
                        concurrency: this.settings.song_concurrency.clamp(1, 8) as u8,
                        providers: vec![hit.clone()],
                        tracks: None,
                        tracks_loading: false,
                        tracks_error: None,
                        selected: Vec::new(),
                        albums: None,
                        albums_loading: false,
                        albums_error: None,
                    });
                    this.modal_focus.focus(window, cx);
                })
            });
            card = card.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .px(px(10.0))
                    .pb(px(10.0))
                    .children(rows),
            );
        }
        card
    }

    fn default_chain(&self, source: Source) -> Vec<String> {
        match source {
            Source::Apple => self.settings.chain_apple.clone(),
            Source::Qobuz => self.settings.chain_qobuz.clone(),
            Source::Netease => self.settings.chain_netease.clone(),
        }
    }

    fn open_album_modal(
        &mut self,
        hits: Vec<SearchHit>,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        let Some(hit) = hits.first().cloned() else {
            return;
        };
        let chain = self.default_chain(hit.source);
        self.open_drop = None;
        self.album_gen += 1;
        let generation = self.album_gen;
        self.modal = Some(ModalState {
            hit: hit.clone(),
            chain,
            concurrency: self.settings.song_concurrency.clamp(1, 8) as u8,
            providers: hits,
            tracks: None,
            tracks_loading: true,
            tracks_error: None,
            selected: Vec::new(),
            albums: None,
            albums_loading: false,
            albums_error: None,
        });
        self.modal_focus.focus(window, cx);
        self.fetch_album_tracks(generation, hit, cx);
    }

    fn open_artist_modal(
        &mut self,
        hits: Vec<SearchHit>,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        let Some(hit) = hits.first().cloned() else {
            return;
        };
        let chain = self.default_chain(hit.source);
        self.open_drop = None;
        self.album_gen += 1;
        let generation = self.album_gen;
        self.modal = Some(ModalState {
            hit: hit.clone(),
            chain,
            concurrency: self.settings.song_concurrency.clamp(1, 8) as u8,
            providers: hits,
            tracks: None,
            tracks_loading: false,
            tracks_error: None,
            selected: Vec::new(),
            albums: None,
            albums_loading: true,
            albums_error: None,
        });
        self.modal_focus.focus(window, cx);
        self.fetch_artist_albums(generation, hit, cx);
    }

    fn select_artist_provider(&mut self, index: usize, cx: &mut Context<Self>) {
        let target = self
            .modal
            .as_ref()
            .and_then(|modal| modal.providers.get(index).cloned());
        let Some(hit) = target else {
            return;
        };
        if self
            .modal
            .as_ref()
            .is_some_and(|modal| modal.hit.source == hit.source)
        {
            return;
        }
        let chain = self.default_chain(hit.source);
        if let Some(modal) = self.modal.as_mut() {
            modal.hit = hit.clone();
            modal.chain = chain;
            modal.albums = None;
            modal.albums_loading = true;
            modal.albums_error = None;
        }
        self.album_gen += 1;
        let generation = self.album_gen;
        self.fetch_artist_albums(generation, hit, cx);
    }

    fn fetch_artist_albums(
        &mut self,
        generation: u64,
        hit: SearchHit,
        cx: &mut Context<Self>,
    ) {
        let http: Arc<dyn HttpAll> = Arc::new(build_http_client(&self.settings.proxy));
        let qobuz = qobuz_client(http.clone());
        let netease = NeteaseClient::new(
            http.clone(),
            Session::load(Path::new(STATE_DIR)).unwrap_or_default(),
            ClientOptions::default(),
        );
        let tx = self.events_tx.clone();
        std::thread::spawn(move || {
            let albums =
                search::artist_albums(http.as_ref(), &hit, qobuz.as_ref(), Some(&netease));
            let _ = tx.send(UiEvent::ArtistAlbumsLoaded { generation, albums });
        });
        cx.notify();
    }

    fn select_album_provider(&mut self, index: usize, cx: &mut Context<Self>) {
        let target = self
            .modal
            .as_ref()
            .and_then(|modal| modal.providers.get(index).cloned());
        let Some(hit) = target else {
            return;
        };
        if self
            .modal
            .as_ref()
            .is_some_and(|modal| modal.hit.source == hit.source)
        {
            return;
        }
        let chain = self.default_chain(hit.source);
        if let Some(modal) = self.modal.as_mut() {
            modal.hit = hit.clone();
            modal.chain = chain;
            modal.tracks = None;
            modal.tracks_loading = true;
            modal.tracks_error = None;
            modal.selected.clear();
        }
        self.album_gen += 1;
        let generation = self.album_gen;
        self.fetch_album_tracks(generation, hit, cx);
    }

    fn fetch_album_tracks(
        &mut self,
        generation: u64,
        hit: SearchHit,
        cx: &mut Context<Self>,
    ) {
        let http: Arc<dyn HttpAll> = Arc::new(build_http_client(&self.settings.proxy));
        let qobuz = qobuz_client(http.clone());
        let netease = NeteaseClient::new(
            http.clone(),
            Session::load(Path::new(STATE_DIR)).unwrap_or_default(),
            ClientOptions::default(),
        );
        let tx = self.events_tx.clone();
        std::thread::spawn(move || {
            let tracks = search::album_tracks(http.as_ref(), &hit, qobuz.as_ref(), Some(&netease));
            let _ = tx.send(UiEvent::AlbumTracksLoaded { generation, tracks });
        });
        cx.notify();
    }

    fn dismiss_modal(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        self.modal = None;
        self.album_gen += 1;
        self.open_drop = None;
        window.blur(cx);
    }

    fn modal_overlay(&mut self, panel: Div, cx: &mut Context<Self>) -> Div {
        let pal = self.pal();
        let overlay = div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .p(px(24.0))
            .bg(rgba(pal.overlay))
            .occlude()
            .track_focus(&self.modal_focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    if this.open_drop.is_some() {
                        this.open_drop = None;
                    } else {
                        this.dismiss_modal(window, cx);
                    }
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .child(widgets::swallow(panel));
        overlay
    }

    pub fn render_modal(&mut self, cx: &mut Context<Self>) -> Div {
        let pal = self.pal();
        let Some(modal) = self.modal.clone() else {
            return div();
        };
        if modal.hit.kind.is_artist() {
            return self.render_artist_modal(modal, cx);
        }
        if modal.hit.kind.is_album() {
            return self.render_album_modal(modal, cx);
        }
        let source = modal.hit.source;
        let cover_tile = self.cover_tile(modal.hit.cover_url.as_deref(), 96.0, cx);
        let (kind_bg, kind_fg) = if modal.hit.kind.is_album() {
            (pal.accent_soft, pal.accent_text)
        } else {
            (pal.card_hover, pal.muted)
        };
        let kind_label = self.t(if modal.hit.kind.is_album() {
            "kind_album"
        } else {
            "kind_track"
        });
        let submit_label = self.t(if modal.hit.kind.is_album() {
            "modal_download_album"
        } else {
            "modal_download"
        });
        let chain = widgets::chain_editor(
            cx,
            pal,
            "modal-chain",
            &modal.chain,
            self.t(if source == Source::Qobuz {
                "qobuz_chain_hint"
            } else {
                "chain_hint"
            }),
            self.lang(),
            |this: &mut Self, _cx, edit| {
                if let Some(modal) = this.modal.as_mut() {
                    widgets::apply_chain_edit(
                        &mut modal.chain,
                        edit,
                        &sources_capsules(modal.hit.source),
                    );
                }
            },
        );
        let close = widgets::icon_button(
            "modal-close",
            "x-mark",
            self.t("close"),
            pal,
            false,
            false,
            cx,
            |this, window, cx| this.dismiss_modal(window, cx),
        );
        let submit = widgets::icon_button(
            "modal-download",
            "arrow-down-tray",
            submit_label,
            pal,
            true,
            false,
            cx,
            |this, window, cx| {
                if let Some(modal) = this.modal.take() {
                    this.open_drop = None;
                    this.queue_hit(&modal.hit, &modal.chain, modal.concurrency);
                    this.tab = Tab::Queue;
                    window.blur(cx);
                }
            },
        );
        let cover = div()
            .flex()
            .items_center()
            .gap_4()
            .p(px(14.0))
            .rounded_lg()
            .bg(rgb(pal.bg))
            .child(cover_tile)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .min_w_0()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(widgets::badge(
                                pal.card_hover,
                                pal.muted,
                                widgets::source_name(self, source),
                            ))
                            .child(widgets::badge(kind_bg, kind_fg, kind_label)),
                    )
                    .child(
                        div()
                            .text_lg()
                            .font_weight(FontWeight::BOLD)
                            .child(modal.hit.title.clone()),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(pal.muted))
                            .child(modal.hit.artist.clone()),
                    )
                    .when(!modal.hit.album.is_empty(), |el| {
                        el.child(
                            div()
                                .text_sm()
                                .text_color(rgb(pal.muted))
                                .child(modal.hit.album.clone()),
                        )
                    }),
            );
        let options = ["1", "2", "3", "4", "5", "6", "7", "8"]
            .into_iter()
            .map(|value| (value, value.to_owned()))
            .collect();
        let concurrency = div()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .text_sm()
            .child(self.t("song_concurrency"))
            .child(widgets::dropdown(
                cx,
                pal,
                "modal-concurrency",
                &modal.concurrency.to_string(),
                options,
                |this, _, _, value| {
                    if let (Some(modal), Ok(value)) = (this.modal.as_mut(), value.parse()) {
                        modal.concurrency = value;
                    }
                },
            ));
        let body = div()
            .flex()
            .flex_col()
            .gap_4()
            .px(px(20.0))
            .py(px(4.0))
            .child(cover)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.t("modal_chain")),
                    )
                    .child(chain),
            )
            .child(concurrency);
        let panel = widgets::panel(pal)
            .w(px(580.0))
            .max_w_full()
            .max_h_full()
            .flex()
            .flex_col()
            .shadow_lg()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .p(px(20.0))
                    .flex_shrink_0()
                    .child(
                        div()
                            .text_lg()
                            .font_weight(FontWeight::BOLD)
                            .child(self.t("modal_title")),
                    )
                    .child(close),
            )
            .child(
                div()
                    .id("modal-scroll")
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(body),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .px(px(20.0))
                    .py(px(14.0))
                    .flex_shrink_0()
                    .child(submit),
            );
        self.modal_overlay(panel, cx)
    }

    fn render_album_modal(&mut self, modal: ModalState, cx: &mut Context<Self>) -> Div {
        let pal = self.pal();
        let source = modal.hit.source;
        let cover_tile = self.cover_tile(modal.hit.cover_url.as_deref(), 120.0, cx);
        let close = widgets::icon_button(
            "modal-close",
            "x-mark",
            self.t("close"),
            pal,
            false,
            false,
            cx,
            |this, window, cx| this.dismiss_modal(window, cx),
        );
        let mut provider_chips = div().flex().flex_wrap().gap_2();
        if modal.providers.len() > 1 {
            for (index, provider) in modal.providers.iter().enumerate() {
                let active = provider.source == source;
                let name = widgets::source_name(self, provider.source);
                provider_chips = provider_chips.child(widgets::chip(
                    ("album-provider", index),
                    name,
                    active,
                    pal,
                    cx,
                    move |this, _, cx| this.select_album_provider(index, cx),
                ));
            }
        }
        let info = div()
            .flex()
            .flex_col()
            .items_start()
            .min_w_0()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(widgets::badge(
                        pal.accent_soft,
                        pal.accent_text,
                        self.t("kind_album"),
                    ))
                    .child(widgets::badge(
                        pal.card_hover,
                        pal.muted,
                        widgets::source_name(self, source),
                    )),
            )
            .child(
                div()
                    .text_lg()
                    .font_weight(FontWeight::BOLD)
                    .child(modal.hit.title.clone()),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(pal.muted))
                    .child(modal.hit.artist.clone()),
            )
            .when(modal.providers.len() > 1, |el| el.child(provider_chips));
        let cover = div()
            .flex()
            .items_center()
            .gap_4()
            .p(px(14.0))
            .rounded_lg()
            .bg(rgb(pal.bg))
            .child(cover_tile)
            .child(info);

        let total = modal.tracks.as_ref().map_or(0, Vec::len);
        let selected_count = modal.selected.iter().filter(|s| **s).count();
        let all_selected = total > 0 && selected_count == total;
        let select_all = widgets::checkbox(
            "album-select-all",
            all_selected,
            pal,
            cx,
            move |this, _, _| {
                if let Some(modal) = this.modal.as_mut() {
                    let target = !modal.selected.iter().all(|s| *s);
                    for selected in &mut modal.selected {
                        *selected = target;
                    }
                }
            },
        );
        let mut track_area = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(select_all)
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.t("select_all")),
                    )
                    .child(widgets::badge(
                        pal.card_hover,
                        pal.muted,
                        format!("{selected_count} / {total}"),
                    )),
            );
        let list = if modal.tracks_loading {
            div()
                .py(px(16.0))
                .text_sm()
                .text_color(rgb(pal.muted))
                .child(self.t("album_tracks_loading"))
        } else if let Some(error) = &modal.tracks_error {
            let retry = {
                let hit = modal.hit.clone();
                let mut el = div()
                    .px(px(10.0))
                    .py(px(4.0))
                    .rounded_full()
                    .bg(rgb(pal.card_hover))
                    .text_sm()
                    .cursor_pointer()
                    .child(self.t("album_tracks_retry"));
                el.interactivity().on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(move |this, _: &gpui::MouseDownEvent, _, cx| {
                        if let Some(modal) = this.modal.as_mut() {
                            modal.tracks_loading = true;
                            modal.tracks_error = None;
                            modal.tracks = None;
                            modal.selected.clear();
                        }
                        this.album_gen += 1;
                        let generation = this.album_gen;
                        this.fetch_album_tracks(generation, hit.clone(), cx);
                        cx.stop_propagation();
                        cx.notify();
                    }),
                );
                el
            };
            div()
                .flex()
                .items_center()
                .gap_2()
                .py(px(8.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_sm()
                        .text_color(rgb(pal.danger))
                        .child(format!("{}: {error}", self.t("album_tracks_error"))),
                )
                .child(retry)
        } else if total == 0 {
            div()
                .py(px(16.0))
                .text_sm()
                .text_color(rgb(pal.muted))
                .child(self.t("album_tracks_empty"))
        } else {
            let tracks = modal.tracks.as_ref().map(Vec::as_slice).unwrap_or(&[]);
            let rows = tracks.iter().enumerate().map(|(index, track)| {
                let checked = modal.selected.get(index).copied().unwrap_or(false);
                let checkbox = widgets::checkbox(
                    ("album-track-check", index),
                    checked,
                    pal,
                    cx,
                    move |this, _, _| {
                        if let Some(modal) = this.modal.as_mut() {
                            if let Some(selected) = modal.selected.get_mut(index) {
                                *selected = !*selected;
                            }
                        }
                    },
                );
                let duration = track
                    .duration_ms
                    .map(fmt_duration)
                    .unwrap_or_default();
                let row = div()
                    .id(("album-track-row", index))
                    .flex()
                    .items_center()
                    .gap_3()
                    .px(px(8.0))
                    .py(px(6.0))
                    .rounded_lg()
                    .hover(move |style| style.bg(rgb(pal.card_hover)))
                    .cursor_pointer()
                    .child(
                        div()
                            .w(px(24.0))
                            .flex_shrink_0()
                            .text_sm()
                            .text_color(rgb(pal.muted))
                            .child(format!("{}", index + 1)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(track.title.clone()),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_sm()
                            .text_color(rgb(pal.muted))
                            .child(duration),
                    )
                    .child(checkbox);
                widgets::click(row, cx, move |this, _, _| {
                    if let Some(modal) = this.modal.as_mut() {
                        if let Some(selected) = modal.selected.get_mut(index) {
                            *selected = !*selected;
                        }
                    }
                })
            });
            div()
                .flex()
                .flex_col()
                .gap_1()
                .children(rows)
        };
        track_area = track_area.child(list);

        let chain = widgets::chain_editor(
            cx,
            pal,
            "album-chain",
            &modal.chain,
            self.t(if source == Source::Qobuz {
                "qobuz_chain_hint"
            } else {
                "chain_hint"
            }),
            self.lang(),
            |this: &mut Self, _cx, edit| {
                if let Some(modal) = this.modal.as_mut() {
                    widgets::apply_chain_edit(
                        &mut modal.chain,
                        edit,
                        &sources_capsules(modal.hit.source),
                    );
                }
            },
        );
        let options = ["1", "2", "3", "4", "5", "6", "7", "8"]
            .into_iter()
            .map(|value| (value, value.to_owned()))
            .collect();
        let concurrency = div()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .text_sm()
            .child(self.t("song_concurrency"))
            .child(widgets::dropdown(
                cx,
                pal,
                "album-concurrency",
                &modal.concurrency.to_string(),
                options,
                |this, _, _, value| {
                    if let (Some(modal), Ok(value)) = (this.modal.as_mut(), value.parse()) {
                        modal.concurrency = value;
                    }
                },
            ));
        let can_download = !modal.tracks_loading && modal.tracks_error.is_none() && selected_count > 0;
        let submit = widgets::text_button(
            "album-download",
            Some("arrow-down-tray"),
            self.t("modal_download"),
            pal,
            widgets::ButtonKind::Primary,
            !can_download,
            cx,
            |this, window, cx| {
                let Some(modal) = this.modal.take() else {
                    return;
                };
                this.open_drop = None;
                this.album_gen += 1;
                let tracks = modal.tracks.unwrap_or_default();
                let all_selected = !tracks.is_empty()
                    && modal.selected.len() == tracks.len()
                    && modal.selected.iter().all(|s| *s);
                if all_selected {
                    this.queue_hit(&modal.hit, &modal.chain, modal.concurrency);
                } else {
                    for (track, selected) in tracks.iter().zip(modal.selected.iter()) {
                        if *selected {
                            this.queue_hit(track, &modal.chain, modal.concurrency);
                        }
                    }
                }
                this.tab = Tab::Queue;
                window.blur(cx);
            },
        );
        let body = div()
            .flex()
            .flex_col()
            .gap_4()
            .px(px(20.0))
            .py(px(4.0))
            .child(cover)
            .child(track_area)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.t("modal_chain")),
                    )
                    .child(chain),
            )
            .child(concurrency);
        let panel = widgets::panel(pal)
            .w(px(720.0))
            .max_w_full()
            .max_h_full()
            .flex()
            .flex_col()
            .shadow_lg()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .p(px(20.0))
                    .flex_shrink_0()
                    .child(
                        div()
                            .text_lg()
                            .font_weight(FontWeight::BOLD)
                            .child(self.t("modal_album_title")),
                    )
                    .child(close),
            )
            .child(
                div()
                    .id("album-modal-scroll")
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(body),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .px(px(20.0))
                    .py(px(14.0))
                    .flex_shrink_0()
                    .child(submit),
            );
        self.modal_overlay(panel, cx)
    }

    fn render_artist_modal(&mut self, modal: ModalState, cx: &mut Context<Self>) -> Div {
        let pal = self.pal();
        let source = modal.hit.source;
        let close = widgets::icon_button(
            "modal-close",
            "x-mark",
            self.t("close"),
            pal,
            false,
            false,
            cx,
            |this, window, cx| this.dismiss_modal(window, cx),
        );
        let mut provider_chips = div().flex().flex_wrap().gap_2();
        if modal.providers.len() > 1 {
            for (index, provider) in modal.providers.iter().enumerate() {
                let active = provider.source == source;
                let name = widgets::source_name(self, provider.source);
                provider_chips = provider_chips.child(widgets::chip(
                    ("artist-provider", index),
                    name,
                    active,
                    pal,
                    cx,
                    move |this, _, cx| this.select_artist_provider(index, cx),
                ));
            }
        }
        let info = div()
            .flex()
            .items_center()
            .gap_4()
            .p(px(14.0))
            .rounded_lg()
            .bg(rgb(pal.bg))
            .child(widgets::cover(pal, "user-circle", 64.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .min_w_0()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(widgets::badge(
                                pal.accent_soft,
                                pal.accent_text,
                                self.t("kind_artist"),
                            ))
                            .child(widgets::badge(
                                pal.card_hover,
                                pal.muted,
                                widgets::source_name(self, source),
                            )),
                    )
                    .child(
                        div()
                            .text_lg()
                            .font_weight(FontWeight::BOLD)
                            .child(modal.hit.title.clone()),
                    )
                    .when(modal.providers.len() > 1, |el| el.child(provider_chips)),
            );

        let list = if modal.albums_loading {
            div()
                .py(px(16.0))
                .text_sm()
                .text_color(rgb(pal.muted))
                .child(self.t("artist_albums_loading"))
        } else if let Some(error) = &modal.albums_error {
            let retry = {
                let hit = modal.hit.clone();
                let mut el = div()
                    .px(px(10.0))
                    .py(px(4.0))
                    .rounded_full()
                    .bg(rgb(pal.card_hover))
                    .text_sm()
                    .cursor_pointer()
                    .child(self.t("artist_albums_retry"));
                el.interactivity().on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(move |this, _: &gpui::MouseDownEvent, _, cx| {
                        if let Some(modal) = this.modal.as_mut() {
                            modal.albums_loading = true;
                            modal.albums_error = None;
                            modal.albums = None;
                        }
                        this.album_gen += 1;
                        let generation = this.album_gen;
                        this.fetch_artist_albums(generation, hit.clone(), cx);
                        cx.stop_propagation();
                        cx.notify();
                    }),
                );
                el
            };
            div()
                .flex()
                .items_center()
                .gap_2()
                .py(px(8.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_sm()
                        .text_color(rgb(pal.danger))
                        .child(format!("{}: {error}", self.t("artist_albums_error"))),
                )
                .child(retry)
        } else if modal.albums.as_ref().is_none_or(|albums| albums.is_empty()) {
            div()
                .py(px(16.0))
                .text_sm()
                .text_color(rgb(pal.muted))
                .child(self.t("artist_albums_empty"))
        } else {
            let mut rows = Vec::new();
            for (index, album) in modal
                .albums
                .as_ref()
                .map(Vec::as_slice)
                .unwrap_or(&[])
                .iter()
                .enumerate()
            {
                let cover = self.cover_tile(album.cover_url.as_deref(), 44.0, cx);
                let album_hit = album.clone();
                let row = div()
                    .id(("artist-album-row", index))
                    .flex()
                    .items_center()
                    .gap_3()
                    .px(px(8.0))
                    .py(px(6.0))
                    .rounded_lg()
                    .hover(move |style| style.bg(rgb(pal.card_hover)))
                    .cursor_pointer()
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
                                    .child(album.title.clone()),
                            )
                            .when(!album.artist.is_empty(), |el| {
                                el.child(
                                    div()
                                        .truncate()
                                        .text_sm()
                                        .text_color(rgb(pal.muted))
                                        .child(album.artist.clone()),
                                )
                            }),
                    )
                    .child(icon("chevron-right", pal.muted, 14.0));
                rows.push(widgets::click(row, cx, move |this, window, cx| {
                    this.open_album_modal(vec![album_hit.clone()], window, cx);
                }));
            }
            div().flex().flex_col().gap_1().children(rows)
        };

        let body = div()
            .flex()
            .flex_col()
            .gap_4()
            .px(px(20.0))
            .py(px(4.0))
            .pb(px(16.0))
            .child(info)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.t("modal_artist_albums")),
                    )
                    .child(list),
            );
        let panel = widgets::panel(pal)
            .w(px(620.0))
            .max_w_full()
            .max_h_full()
            .flex()
            .flex_col()
            .shadow_lg()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .p(px(20.0))
                    .flex_shrink_0()
                    .child(
                        div()
                            .text_lg()
                            .font_weight(FontWeight::BOLD)
                            .child(self.t("modal_artist_title")),
                    )
                    .child(close),
            )
            .child(
                div()
                    .id("artist-modal-scroll")
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(body),
            );
        self.modal_overlay(panel, cx)
    }
}

fn fmt_duration(ms: i64) -> String {
    let total = (ms / 1000).max(0);
    format!("{}:{:02}", total / 60, total % 60)
}

pub fn sources_capsules(source: Source) -> Vec<&'static str> {
    match source {
        // 按实际采样率上限分档：48k / 96k / 192k，取该档内源最高；alac/hi-res 仅兼容旧配置。
        Source::Apple => vec!["lossless-48", "hi-res-96", "hi-res-192", "atmos", "aac", "auto"],
        Source::Qobuz => vec!["best", "hires", "cd", "mp3"],
        // 网易云服务端全部 8 档（高→低），后三档需 VIP/SVIP。
        Source::Netease => vec![
            "jymaster", "sky", "jyeffect", "hires", "lossless", "exhigh", "higher", "standard",
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(source: Source, title: &str, artist: &str) -> SearchHit {
        SearchHit {
            source,
            kind: SearchKind::Track,
            title: title.into(),
            artist: artist.into(),
            source_id: "1".into(),
            album: String::new(),
            duration_ms: None,
            url: None,
            cover_url: None,
        }
    }

    #[test]
    fn groups_across_sources_without_merging_delimiter_collisions() {
        let results = [
            SourceResult {
                source: Source::Apple,
                hits: vec![hit(Source::Apple, " A|B ", "C")],
                error: None,
            },
            SourceResult {
                source: Source::Qobuz,
                hits: vec![
                    hit(Source::Qobuz, "a|b", " c "),
                    hit(Source::Qobuz, "a", "b|c"),
                ],
                error: None,
            },
        ];
        let groups = group_hits(&results);
        assert_eq!(
            groups
                .iter()
                .map(|(_, hits)| hits.len())
                .collect::<Vec<_>>(),
            [2, 1]
        );
    }

    #[test]
    fn duplicate_hits_from_same_source_collapse_to_one_provider_row() {
        let results = [SourceResult {
            source: Source::Apple,
            hits: vec![
                hit(Source::Apple, "Same Song", "Artist"),
                hit(Source::Apple, "same song", " artist "),
            ],
            error: None,
        }];
        let groups = group_hits(&results);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].1.len(), 1);
    }

    #[test]
    fn album_and_track_with_same_name_are_separate_groups() {
        let track = hit(Source::Qobuz, "Same", "Artist");
        let mut album = hit(Source::Qobuz, "Same", "Artist");
        album.kind = SearchKind::Album;
        let results = [SourceResult {
            source: Source::Qobuz,
            hits: vec![track, album],
            error: None,
        }];
        let groups = group_hits(&results);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].0.0, SearchKind::Track);
        assert_eq!(groups[1].0.0, SearchKind::Album);
    }

    #[test]
    fn quality_labels_localize_all_capsules() {
        use crate::i18n::{Lang, quality_label};
        for source in [Source::Apple, Source::Qobuz, Source::Netease] {
            for q in sources_capsules(source) {
                let zh = quality_label(Lang::Zh, q);
                let en = quality_label(Lang::En, q);
                assert_ne!(zh, q, "missing zh label for {q}");
                assert_ne!(en, q, "missing en label for {q}");
            }
        }
        assert_eq!(quality_label(Lang::Zh, "jyeffect"), "高清环绕声 (VIP)");
        assert_eq!(quality_label(Lang::Zh, "sky"), "沉浸环绕声 (SVIP)");
        assert_eq!(quality_label(Lang::Zh, "jymaster"), "超清母带 (SVIP)");
        assert_eq!(quality_label(Lang::Zh, "lossless-48"), "无损 · 24-bit/48kHz");
        assert_eq!(quality_label(Lang::Zh, "hi-res-96"), "Hi-Res · 24-bit/96kHz");
        assert_eq!(quality_label(Lang::Zh, "hi-res-192"), "Hi-Res · 24-bit/192kHz");
    }
}
