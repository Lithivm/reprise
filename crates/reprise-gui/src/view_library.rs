//! 资料库页（L1f）：专辑封面墙、专辑详情/曲目列表、搜索、排序、根目录管理与扫描状态。
//! 业务逻辑全部在 `reprise_runtime::library`，这里只是薄壳。

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use gpui::{
    Context, Div, Entity, FontWeight, Image, ObjectFit, StatefulInteractiveElement, div, img,
    prelude::*, px, rgb,
};
use reprise_runtime::library::{
    self, AlbumDetail, AlbumSort, AlbumSummary, LibraryConfig, LibraryDb, LibraryStats, RootInfo,
    ScanError, ScanProgress,
};

use crate::search_input::TextInput;
use crate::{RepriseApp, STATE_DIR, widgets};

pub struct LibraryUiState {
    pub albums: Vec<AlbumSummary>,
    pub roots: Vec<RootInfo>,
    pub stats: LibraryStats,
    pub sort: AlbumSort,
    pub query: Entity<TextInput>,
    pub selected_album: Option<String>,
    pub detail: Option<AlbumDetail>,
    pub scanning: bool,
    pub progress: Option<ScanProgress>,
    pub errors: Vec<ScanError>,
    pub scan_error: Option<String>,
    pub picking_root: bool,
    pub cover_cache: HashMap<String, Arc<Image>>,
    pub cover_failed: HashSet<String>,
    pub expanded_track: Option<i64>,
    pub expanded_lyrics: Option<String>,
}

impl LibraryUiState {
    pub fn new(cx: &mut Context<RepriseApp>) -> Self {
        Self {
            albums: Vec::new(),
            roots: Vec::new(),
            stats: LibraryStats::default(),
            sort: AlbumSort::TitleAsc,
            query: cx.new(TextInput::new),
            selected_album: None,
            detail: None,
            scanning: false,
            progress: None,
            errors: Vec::new(),
            scan_error: None,
            picking_root: false,
            cover_cache: HashMap::new(),
            cover_failed: HashSet::new(),
            expanded_track: None,
            expanded_lyrics: None,
        }
    }
}

pub fn open_library_db() -> Option<LibraryDb> {
    LibraryDb::open(&Path::new(STATE_DIR).join("library.db")).ok()
}

fn fmt_duration(ms: i64) -> String {
    let total = (ms.max(0) / 1000) as u64;
    let hours = total / 3600;
    let minutes = (total % 3600) / 60;
    let seconds = total % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

fn fmt_size(bytes: i64) -> String {
    let bytes = bytes.max(0) as f64;
    if bytes >= 1024.0 * 1024.0 * 1024.0 {
        format!("{:.2} GB", bytes / (1024.0 * 1024.0 * 1024.0))
    } else if bytes >= 1024.0 * 1024.0 {
        format!("{:.1} MB", bytes / (1024.0 * 1024.0))
    } else if bytes >= 1024.0 {
        format!("{:.0} KB", bytes / 1024.0)
    } else {
        format!("{bytes:.0} B")
    }
}

fn fmt_sample_rate(rate: u32) -> String {
    if rate % 1000 == 0 {
        format!("{} kHz", rate / 1000)
    } else {
        format!("{:.1} kHz", rate as f64 / 1000.0)
    }
}

fn fmt_total_duration(ms: i64) -> String {
    let minutes = (ms.max(0) / 1000) / 60;
    let hours = minutes / 60;
    let mins = minutes % 60;
    if hours > 0 {
        format!("{hours} h {mins} min")
    } else {
        format!("{mins} min")
    }
}

impl RepriseApp {
    /// 从索引重新加载专辑墙/根目录/统计（不重扫文件）。
    pub fn library_reload(&mut self, _cx: &mut Context<Self>) {
        let Some(db) = open_library_db() else {
            return;
        };
        self.library.albums = library::list_albums(&db, AlbumSort::TitleAsc, None).unwrap_or_default();
        self.library.roots = library::list_roots(&db).unwrap_or_default();
        self.library.stats = library::stats(&db).unwrap_or_default();
        if let Some(key) = self.library.selected_album.clone() {
            match library::album_detail(&db, &key) {
                Ok(Some(detail)) => self.library.detail = Some(detail),
                _ => {
                    self.library.selected_album = None;
                    self.library.detail = None;
                }
            }
        }
    }

    /// 启动/手动触发后台增量扫描。
    pub fn library_start_scan(&mut self, cx: &mut Context<Self>) {
        if self.library.scanning {
            return;
        }
        self.library.scanning = true;
        self.library.scan_error = None;
        self.library.progress = Some(ScanProgress::default());
        let roots = LibraryConfig::load(Path::new(crate::settings::CONFIG_PATH)).roots;
        let tx = self.events_tx.clone();
        std::thread::spawn(move || {
            let result = (|| -> Result<library::ScanReport, String> {
                let db_path = Path::new(STATE_DIR).join("library.db");
                let mut db = LibraryDb::open(&db_path).map_err(|e| e.to_string())?;
                let progress_tx = tx.clone();
                let progress = move |p: &ScanProgress| {
                    let _ = progress_tx.send(crate::UiEvent::LibraryScanProgress(p.clone()));
                };
                library::scan(
                    &mut db,
                    &roots,
                    &library::ScanOptions {
                        cancel: None,
                        progress: Some(&progress),
                    },
                )
                .map_err(|e| e.to_string())
            })();
            let _ = tx.send(crate::UiEvent::LibraryScanDone { result });
        });
        cx.notify();
    }

    /// 打开原生目录选择器添加资料库根目录。
    pub fn library_pick_root(&mut self, cx: &mut Context<Self>) {
        if self.library.picking_root {
            return;
        }
        self.library.picking_root = true;
        let tx = self.events_tx.clone();
        std::thread::spawn(move || {
            let picked = rfd::FileDialog::new().pick_folder();
            let _ = tx.send(crate::UiEvent::LibraryRootPicked(
                picked.map(|p| p.display().to_string()),
            ));
        });
        cx.notify();
    }

    /// 从配置移除根目录（不删音乐文件），随后重扫同步索引。
    pub fn library_remove_root(&mut self, root: &str, cx: &mut Context<Self>) {
        let config_path = Path::new(crate::settings::CONFIG_PATH);
        let mut cfg = LibraryConfig::load(config_path);
        if !cfg.remove_root(Path::new(root)) {
            return;
        }
        if let Err(error) = cfg.save(config_path) {
            self.toast_error(self.t("save_failed"), error.to_string());
            return;
        }
        self.library_reload(cx);
        self.library_start_scan(cx);
    }

    pub fn library_open_album(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(db) = open_library_db() else {
            return;
        };
        if let Ok(Some(detail)) = library::album_detail(&db, key) {
            self.library.selected_album = Some(key.to_owned());
            self.library.detail = Some(detail);
            self.library.expanded_track = None;
            self.library.expanded_lyrics = None;
        }
        cx.notify();
    }

    fn library_cover(&mut self, path: Option<&str>) -> Option<Arc<Image>> {
        let path = path?;
        if let Some(image) = self.library.cover_cache.get(path) {
            return Some(image.clone());
        }
        if self.library.cover_failed.contains(path) {
            return None;
        }
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(_) => {
                self.library.cover_failed.insert(path.to_owned());
                return None;
            }
        };
        let Some(format) = crate::detect_image_format(&bytes) else {
            self.library.cover_failed.insert(path.to_owned());
            return None;
        };
        let image = Arc::new(Image::from_bytes(format, bytes));
        self.library
            .cover_cache
            .insert(path.to_owned(), image.clone());
        Some(image)
    }

    pub fn view_library(&mut self, cx: &mut Context<Self>) -> Div {
        let pal = self.pal();
        // 专辑详情占满整个内容区（从「资料库」标题所在高度到最下），右上角 X 返回。
        if self.library.selected_album.is_some() {
            if let Some(detail) = self.library.detail.clone() {
                return self.render_album_detail(&detail, cx);
            }
        }
        let mut page = widgets::page().child(widgets::page_header(
            pal,
            self.t("tab_library"),
            self.t("lib_subtitle"),
        ));

        // 工具栏：搜索 + 排序 + 扫描状态 + 操作。
        let query_text = self.library.query.read(cx).content();
        let sort_label = match self.library.sort {
            AlbumSort::TitleAsc => self.t("lib_sort_asc"),
            AlbumSort::TitleDesc => self.t("lib_sort_desc"),
        };
        let scan_text = if self.library.scanning {
            let progress = self.library.progress.clone().unwrap_or_default();
            format!(
                "{} {}/{}",
                self.t("lib_scanning"),
                progress.processed + progress.skipped,
                progress.discovered
            )
        } else if !self.library.errors.is_empty() {
            format!("{}: {}", self.t("lib_errors"), self.library.errors.len())
        } else {
            String::new()
        };
        let mut toolbar = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .flex_shrink_0()
            .child(
                div()
                    .w(px(260.0))
                    .flex_shrink_0()
                    .child(self.library.query.clone()),
            )
            .child(widgets::chip(
                ("lib-sort", 0u32),
                sort_label,
                false,
                pal,
                cx,
                |this, _, cx| {
                    this.library.sort = match this.library.sort {
                        AlbumSort::TitleAsc => AlbumSort::TitleDesc,
                        AlbumSort::TitleDesc => AlbumSort::TitleAsc,
                    };
                    cx.notify();
                },
            ))
            .child(widgets::text_button(
                ("lib-rescan", 0u32),
                Some("arrow-path"),
                self.t("lib_rescan"),
                pal,
                widgets::ButtonKind::Secondary,
                self.library.scanning,
                cx,
                |this, _, cx| this.library_start_scan(cx),
            ))
            .child(widgets::text_button(
                ("lib-add-root", 0u32),
                Some("plus"),
                self.t("lib_add_root"),
                pal,
                widgets::ButtonKind::Secondary,
                self.library.picking_root,
                cx,
                |this, _, cx| this.library_pick_root(cx),
            ));
        if !scan_text.is_empty() {
            let color = if self.library.scanning {
                pal.muted
            } else {
                pal.danger
            };
            toolbar = toolbar.child(
                div()
                    .text_sm()
                    .text_color(rgb(color))
                    .child(scan_text),
            );
        }
        page = page.child(toolbar);

        // 根目录列表（含离线标记与移除）。
        let roots = self.library.roots.clone();
        if !roots.is_empty() {
            let mut roots_row = div().flex().flex_wrap().items_center().gap_2().flex_shrink_0();
            roots_row = roots_row.child(
                div()
                    .text_sm()
                    .text_color(rgb(pal.muted))
                    .child(self.t("lib_roots")),
            );
            for (index, root) in roots.into_iter().enumerate() {
                let root_path = root.path.clone();
                let mut item = div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .px(px(9.0))
                    .py(px(4.0))
                    .rounded_full()
                    .border_1()
                    .border_color(rgb(pal.control_border()))
                    .bg(rgb(pal.card))
                    .text_size(px(12.0))
                    .text_color(rgb(pal.fg))
                    .child(crate::icons::icon("folder-open", pal.muted, 13.0))
                    .child(div().max_w(px(320.0)).truncate().child(root.path.clone()));
                if root.offline {
                    item = item.child(widgets::badge(
                        pal.danger_bg,
                        pal.danger,
                        self.t("lib_root_offline"),
                    ));
                }
                let path_for_click = root_path.clone();
                item = item.child(widgets::click(
                    div()
                        .id(("lib-root-remove", index))
                        .cursor_pointer()
                        .child(crate::icons::icon("x-mark", pal.muted, 12.0)),
                    cx,
                    move |this, _, cx| this.library_remove_root(&path_for_click, cx),
                ));
                roots_row = roots_row.child(item);
            }
            page = page.child(roots_row);
        }

        // 统计行（专辑数/曲目数/总时长）。
        page = page.child(
            div()
                .text_sm()
                .text_color(rgb(pal.muted))
                .flex_shrink_0()
                .child(format!(
                    "{} {} · {} {} · {}",
                    self.library.stats.albums,
                    self.t("lib_album_unit"),
                    self.library.stats.tracks,
                    self.t("lib_track_unit"),
                    fmt_total_duration(self.library.stats.duration_ms)
                )),
        );

        if let Some(error) = self.library.scan_error.clone() {
            page = page.child(
                div()
                    .text_sm()
                    .text_color(rgb(pal.danger))
                    .child(error),
            );
        } else if let Some(first) = self.library.errors.first().cloned() {
            let extra = self.library.errors.len().saturating_sub(1);
            let line = if extra > 0 {
                format!("{} (+{extra})", first.path)
            } else {
                first.path.clone()
            };
            page = page.child(
                div()
                    .text_sm()
                    .text_color(rgb(pal.danger))
                    .child(line),
            );
        }

        // 专辑墙（搜索过滤 + 排序在内存中完成）。
        let needle = query_text.trim().to_lowercase();
        let mut albums: Vec<AlbumSummary> = self
            .library
            .albums
            .iter()
            .filter(|album| {
                needle.is_empty()
                    || album.title.to_lowercase().contains(&needle)
                    || album.album_artist.to_lowercase().contains(&needle)
            })
            .cloned()
            .collect();
        if self.library.sort == AlbumSort::TitleDesc {
            albums.reverse();
        }

        if albums.is_empty() {
            let (title, hint) = if !self.library.albums.is_empty() && !needle.is_empty() {
                (self.t("lib_no_match"), self.t("lib_no_match_hint"))
            } else {
                (self.t("lib_empty_title"), self.t("lib_empty_hint"))
            };
            return page.child(widgets::empty(pal, "musical-note", title, hint));
        }

        let mut grid = div().flex().flex_wrap().gap_4().content_start();
        for (index, album) in albums.into_iter().enumerate() {
            grid = grid.child(self.render_album_card(index, album, cx));
        }
        page.child(widgets::scroll("library-scroll").child(grid))
    }

    fn render_album_card(&mut self, index: usize, album: AlbumSummary, cx: &mut Context<Self>) -> Div {
        let pal = self.pal();
        let title = if album.title.trim().is_empty() {
            self.t("lib_album_unknown").to_owned()
        } else {
            album.title.clone()
        };
        let cover = match self.library_cover(album.cover_path.as_deref()) {
            Some(image) => img(image)
                .size(px(168.0))
                .rounded_lg()
                .object_fit(ObjectFit::Cover)
                .into_any_element(),
            None => widgets::cover(pal, "musical-note", 168.0).into_any_element(),
        };
        let key = album.key.clone();
        let meta = if album.album_artist.trim().is_empty() {
            format!(
                "{} {}",
                album.track_count,
                self.t("lib_track_unit")
            )
        } else {
            format!(
                "{} · {} {}",
                album.album_artist,
                album.track_count,
                self.t("lib_track_unit")
            )
        };
        let card = div()
            .id(("lib-album", index))
            .flex()
            .flex_col()
            .gap_2()
            .w(px(168.0))
            .cursor_pointer()
            .child(cover)
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .truncate()
                    .child(title),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(rgb(pal.muted))
                    .truncate()
                    .child(meta),
            );
        div().child(widgets::click(card, cx, move |this, _, cx| {
            this.library_open_album(&key, cx);
        }))
    }

    fn render_album_detail(&mut self, detail: &AlbumDetail, cx: &mut Context<Self>) -> Div {
        let pal = self.pal();
        let album = &detail.album;
        let title = if album.title.trim().is_empty() {
            self.t("lib_album_unknown").to_owned()
        } else {
            album.title.clone()
        };
        let cover = match self.library_cover(album.cover_path.as_deref()) {
            Some(image) => img(image)
                .size(px(200.0))
                .rounded_xl()
                .object_fit(ObjectFit::Cover)
                .into_any_element(),
            None => widgets::cover(pal, "musical-note", 200.0).into_any_element(),
        };
        let mut meta_parts: Vec<String> = Vec::new();
        if !album.album_artist.trim().is_empty() {
            meta_parts.push(album.album_artist.clone());
        }
        if let Some(year) = album.year {
            meta_parts.push(year.to_string());
        }
        meta_parts.push(format!(
            "{} {}",
            album.track_count,
            self.t("lib_track_unit")
        ));
        meta_parts.push(fmt_total_duration(album.duration_ms));
        let meta_line = meta_parts.join(" · ");

        let close = widgets::icon_button(
            ("lib-close", 0u32),
            "x-mark",
            self.t("lib_back"),
            pal,
            false,
            false,
            cx,
            |this, _, cx| {
                this.library.selected_album = None;
                this.library.detail = None;
                this.library.expanded_track = None;
                this.library.expanded_lyrics = None;
                cx.notify();
            },
        );
        let header = div()
            .flex()
            .items_start()
            .gap_4()
            .flex_shrink_0()
            .child(cover)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_size(px(24.0))
                            .font_weight(FontWeight::BOLD)
                            .child(title),
                    )
                    .child(div().text_sm().text_color(rgb(pal.muted)).child(meta_line)),
            )
            .child(close);

        let mut rows = div().flex().flex_col().text_sm();
        for track in &detail.tracks {
            let number = track
                .track_no
                .map(|n| format!("{n:02}"))
                .unwrap_or_else(|| "—".to_owned());
            let expanded = self.library.expanded_track == Some(track.id);
            let row = div()
                .id(("lib-track", track.id as u64))
                .flex()
                .items_center()
                .gap_3()
                .px(px(8.0))
                .py(px(7.0))
                .cursor_pointer()
                .border_b_1()
                .border_color(rgb(pal.border))
                .when(expanded, |el| el.bg(rgb(pal.card_hover)))
                .child(crate::icons::icon(
                    if expanded {
                        "chevron-down"
                    } else {
                        "chevron-right"
                    },
                    pal.muted,
                    13.0,
                ))
                .child(
                    div()
                        .w(px(26.0))
                        .flex_shrink_0()
                        .text_color(rgb(pal.muted))
                        .child(number),
                )
                .child(div().flex_1().min_w_0().truncate().child(track.title.clone()))
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(11.0))
                        .text_color(rgb(pal.muted))
                        .child(track.format.to_uppercase()),
                )
                .child(
                    div()
                        .w(px(56.0))
                        .flex_shrink_0()
                        .flex()
                        .justify_end()
                        .text_color(rgb(pal.muted))
                        .child(fmt_duration(track.duration_ms.unwrap_or(0))),
                );
            let track_id = track.id;
            let lyrics_path = track.lyrics_path.clone();
            rows = rows.child(widgets::click(row, cx, move |this, _, cx| {
                this.toggle_track_expand(track_id, lyrics_path.clone(), cx);
            }));
            if expanded {
                rows = rows.child(self.render_track_expand(track, album.cover_path.as_deref()));
            }
        }

        div()
            .flex()
            .flex_col()
            .gap_4()
            .flex_1()
            .min_h_0()
            .w_full()
            .p(px(24.0))
            .child(header)
            .child(widgets::scroll("library-detail-scroll").child(rows))
    }

    fn toggle_track_expand(
        &mut self,
        track_id: i64,
        lyrics_path: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.library.expanded_track == Some(track_id) {
            self.library.expanded_track = None;
            self.library.expanded_lyrics = None;
        } else {
            self.library.expanded_track = Some(track_id);
            self.library.expanded_lyrics = lyrics_path.and_then(|path| {
                let bytes = std::fs::read(path).ok()?;
                let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&bytes);
                let text = String::from_utf8_lossy(bytes).into_owned();
                (!text.trim().is_empty()).then_some(text)
            });
        }
        cx.notify();
    }

    fn render_track_expand(
        &mut self,
        track: &library::TrackRow,
        album_cover: Option<&str>,
    ) -> Div {
        let pal = self.pal();
        let cover_path = track.cover_path.as_deref().or(album_cover);
        let cover = match self.library_cover(cover_path) {
            Some(image) => img(image)
                .size(px(96.0))
                .rounded_lg()
                .object_fit(ObjectFit::Cover)
                .flex_shrink_0()
                .into_any_element(),
            None => widgets::cover(pal, "musical-note", 96.0).into_any_element(),
        };
        let meta_row = |label: &'static str, value: String| -> Div {
            div()
                .flex()
                .items_start()
                .gap_2()
                .child(
                    div()
                        .w(px(48.0))
                        .flex_shrink_0()
                        .text_color(rgb(pal.muted))
                        .child(label),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .whitespace_normal()
                        .child(value),
                )
        };
        let mut quality_parts = vec![track.format.to_uppercase()];
        if let Some(rate) = track.sample_rate {
            quality_parts.push(fmt_sample_rate(rate));
        }
        if let Some(bits) = track.bits_per_sample {
            quality_parts.push(format!("{bits} bit"));
        }
        if let Some(bitrate) = track.bitrate {
            quality_parts.push(format!("{bitrate} kbps"));
        }
        let mut track_pos = String::new();
        if let Some(disc) = track.disc_no {
            track_pos.push_str(&format!("{disc} / "));
        }
        track_pos.push_str(
            &track
                .track_no
                .map(|n| format!("{n:02}"))
                .unwrap_or_else(|| "—".to_owned()),
        );
        let mut meta = div()
            .flex()
            .flex_col()
            .gap_1()
            .text_sm()
            .flex_1()
            .min_w_0()
            .child(meta_row(self.t("lib_meta_artist"), track.artist.clone()))
            .child(meta_row(self.t("lib_meta_album"), track.album.clone()));
        if !track.genre.trim().is_empty() {
            meta = meta.child(meta_row(self.t("lib_meta_genre"), track.genre.clone()));
        }
        if let Some(year) = track.year {
            meta = meta.child(meta_row(self.t("lib_meta_year"), year.to_string()));
        }
        meta = meta
            .child(meta_row(self.t("lib_meta_track"), track_pos))
            .child(meta_row(self.t("lib_meta_quality"), quality_parts.join(" · ")))
            .child(meta_row(
                self.t("lib_meta_duration"),
                fmt_duration(track.duration_ms.unwrap_or(0)),
            ))
            .child(meta_row(self.t("lib_meta_size"), fmt_size(track.file_size)));

        let (lyrics_text, has_lyrics) = match self.library.expanded_lyrics.clone() {
            Some(text) => (text, true),
            None => (self.t("lib_no_lyrics").to_owned(), false),
        };
        let mut lyrics = div()
            .id(("lib-lyrics", track.id as u64))
            .h(px(200.0))
            .w(px(340.0))
            .flex_shrink_0()
            .overflow_y_scroll()
            .text_sm()
            .whitespace_normal()
            .child(lyrics_text);
        if !has_lyrics {
            lyrics = lyrics.text_color(rgb(pal.muted));
        }
        let lyrics_col = div()
            .flex()
            .flex_shrink_0()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.t("lib_lyrics")),
            )
            .child(lyrics);

        div()
            .flex()
            .items_start()
            .gap_4()
            .p(px(12.0))
            .mb(px(4.0))
            .rounded_lg()
            .border_1()
            .border_color(rgb(pal.border))
            .bg(rgb(pal.card))
            .child(cover)
            .child(meta)
            .child(lyrics_col)
    }
}
