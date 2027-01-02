//! 资料库页（L1f）：专辑封面墙、专辑详情/曲目列表、搜索、排序、根目录管理与扫描状态。
//! 业务逻辑全部在 `reprise_runtime::library`，这里只是薄壳。

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use gpui::{
    ClickEvent, Context, Div, Entity, FontWeight, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, ObjectFit, Pixels, Point, Image, Window, anchored, div, img, prelude::*, px, relative,
    rgb, rgba,
};
use reprise_runtime::library::{
    self, AlbumDetail, AlbumLoudness, AlbumSort, AlbumSummary, EditableTags, LibraryConfig,
    LibraryDb, LibraryStats, MbCandidate, ReplayGainTags, RootInfo, ScanError, ScanProgress,
    TrackRow, TrackSort,
};

use crate::search_input::TextInput;
use crate::theme::metrics;
use crate::{RepriseApp, STATE_DIR, widgets};

pub struct LibraryUiState {
    pub albums: Vec<AlbumSummary>,
    /// 单曲视图：全库可见曲目（library_reload 时按 track_sort 拉取）。
    pub tracks: Vec<TrackRow>,
    /// 单曲视图排序：None=默认顺序（无指示箭头）；DataTable 规范三态
    /// 默认→降序→升序→默认，查询层无「无排序」故 None 仍按 TitleAsc 拉。
    pub track_sort: Option<TrackSort>,
    /// 单曲表格虚拟列表（变高：展开行撑高所在行）。
    pub track_list_state: gpui::ListState,
    /// 专辑墙虚拟列表：按列数分行走 gpui::list，只渲染可视行。
    pub album_list_state: gpui::ListState,
    /// 专辑墙渲染快照（排序/目录过滤后的专辑与列布局，渲染项经 entity.update 回读）。
    pub albums_view: Arc<[AlbumSummary]>,
    pub album_cols: usize,
    pub album_card_w: f32,
    /// 渲染快照：过滤后的行与播放队列（gpui::list 渲染项经 entity.update 回读）。
    pub tracks_view: Arc<Vec<TrackRow>>,
    pub tracks_playback: Arc<[(reprise_runtime::player::QueueTrack, crate::view_player::PlayerTrackInfo)]>,
    pub roots: Vec<RootInfo>,
    /// 浏览过滤：仅显示这些根目录的内容；空 = 显示全部（方案 A）。
    pub selected_roots: Vec<String>,
    /// 目录下拉展开态与锚点 bounds（与 open_drop 同模式）。
    pub roots_menu_open: bool,
    pub roots_menu_bounds: Option<gpui::Bounds<gpui::Pixels>>,
    /// 专辑排序菜单展开态与锚点 bounds。
    pub sort_menu_open: bool,
    pub sort_menu_bounds: Option<gpui::Bounds<gpui::Pixels>>,
    pub stats: LibraryStats,
    pub sort: LibrarySort,
    pub manual_order: Vec<String>,
    pub query: Entity<TextInput>,
    pub selected_album: Option<String>,
    pub detail: Option<AlbumDetail>,
    pub scanning: bool,
    pub fs_refresh_pending: bool,
    pub progress: Option<ScanProgress>,
    pub errors: Vec<ScanError>,
    pub scan_error: Option<String>,
    pub picking_root: bool,
    /// 封面缩略图缓存：LRU，上限 64 张（512px 内缩略图，不存原图）
    pub cover_cache: HashMap<String, Arc<Image>>,
    pub cover_cache_order: Vec<String>,
    /// 后台正在生成缩略图的封面路径
    pub thumb_pending: HashSet<String>,
    pub cover_failed: HashSet<String>,
    pub expanded_track: Option<i64>,
    pub album_menu_open: bool,
    pub edit_modal: Option<EditModalState>,
    pub batch_edit_modal: Option<BatchEditModalState>,
    pub batch_selecting: bool,
    pub selected_tracks: HashSet<i64>,
    pub track_menu: Option<TrackContextMenu>,
    pub hovered_cover: Option<String>,
    pub loudness_scanning: bool,
    pub loudness_cancel: Option<Arc<std::sync::atomic::AtomicBool>>,
    pub loudness_modal: Option<LoudnessModal>,
    pub delete_modal: Option<DeleteModal>,
    /// 删除进行中：驱动重绘帧，保证进度弹窗实时刷新。
    pub deleting: bool,
    /// 专辑墙卡片右键菜单：(弹出位置, 专辑 key)。
    pub album_wall_menu: Option<(Point<Pixels>, String)>,
    pub mb_modal: Option<MbModalState>,
}

#[derive(Clone)]
pub struct TrackContextMenu {
    pub position: Point<Pixels>,
    pub path: String,
    pub track: reprise_runtime::player::QueueTrack,
    pub info: crate::view_player::PlayerTrackInfo,
}

#[derive(Clone)]
pub struct MbTrackResult {
    pub path: String,
    pub title: String,
    pub current: Option<EditableTags>,
    pub candidates: Vec<MbCandidate>,
    pub error: Option<String>,
    pub searched: bool,
}

#[derive(Clone)]
pub struct MbModalState {
    /// true：单曲编辑弹窗入口，应用时填回编辑表单字段；false：专辑入口，直接写回所选曲目。
    pub fill_edit: bool,
    pub tracks: Vec<MbTrackResult>,
    pub selected: Vec<Option<usize>>,
    pub pending: usize,
    /// 展开 diff 的候选行：(曲目序号, 候选序号)。
    pub expanded: Option<(usize, usize)>,
}

#[derive(Clone)]
pub enum LoudnessPhase {
    Setup,
    Scanning {
        processed: usize,
        total: usize,
        title: String,
    },
    Results(AlbumLoudness),
}

#[derive(Clone)]
pub struct LoudnessModal {
    pub album_key: String,
    pub tracks: Vec<(String, String)>,
    pub reference_lufs: f64,
    pub oversample: u32,
    pub phase: LoudnessPhase,
}

/// 删除专辑的进度弹窗状态：后台逐个回收文件时更新。
#[derive(Clone)]
pub struct DeleteModal {
    pub total: usize,
    pub done: usize,
}

#[derive(Clone)]
pub enum CoverTarget {
    Album { paths: Vec<String> },
    Track { path: String },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LibrarySort {
    TitleAsc,
    TitleDesc,
    Manual,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum EditField {
    Title,
    Artist,
    AlbumArtist,
    Album,
    Year,
    Genre,
    TrackNo,
    DiscNo,
}

impl EditField {
    fn label_key(self) -> &'static str {
        match self {
            Self::Title => "lib_meta_title",
            Self::Artist => "lib_meta_artist",
            Self::AlbumArtist => "lib_meta_album_artist",
            Self::Album => "lib_meta_album",
            Self::Year => "lib_meta_year",
            Self::Genre => "lib_meta_genre",
            Self::TrackNo => "lib_meta_track_no",
            Self::DiscNo => "lib_meta_disc_no",
        }
    }
}

pub struct EditModalState {
    pub path: String,
    pub inputs: Vec<(EditField, Entity<TextInput>)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BatchField {
    Artist,
    AlbumArtist,
    Album,
    Year,
    Genre,
}

impl BatchField {
    fn label_key(self) -> &'static str {
        match self {
            Self::Artist => "lib_meta_artist",
            Self::AlbumArtist => "lib_meta_album_artist",
            Self::Album => "lib_meta_album",
            Self::Year => "lib_meta_year",
            Self::Genre => "lib_meta_genre",
        }
    }
}

pub struct BatchEditModalState {
    pub paths: Vec<String>,
    pub entries: Vec<(BatchField, bool, Entity<TextInput>)>,
}
fn parse_opt_i32(raw: &str) -> Result<Option<i32>, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    raw.parse::<i32>()
        .map(Some)
        .map_err(|_| format!("invalid number: {raw}"))
}

fn parse_opt_u32(raw: &str) -> Result<Option<u32>, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    raw.parse::<u32>()
        .map(Some)
        .map_err(|_| format!("invalid number: {raw}"))
}

fn rescan_roots() -> Result<(), String> {
    let roots = LibraryConfig::load(Path::new(crate::settings::CONFIG_PATH)).roots;
    let db_path = Path::new(STATE_DIR).join("library.db");
    let mut db = LibraryDb::open(&db_path).map_err(|e| e.to_string())?;
    library::scan(&mut db, &roots, &library::ScanOptions::default())
        .map(|_| ())
        .map_err(|e| e.to_string())
}

impl LibraryUiState {
    pub fn new(cx: &mut Context<RepriseApp>) -> Self {
        Self {
            albums: Vec::new(),
            tracks: Vec::new(),
            track_sort: None,
            track_list_state: gpui::ListState::new(0, gpui::ListAlignment::Top, px(320.0)),
            album_list_state: gpui::ListState::new(0, gpui::ListAlignment::Top, px(320.0)),
            albums_view: Arc::from([]),
            album_cols: 5,
            album_card_w: 168.0,
            tracks_view: Arc::new(Vec::new()),
            tracks_playback: Arc::from([]),
            roots: Vec::new(),
            selected_roots: Vec::new(),
            roots_menu_open: false,
            roots_menu_bounds: None,
            sort_menu_open: false,
            sort_menu_bounds: None,
            stats: LibraryStats::default(),
            sort: LibrarySort::TitleAsc,
            manual_order: Vec::new(),
            query: cx.new(TextInput::new),
            selected_album: None,
            detail: None,
            scanning: false,
            fs_refresh_pending: false,
            progress: None,
            errors: Vec::new(),
            scan_error: None,
            picking_root: false,
            expanded_track: None,
            album_menu_open: false,
            edit_modal: None,
            batch_edit_modal: None,
            batch_selecting: false,
            selected_tracks: HashSet::new(),
            track_menu: None,
            hovered_cover: None,
            cover_cache: HashMap::new(),
            cover_cache_order: Vec::new(),
            thumb_pending: HashSet::new(),
            cover_failed: HashSet::new(),
            loudness_scanning: false,
            loudness_cancel: None,
            loudness_modal: None,
            delete_modal: None,
            deleting: false,
            album_wall_menu: None,
            mb_modal: None,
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

/// 分批回收文件（移入回收站），供删除进度弹窗按批上报进度。
#[cfg(windows)]
fn recycle_many(paths: &[String]) -> Result<(), String> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::Shell::{
        FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, SHFILEOPSTRUCTW,
        SHFileOperationW,
    };
    use windows::core::PCWSTR;
    let existing: Vec<&String> = paths.iter().filter(|p| Path::new(p).exists()).collect();
    if existing.is_empty() {
        return Ok(());
    }
    let mut wide: Vec<u16> = Vec::new();
    for path in &existing {
        wide.extend(path.encode_utf16());
        wide.push(0);
    }
    wide.push(0);
    let flags = (FOF_ALLOWUNDO.0 | FOF_NOCONFIRMATION.0 | FOF_SILENT.0 | FOF_NOERRORUI.0) as u16;
    let mut op = SHFILEOPSTRUCTW {
        hwnd: HWND::default(),
        wFunc: FO_DELETE,
        pFrom: PCWSTR(wide.as_ptr()),
        pTo: PCWSTR::null(),
        fFlags: flags,
        fAnyOperationsAborted: Default::default(),
        hNameMappings: std::ptr::null_mut(),
        lpszProgressTitle: PCWSTR::null(),
    };
    let code = unsafe { SHFileOperationW(&mut op) };
    if code != 0 {
        return Err(format!(
            "recycle {} failed (code {code})",
            existing.iter().map(|s| s.as_str()).collect::<Vec<_>>().join("; ")
        ));
    }
    Ok(())
}

#[cfg(not(windows))]
fn recycle_many(paths: &[String]) -> Result<(), String> {
    for path in paths {
        if Path::new(path).exists() {
            std::fs::remove_file(path).map_err(|e| format!("{path}: {e}"))?;
        }
    }
    Ok(())
}

fn norm_path(path: &Path) -> String {
    let s = path.to_string_lossy().replace('/', "\\");
    if cfg!(windows) { s.to_lowercase() } else { s }
}

fn prune_empty_dirs(files: &[String], roots: &[std::path::PathBuf]) {
    let root_keys: Vec<String> = roots.iter().map(|r| norm_path(r)).collect();
    let mut dirs: Vec<std::path::PathBuf> = Vec::new();
    for file in files {
        if let Some(parent) = Path::new(file).parent() {
            let parent = parent.to_path_buf();
            if !dirs.iter().any(|d| norm_path(d) == norm_path(&parent)) {
                dirs.push(parent);
            }
        }
    }
    dirs.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
    for mut dir in dirs {
        loop {
            if dir.as_os_str().is_empty() || root_keys.contains(&norm_path(&dir)) {
                break;
            }
            if std::fs::remove_dir(&dir).is_err() {
                break;
            }
            match dir.parent() {
                Some(parent) if !parent.as_os_str().is_empty() => dir = parent.to_path_buf(),
                _ => break,
            }
        }
    }
}

fn meta_cell(
    pal: crate::theme::Palette,
    label: &'static str,
    value: String,
    scale: f32,
) -> Div {
    div()
        .flex()
        .items_start()
        .gap_1()
        .text_size(px(14.0 * scale))
        .child(div().text_color(rgb(pal.muted)).child(format!("{label}:")))
        .child(div().child(value))
}

/// gpui-kit menu 规范的菜单项：图标 + 文案，危险项红字置分隔线后；动作统一在
/// 点击/Enter 后由面板关闭菜单。
pub(crate) type MenuAction = std::rc::Rc<dyn Fn(&mut RepriseApp, &mut gpui::Window, &mut Context<RepriseApp>)>;

pub(crate) struct MenuEntry {
    pub(crate) id: &'static str,
    pub(crate) icon_name: &'static str,
    pub(crate) label: String,
    pub(crate) danger: bool,
    pub(crate) sep_before: bool,
    /// 勾选态标记（目录多选下拉用；勾选时行首显示 check）。
    pub(crate) checked: bool,
    /// 动作执行后不关闭菜单（勾选切换用）。
    pub(crate) keep_open: bool,
    /// 行尾移除按钮的动作（目录移除用；悬停出现）。
    pub(crate) on_remove: Option<MenuAction>,
    pub(crate) action: MenuAction,
}

pub(crate) fn menu_item_row(
    item: &MenuEntry,
    index: usize,
    highlighted: bool,
    pal: crate::theme::Palette,
    cx: &mut Context<RepriseApp>,
) -> gpui::Stateful<Div> {
    let (fg, hover_bg, icon_color) = if item.danger {
        (pal.danger, pal.danger_bg, pal.danger)
    } else {
        (pal.fg, pal.card_hover, pal.muted)
    };
    let row = div()
        .id((item.id, index as u32))
        .flex()
        .items_center()
        .gap_2()
        .px(px(9.0))
        .h(px(30.0))
        .rounded_md()
        .cursor_pointer()
        .text_sm()
        .text_color(rgb(fg))
        // 键盘高亮与悬停共用同一底色（gpui-kit menu 规范）。
        .bg(rgb(if highlighted { hover_bg } else { pal.card }))
        .hover(move |style| style.bg(rgb(hover_bg)))
        .on_mouse_move(cx.listener(move |this, _: &MouseMoveEvent, _, cx| {
            // 悬停同步键盘高亮：指针所在行即 Enter 将激活的行。
            if this.menu_highlight != index {
                this.menu_highlight = index;
                cx.notify();
            }
        }))
        // 勾选态：行首 check 占位对齐（目录多选下拉）。
        .child(div().w(px(14.0)).flex_shrink_0().when(item.checked, |el| {
            el.child(crate::icons::icon("check", pal.fg, 13.0))
        }))
        .child(crate::icons::icon(item.icon_name, icon_color, 14.0))
        .child(div().flex_1().min_w_0().truncate().child(item.label.clone()));
    let row = if let Some(remove) = &item.on_remove {
        let remove = remove.clone();
        row.child(widgets::click(
            div()
                .id((item.id, (index + 1_000) as u32))
                .flex()
                .items_center()
                .justify_center()
                .size(px(20.0))
                .rounded_sm()
                .cursor_pointer()
                .hover(move |s| s.bg(rgb(pal.card_hover)))
                .child(crate::icons::icon("x-mark", pal.muted, 12.0)),
            cx,
            move |this, window, cx| {
                remove(this, window, cx);
                this.close_app_menu(window, cx);
            },
        ))
    } else {
        row
    };
    let action = item.action.clone();
    let keep_open = item.keep_open;
    widgets::click(row, cx, move |this, window, cx| {
        action(this, window, cx);
        if !keep_open {
            this.close_app_menu(window, cx);
        }
    })
}

impl RepriseApp {
    /// 专辑卡片宽度：默认窗口固定 5 列、最大化窗口固定 8 列，卡片按内容区均分。
    /// 内容区 = 视口宽 - 侧栏 232 - 页面左右边距 48。
    fn album_card_width(viewport_width: f32, maximized: bool) -> f32 {
        const GAP: f32 = 16.0;
        const MIN: f32 = 168.0;
        const MAX: f32 = 420.0;
        let columns = if maximized { 8.0 } else { 5.0 };
        let content = (viewport_width - 232.0 - 48.0).max(MIN * 5.0 + GAP * 4.0);
        ((content - GAP * (columns - 1.0)) / columns).clamp(MIN, MAX)
    }

    /// 专辑墙每行实际列数：与 flex_wrap 的换行行为一致（卡宽被 MAX 鍳住后
    /// 宽视口一行可超 8 张），虚拟列表按行走行渲染时必须与实际列数对齐。
    fn album_columns(viewport_width: f32, maximized: bool) -> usize {
        const GAP: f32 = 16.0;
        let card = Self::album_card_width(viewport_width, maximized);
        let content = (viewport_width - 232.0 - 48.0).max(168.0 * 5.0 + GAP * 4.0);
        (((content + GAP) / (card + GAP)).floor() as usize).max(1)
    }

    /// 专辑墙虚拟列表的第 row 行（每行 album_cols 张卡片，经 entity.update 回到视图上下文）。
    /// 最后一行是统计行，跟内容一起滚动。
    fn render_album_row(&mut self, row: usize, cx: &mut Context<Self>) -> gpui::AnyElement {
        let cols = self.library.album_cols;
        let rows = self.library.albums_view.len().div_ceil(cols);
        if row >= rows {
            let pal = self.pal();
            return div()
                .flex()
                .justify_center()
                .pt_2()
                .text_sm()
                .text_color(rgb(pal.muted))
                .child(format!(
                    "{} {} · {} {} · {}",
                    self.library.stats.albums,
                    self.t("lib_album_unit"),
                    self.library.stats.tracks,
                    self.t("lib_track_unit"),
                    fmt_total_duration(self.library.stats.duration_ms)
                ))
                .into_any_element();
        }
        let card_width = self.library.album_card_w;
        let start = row * cols;
        let end = (start + cols).min(self.library.albums_view.len());
        let mut row_el = div().flex().gap_4().content_start();
        if start < end {
            let cards: Vec<AlbumSummary> = self.library.albums_view[start..end].to_vec();
            for (offset, album) in cards.into_iter().enumerate() {
                let index = start + offset;
                row_el = row_el.child(self.render_album_card(index, album, card_width, cx));
            }
        }
        row_el.into_any_element()
    }

    /// 从索引重新加载专辑墙/根目录/统计（不重扫文件）。
    pub fn library_reload(&mut self, _cx: &mut Context<Self>) {
        let Some(db) = open_library_db() else {
            return;
        };
        self.library.albums =
            library::list_albums(&db, AlbumSort::TitleAsc, None).unwrap_or_default();
        // 单曲视图数据：按当前排序拉全库可见曲目（查询过滤在渲染时做，避免每次输入重查库）。
        self.library.tracks =
            library::list_tracks(
                &db,
                self.library.track_sort.unwrap_or(TrackSort::TitleAsc),
                None,
            )
            .unwrap_or_default();
        self.library.manual_order =
            LibraryConfig::load(Path::new(crate::settings::CONFIG_PATH)).album_order;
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
        self.library.selected_tracks.retain(|id| {
            self.library
                .detail
                .as_ref()
                .is_some_and(|d| d.tracks.iter().any(|t| t.id == *id))
        });
    }
    /// 同步根目录监听：根目录列表变化时重建 watcher。
    pub fn library_sync_watcher(&mut self, _cx: &mut Context<Self>) {

        let roots = LibraryConfig::load(Path::new(crate::settings::CONFIG_PATH)).roots;
        if self.library_watched_roots == roots
            && (self.library_watcher.is_some() || roots.is_empty())
        {
            return;
        }
        self.library_watcher = None;
        self.library_watched_roots = roots.clone();
        let tx = self.events_tx.clone();
        self.library_watcher = library::LibraryWatcher::spawn(&roots, move || {
            let _ = tx.send(crate::UiEvent::LibraryFsChanged);
        });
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
    /// 目录下拉覆盖层：勾选切换（不关闭）、行尾 × 移除目录、末尾「添加目录…」。
    pub fn render_roots_menu_overlay(&mut self, cx: &mut Context<Self>) -> Option<Div> {
        if !self.library.roots_menu_open {
            return None;
        }
        let pal = self.pal();
        let bounds = self.library.roots_menu_bounds?;
        let selected = self.library.selected_roots.clone();
        let roots = self.library.roots.clone();
        let mut entries: Vec<MenuEntry> = roots
            .iter()
            .enumerate()
            .map(|(_index, root)| {
                let path = root.path.clone();
                let path_for_remove = path.clone();
                let path_for_toggle = path.clone();
                let checked = selected.contains(&path);
                let label = if root.offline {
                    format!("{} ({})", path, self.t("lib_root_offline"))
                } else {
                    path.clone()
                };
                MenuEntry {
                    id: "lib-roots-item",
                    icon_name: "folder-open",
                    label,
                    danger: false,
                    sep_before: false,
                    checked,
                    keep_open: true,
                    on_remove: Some(std::rc::Rc::new(move |this, _, cx| {
                        this.library_remove_root(&path_for_remove, cx);
                    })),
                    action: std::rc::Rc::new(move |this, _, cx| {
                        if !this.library.selected_roots.contains(&path_for_toggle) {
                            this.library.selected_roots.push(path_for_toggle.clone());
                        } else {
                            this.library
                                .selected_roots
                                .retain(|r| r != &path_for_toggle);
                        }
                        cx.notify();
                    }),
                }
            })
            .collect();
        entries.push(MenuEntry {
            id: "lib-roots-add",
            icon_name: "plus",
            label: self.t("lib_roots_add").to_owned(),
            danger: false,
            sep_before: true,
            checked: false,
            keep_open: false,
            on_remove: None,
            action: std::rc::Rc::new(move |this, _, cx| {
                this.library_pick_root(cx);
            }),
        });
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
                    anchored()
                        .attach(bounds, gpui::Anchor::BottomLeft)
                        .offset(gpui::point(px(0.0), px(metrics::XS)))
                        .child(widgets::swallow(panel)),
                ),
        )
    }

    /// 专辑排序菜单覆盖层：标题升/降/手动三选一，勾选当前，选中后关闭。
    pub fn render_sort_menu_overlay(&mut self, cx: &mut Context<Self>) -> Option<Div> {
        if !self.library.sort_menu_open {
            return None;
        }
        let pal = self.pal();
        let bounds = self.library.sort_menu_bounds?;
        let current = self.library.sort;
        let options = [
            ("lib-sort-asc", "lib_sort_asc", LibrarySort::TitleAsc, "arrow-up"),
            (
                "lib-sort-desc",
                "lib_sort_desc",
                LibrarySort::TitleDesc,
                "arrow-down",
            ),
            (
                "lib-sort-manual",
                "lib_sort_manual",
                LibrarySort::Manual,
                "arrows-up-down",
            ),
        ];
        let entries = options
            .into_iter()
            .map(|(id, label_key, sort, icon_name)| MenuEntry {
                id,
                icon_name,
                label: self.t(label_key).to_owned(),
                danger: false,
                sep_before: false,
                checked: current == sort,
                keep_open: false,
                on_remove: None,
                action: std::rc::Rc::new(move |this, _, cx| {
                    this.set_library_sort(sort, cx);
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
                    anchored()
                        .attach(bounds, gpui::Anchor::BottomLeft)
                        .offset(gpui::point(px(0.0), px(metrics::XS)))
                        .child(widgets::swallow(panel)),
                ),
        )
    }

    /// 输出设备菜单覆盖层：复用播放栏的选项集（独占/共享/ASIO/系统默认），单选后关闭。
    pub fn render_device_menu_overlay(&mut self, cx: &mut Context<Self>) -> Option<Div> {
        if !self.device_menu_open {
            return None;
        }
        let pal = self.pal();
        let bounds = self.device_menu_bounds?;
        let entries: Vec<MenuEntry> = if self.player.endpoints.is_empty() {
            // 设备列表未就绪：单条状态行（点击关闭）。
            vec![MenuEntry {
                id: "lib-device-status",
                icon_name: "player-volume-high",
                label: self
                    .t(if self.player.scanning.is_some() {
                        "player_scanning_outputs"
                    } else {
                        "player_device_missing"
                    })
                    .to_owned(),
                danger: false,
                sep_before: false,
                checked: false,
                keep_open: false,
                on_remove: None,
                action: std::rc::Rc::new(|_, _, _| {}),
            }]
        } else {
            let (options, current) = self.playback_output_options();
            options
                .into_iter()
                .map(|(key, label)| MenuEntry {
                    id: "lib-device-item",
                    icon_name: "player-volume-high",
                    label,
                    danger: false,
                    sep_before: false,
                    checked: key == current,
                    keep_open: false,
                    on_remove: None,
                    action: std::rc::Rc::new(move |this, _, cx| {
                        this.apply_playback_output_key(&key);
                        cx.notify();
                    }),
                })
                .collect()
        };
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
                    anchored()
                        .attach(bounds, gpui::Anchor::BottomLeft)
                        .offset(gpui::point(px(0.0), px(metrics::XS)))
                        .child(widgets::swallow(panel)),
                ),
        )
    }

    /// 浏览过滤（方案 A）：空选集 = 全部；否则路径前缀命中任一选中根目录。
    fn root_visible(&self, path: &str) -> bool {
        let selected = &self.library.selected_roots;
        if selected.is_empty() {
            return true;
        }
        let norm = norm_path(std::path::Path::new(path));
        selected
            .iter()
            .any(|root| norm.starts_with(&norm_path(std::path::Path::new(root))))
    }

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
        self.library_sync_watcher(cx);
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
            self.library.batch_selecting = false;
            self.library.selected_tracks.clear();
            self.library.track_menu = None;
        }
        cx.notify();
    }

    const LIBRARY_COVER_CACHE_CAP: usize = 64;
    /// 磁盘缩略图最长边（px）
    const COVER_THUMB_MAX: u32 = 512;

    fn library_cover_cache_touch(&mut self, path: &str) {
        if let Some(pos) = self.library.cover_cache_order.iter().position(|p| p == path) {
            let key = self.library.cover_cache_order.remove(pos);
            self.library.cover_cache_order.push(key);
        }
    }

    fn cover_cache_insert(&mut self, path: String, image: Arc<Image>, cx: &mut Context<Self>) {
        self.library.cover_cache.insert(path.clone(), image);
        self.library.cover_cache_order.push(path);
        while self.library.cover_cache_order.len() > Self::LIBRARY_COVER_CACHE_CAP {
            let evicted = self.library.cover_cache_order.remove(0);
            if let Some(image) = self.library.cover_cache.remove(&evicted) {
                // 同步从 GPUI asset 缓存摘掉解码结果，避免纹理滞留显存
                image.remove_asset(cx);
            }
        }
    }

    /// 磁盘缩略图路径：FNV-1a 源路径哈希命名（稳定，重扫不变）
    fn library_cover_thumb_path(path: &str) -> std::path::PathBuf {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in path.as_bytes() {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        Path::new(STATE_DIR)
            .join("library")
            .join("thumbs")
            .join(format!("{hash:016x}.jpg"))
    }

    fn cover_image_from_bytes(bytes: &[u8]) -> Option<Arc<Image>> {
        let format = crate::detect_image_format(bytes)?;
        Some(Arc::new(Image::from_bytes(format, bytes.to_vec())))
    }

    /// 后台线程：读原图 → 解码 → 缩到 ≤512px → JPEG q80 落盘
    fn generate_cover_thumb(src: &Path, thumb: &Path) -> Result<(), String> {
        let log = reprise_net::log::get_logger("library");
        let fail = |stage: &str, error: String| {
            log.warning(&format!(
                "封面缩略图生成失败（{stage}）: {}: {error}",
                src.display()
            ));
            Err(error)
        };
        let bytes = match std::fs::read(src) {
            Ok(bytes) => bytes,
            Err(error) => return fail("读取原图", error.to_string()),
        };
        let img = match image::load_from_memory(&bytes) {
            Ok(img) => img,
            Err(error) => return fail("解码原图", error.to_string()),
        };
        let resized = img.resize(
            Self::COVER_THUMB_MAX,
            Self::COVER_THUMB_MAX,
            image::imageops::FilterType::Triangle,
        );
        if let Some(parent) = thumb.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let mut out = Vec::new();
        if let Err(error) = resized.write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(
            &mut out, 80,
        )) {
            return fail("JPEG 编码", error.to_string());
        }
        if let Err(error) = std::fs::write(thumb, out) {
            return fail("落盘", error.to_string());
        }
        Ok(())
    }

    /// 封面加载：内存 LRU → 磁盘缩略图 → 后台生成（UI 先显示占位符）。
    /// 原「UI 线程同步解码原图」是滚动卡帧的根源，已移到后台线程。
    pub fn library_cover(&mut self, path: Option<&str>, cx: &mut Context<Self>) -> Option<Arc<Image>> {
        let path = path?;
        if self.library.cover_cache.contains_key(path) {
            self.library_cover_cache_touch(path);
            let image = self.library.cover_cache.get(path).expect("just checked");
            return Some(image.clone());
        }
        if self.library.cover_failed.contains(path) || self.library.thumb_pending.contains(path) {
            return None;
        }
        let thumb_path = Self::library_cover_thumb_path(path);
        if let Ok(bytes) = std::fs::read(&thumb_path) {
            if let Some(image) = Self::cover_image_from_bytes(&bytes) {
                self.cover_cache_insert(path.to_owned(), image.clone(), cx);
                return Some(image);
            }
            // 缓存文件损坏：删除后走重新生成
            reprise_net::log::get_logger("library").warning(&format!(
                "封面缩略图缓存损坏，已删除待重生成: {thumb_path:?}"
            ));
            let _ = std::fs::remove_file(&thumb_path);
        }
        self.library.thumb_pending.insert(path.to_owned());
        let src = path.to_owned();
        let tx = self.events_tx.clone();
        std::thread::spawn(move || {
            let ok = RepriseApp::generate_cover_thumb(Path::new(&src), &thumb_path).is_ok();
            let _ = tx.send(crate::UiEvent::LibraryThumbReady { path: src, ok });
        });
        None
    }

    fn edit_input(&mut self, value: &str, cx: &mut Context<Self>) -> Entity<TextInput> {
        let pal = self.pal();
        let style = pal.input_style(false);
        let value = value.to_owned();
        cx.new(|cx| {
            let mut input = TextInput::new(cx);
            input.set_content(&value);
            input.set_style(style);
            input
        })
    }

    fn open_track_edit(&mut self, track: &library::TrackRow, cx: &mut Context<Self>) {
        let values = [
            (EditField::Title, track.title.clone()),
            (EditField::Artist, track.artist.clone()),
            (EditField::AlbumArtist, track.album_artist.clone()),
            (EditField::Album, track.album.clone()),
            (
                EditField::Year,
                track.year.map(|y| y.to_string()).unwrap_or_default(),
            ),
            (EditField::Genre, track.genre.clone()),
            (
                EditField::TrackNo,
                track.track_no.map(|n| n.to_string()).unwrap_or_default(),
            ),
            (
                EditField::DiscNo,
                track.disc_no.map(|n| n.to_string()).unwrap_or_default(),
            ),
        ];
        let inputs = values
            .into_iter()
            .map(|(field, value)| (field, self.edit_input(&value, cx)))
            .collect();
        self.library.edit_modal = Some(EditModalState {
            path: track.path.clone(),
            inputs,
        });
        self.library.album_menu_open = false;
        cx.notify();
    }

    fn close_edit_modal(&mut self, cx: &mut Context<Self>) {
        self.library.edit_modal = None;
        cx.notify();
    }

    fn submit_edit_modal(&mut self, cx: &mut Context<Self>) {
        let Some(modal) = self.library.edit_modal.as_ref() else {
            return;
        };
        let mut texts: Vec<(EditField, String)> = Vec::new();
        for (field, input) in &modal.inputs {
            texts.push((*field, input.read(cx).content()));
        }
        let value_of = |field: EditField| -> String {
            texts
                .iter()
                .find(|(f, _)| *f == field)
                .map(|(_, v)| v.clone())
                .unwrap_or_default()
        };
        let year = match parse_opt_i32(&value_of(EditField::Year)) {
            Ok(y) => y,
            Err(error) => {
                self.toast_error(self.t("edit_invalid"), error);
                return;
            }
        };
        let track_no = match parse_opt_u32(&value_of(EditField::TrackNo)) {
            Ok(n) => n,
            Err(error) => {
                self.toast_error(self.t("edit_invalid"), error);
                return;
            }
        };
        let disc_no = match parse_opt_u32(&value_of(EditField::DiscNo)) {
            Ok(n) => n,
            Err(error) => {
                self.toast_error(self.t("edit_invalid"), error);
                return;
            }
        };
        let path = modal.path.clone();
        let tags = EditableTags {
            title: value_of(EditField::Title),
            artist: value_of(EditField::Artist),
            album_artist: value_of(EditField::AlbumArtist),
            album: value_of(EditField::Album),
            year,
            genre: value_of(EditField::Genre),
            track_no,
            disc_no,
        };
        self.library.edit_modal = None;
        let tx = self.events_tx.clone();
        std::thread::spawn(move || {
            let result = (|| -> Result<(), String> {
                library::write_track_tags(Path::new(&path), &tags).map_err(|e| e.to_string())?;
                rescan_roots()
            })();
            let _ = tx.send(crate::UiEvent::LibraryEditDone { result });
        });
        cx.notify();
    }

    fn open_batch_edit(&mut self, cx: &mut Context<Self>) {
        let detail_paths: Option<Vec<String>> = self.library.detail.as_ref().map(|detail| {
            detail
                .tracks
                .iter()
                .filter(|t| self.library.selected_tracks.contains(&t.id))
                .map(|t| t.path.clone())
                .collect()
        });
        // 单曲视图：从快照行取选中路径。
        let snapshot_paths: Vec<String> = self
            .library
            .tracks_view
            .iter()
            .filter(|t| self.library.selected_tracks.contains(&t.id))
            .map(|t| t.path.clone())
            .collect();
        let paths = detail_paths.unwrap_or(snapshot_paths);
        if paths.is_empty() {
            return;
        }
        let entries = [
            BatchField::Artist,
            BatchField::AlbumArtist,
            BatchField::Album,
            BatchField::Year,
            BatchField::Genre,
        ]
        .into_iter()
        .map(|field| (field, false, self.edit_input("", cx)))
        .collect();
        self.library.batch_edit_modal = Some(BatchEditModalState { paths, entries });
        cx.notify();
    }

    fn close_batch_edit(&mut self, cx: &mut Context<Self>) {
        self.library.batch_edit_modal = None;
        cx.notify();
    }

    fn submit_batch_edit(&mut self, cx: &mut Context<Self>) {
        let Some(modal) = self.library.batch_edit_modal.as_ref() else {
            return;
        };
        let mut patch = library::TagPatch::default();
        for (field, enabled, input) in &modal.entries {
            if !*enabled {
                continue;
            }
            let value = input.read(cx).content().trim().to_owned();
            match field {
                BatchField::Year => {
                    patch.year = if value.is_empty() {
                        library::FieldPatch::Clear
                    } else {
                        match value.parse::<i32>() {
                            Ok(year) => library::FieldPatch::Set(year),
                            Err(_) => {
                                self.toast_error(
                                    self.t("edit_invalid"),
                                    format!("invalid number: {value}"),
                                );
                                return;
                            }
                        }
                    };
                }
                _ => {
                    let field_patch = if value.is_empty() {
                        library::FieldPatch::Clear
                    } else {
                        library::FieldPatch::Set(value)
                    };
                    match field {
                        BatchField::Artist => patch.artist = field_patch,
                        BatchField::AlbumArtist => patch.album_artist = field_patch,
                        BatchField::Album => patch.album = field_patch,
                        BatchField::Genre => patch.genre = field_patch,
                        BatchField::Year => unreachable!(),
                    }
                }
            }
        }
        if patch.is_empty() {
            self.toast_error(self.t("edit_invalid"), self.t("lib_batch_edit_none"));
            return;
        }
        let paths = modal.paths.clone();
        self.library.batch_edit_modal = None;
        self.library.batch_selecting = false;
        self.library.selected_tracks.clear();
        let tx = self.events_tx.clone();
        std::thread::spawn(move || {
            let result = (|| -> Result<(), String> {
                let report =
                    library::edit_tracks(&paths, &patch, &library::BatchEditOptions::default());
                let rescan = rescan_roots();
                if !report.failures.is_empty() {
                    let detail = report
                        .failures
                        .iter()
                        .take(3)
                        .map(|(path, error)| {
                            let name = Path::new(path)
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_else(|| path.clone());
                            format!("{name}: {error}")
                        })
                        .collect::<Vec<_>>()
                        .join("; ");
                    return Err(format!(
                        "{} updated, {} failed: {detail}",
                        report.updated,
                        report.failures.len()
                    ));
                }
                rescan
            })();
            let _ = tx.send(crate::UiEvent::LibraryEditDone { result });
        });
        cx.notify();
    }

    fn show_delete_album_dialog(
        &mut self,
        detail: &AlbumDetail,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        self.library.album_menu_open = false;
        let mut paths: Vec<String> = Vec::new();
        let mut add = |path: String| {
            if !paths.iter().any(|p| p.eq_ignore_ascii_case(&path)) {
                paths.push(path);
            }
        };
        for track in &detail.tracks {
            add(track.path.clone());
            if let Some(lyrics) = &track.lyrics_path {
                add(lyrics.clone());
            }
            if let Some(dir) = Path::new(&track.path).parent() {
                for cover in library::cover::cover_candidates(dir) {
                    add(cover.to_string_lossy().into_owned());
                }
            }
        }
        let count = paths.len();
        let body = self.t("lib_delete_body").replace("{n}", &count.to_string());
        let dialog = crate::feedback::DialogState {
            title: self.t("lib_delete_title").to_owned(),
            body,
            tone: crate::feedback::Tone::Warning,
            copy: None,
            confirm_label: self.t("lib_delete_confirm").to_owned(),
            cancel_label: Some(self.t("cancel").to_owned()),
            action: crate::feedback::DialogAction::DeleteLibraryAlbum { paths },
        };
        self.open_dialog(dialog, window, cx);
    }

    pub fn library_delete_album(&mut self, paths: Vec<String>, cx: &mut Context<Self>) {
        let tx = self.events_tx.clone();
        let roots = LibraryConfig::load(Path::new(crate::settings::CONFIG_PATH)).roots;
        let total = paths.len();
        self.library.delete_modal = Some(DeleteModal { total, done: 0 });
        self.library.deleting = true;
        std::thread::spawn(move || {
            let mut last_error: Option<String> = None;
            // 分批回收：逐文件调 SHFileOperation 的 shell 开销太大，8 个一批兼顾速度与进度粒度。
            const BATCH: usize = 8;
            for (index, chunk) in paths.chunks(BATCH).enumerate() {
                if let Err(error) = recycle_many(chunk) {
                    last_error.get_or_insert(error);
                }
                let _ = tx.send(crate::UiEvent::LibraryDeleteProgress {
                    done: ((index + 1) * BATCH).min(total),
                    total,
                });
            }
            let result = match last_error {
                Some(error) => Err(error),
                None => {
                    prune_empty_dirs(&paths, &roots);
                    rescan_roots()
                }
            };
            let _ = tx.send(crate::UiEvent::LibraryEditDone { result });
        });
        cx.notify();
    }

    pub fn render_library_edit_modal(&mut self, cx: &mut Context<Self>) -> Option<Div> {
        let pal = self.pal();
        let inputs = self.library.edit_modal.as_ref()?.inputs.clone();
        let title = self.t("lib_edit_track_title");
        let mut fields = div().flex().flex_col().gap_3();
        let mut iter = inputs.into_iter();
        while let Some((field, input)) = iter.next() {
            let cell = |field: EditField, input: Entity<TextInput>, this: &RepriseApp| {
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(pal.muted))
                            .child(this.t(field.label_key())),
                    )
                    .child(input)
            };
            let first = cell(field, input, self);
            let row = if let Some((field2, input2)) = iter.next() {
                div()
                    .flex()
                    .items_start()
                    .gap_3()
                    .child(first)
                    .child(cell(field2, input2, self))
            } else {
                div().flex().gap_3().child(first)
            };
            fields = fields.child(row);
        }
        let close = widgets::icon_button(
            "lib-edit-close",
            "x-mark",
            self.t("close"),
            pal,
            false,
            false,
            cx,
            |this, _, cx| this.close_edit_modal(cx),
        );
        let search = widgets::text_button(
            ("lib-edit-search", 0u32),
            Some("magnifying-glass"),
            self.t("mb_search"),
            pal,
            widgets::ButtonKind::Secondary,
            false,
            cx,
            |this, _, cx| this.open_mb_for_edit(cx),
        );
        let cancel = widgets::text_button(
            ("lib-edit-cancel", 0u32),
            None,
            self.t("cancel"),
            pal,
            widgets::ButtonKind::Secondary,
            false,
            cx,
            |this, _, cx| this.close_edit_modal(cx),
        );
        let save = widgets::text_button(
            ("lib-edit-save", 0u32),
            Some("check"),
            self.t("save"),
            pal,
            widgets::ButtonKind::Primary,
            false,
            cx,
            |this, _, cx| this.submit_edit_modal(cx),
        );
        let body = widgets::modal_body(div().id("lib-edit-body").flex_1().child(fields));
        let panel = widgets::panel(pal)
            .flex()
            .flex_col()
            .w(px(560.0))
            .max_h(relative(0.82))
            .min_h_0()
            .shadow_lg()
            .child(widgets::modal_header(pal, title, close))
            .child(body)
            .child(widgets::modal_footer(pal, Some(search), [cancel, save]));
        let overlay = widgets::modal_base(pal, &self.modal_focus, panel)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    this.close_edit_modal(cx);
                    cx.stop_propagation();
                }
            }));
        Some(overlay)
    }

    pub fn render_library_batch_edit_modal(&mut self, cx: &mut Context<Self>) -> Option<Div> {
        let pal = self.pal();
        let entries = self.library.batch_edit_modal.as_ref()?.entries.clone();
        let count = self
            .library
            .batch_edit_modal
            .as_ref()
            .map_or(0, |m| m.paths.len());
        let title = self.t("lib_batch_edit_title");
        let hint = self.t("lib_batch_edit_hint");
        let mut fields = div().flex().flex_col().gap_3();
        for (index, (field, enabled, input)) in entries.into_iter().enumerate() {
            let toggle = widgets::checkbox(
                ("lib-batch-check", index as u32),
                enabled,
                pal,
                cx,
                move |this, _, cx| {
                    if let Some(modal) = this.library.batch_edit_modal.as_mut() {
                        if let Some((_, enabled, _)) = modal.entries.get_mut(index) {
                            *enabled = !*enabled;
                        }
                    }
                    cx.notify();
                },
            );
            fields = fields.child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(toggle)
                    .child(
                        div()
                            .w(px(88.0))
                            .flex_shrink_0()
                            .text_sm()
                            .text_color(rgb(pal.muted))
                            .child(self.t(field.label_key())),
                    )
                    .child(div().flex_1().min_w_0().child(input)),
            );
        }
        let close = widgets::icon_button(
            "lib-batch-close",
            "x-mark",
            self.t("close"),
            pal,
            false,
            false,
            cx,
            |this, _, cx| this.close_batch_edit(cx),
        );
        let cancel = widgets::text_button(
            ("lib-batch-cancel", 0u32),
            None,
            self.t("cancel"),
            pal,
            widgets::ButtonKind::Secondary,
            false,
            cx,
            |this, _, cx| this.close_batch_edit(cx),
        );
        let save = widgets::text_button(
            ("lib-batch-save", 0u32),
            Some("check"),
            self.t("save"),
            pal,
            widgets::ButtonKind::Primary,
            false,
            cx,
            |this, _, cx| this.submit_batch_edit(cx),
        );
        let body = widgets::modal_body(
            div()
                .id("lib-batch-edit-body")
                .flex_1()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_sm()
                        .text_color(rgb(pal.muted))
                        .child(format!("{count} {}", self.t("lib_track_unit")))
                        .child(hint),
                )
                .child(fields),
        );
        let panel = widgets::panel(pal)
            .flex()
            .flex_col()
            .w(px(560.0))
            .max_h(relative(0.82))
            .min_h_0()
            .shadow_lg()
            .child(widgets::modal_header(pal, title, close))
            .child(body)
            .child(widgets::modal_footer(pal, None, [cancel, save]));
        let overlay = widgets::modal_base(pal, &self.modal_focus, panel)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    this.close_batch_edit(cx);
                    cx.stop_propagation();
                }
            }));
        Some(overlay)
    }

    fn open_loudness_scan(&mut self, detail: &AlbumDetail, cx: &mut Context<Self>) {
        let tracks: Vec<(String, String)> = detail
            .tracks
            .iter()
            .map(|t| (t.path.clone(), t.title.clone()))
            .collect();
        self.library.album_menu_open = false;
        self.library.loudness_modal = Some(LoudnessModal {
            album_key: detail.album.key.clone(),
            tracks,
            reference_lufs: self.settings.replaygain_target_lufs,
            oversample: self.settings.replaygain_true_peak_oversample,
            phase: LoudnessPhase::Setup,
        });
        cx.notify();
    }

    fn select_loudness_reference(&mut self, _cx: &mut Context<Self>, _id: &str, key: &str) {
        let Some((_, _, lufs)) = library::loudness::REFERENCE_PRESETS
            .iter()
            .find(|(preset, _, _)| *preset == key)
        else {
            return;
        };
        self.settings.replaygain_target_lufs = *lufs;
        if let Some(modal) = self.library.loudness_modal.as_mut() {
            modal.reference_lufs = *lufs;
        }
        let _ = self.settings.save(Path::new(crate::settings::CONFIG_PATH));
    }

    fn begin_loudness_scan(&mut self, cx: &mut Context<Self>) {
        let Some(modal) = self.library.loudness_modal.clone() else {
            return;
        };
        if modal.tracks.is_empty() || self.library.loudness_scanning {
            return;
        }
        let total = modal.tracks.len();
        if let Some(modal) = self.library.loudness_modal.as_mut() {
            modal.phase = LoudnessPhase::Scanning {
                processed: 0,
                total,
                title: String::new(),
            };
        }
        self.library.loudness_scanning = true;
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.library.loudness_cancel = Some(cancel.clone());
        let tx = self.events_tx.clone();
        let tracks = modal.tracks.clone();
        let album_key = modal.album_key.clone();
        let oversample = modal.oversample;
        std::thread::spawn(move || {
            let log = reprise_net::log::get_logger("library");
            log.info(&format!(
                "响度扫描开始: 专辑 {album_key}，{} 首，过采样 {}x",
                tracks.len(),
                oversample
            ));
            let progress_tx = tx.clone();
            let progress = move |index: usize, total: usize, title: &str| {
                let _ = progress_tx.send(crate::UiEvent::LibraryLoudnessProgress {
                    index,
                    total,
                    title: title.to_owned(),
                });
            };
            let result = library::loudness::measure_album(
                &tracks,
                oversample,
                Some(cancel.as_ref()),
                Some(&progress),
            )
            .map_err(|e| e.to_string());
            match &result {
                Ok(_) => log.info("响度扫描完成"),
                Err(error) => log.error(&format!("响度扫描失败: {error}")),
            }
            let _ = tx.send(crate::UiEvent::LibraryLoudnessDone {
                album_key,
                tracks,
                result,
            });
        });
        cx.notify();
    }

    fn cancel_loudness(&mut self, cx: &mut Context<Self>) {
        if let Some(cancel) = &self.library.loudness_cancel {
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        self.library.loudness_modal = None;
        cx.notify();
    }

    fn apply_loudness_modal(&mut self, cx: &mut Context<Self>) {
        let Some(modal) = self.library.loudness_modal.clone() else {
            return;
        };
        let LoudnessPhase::Results(result) = modal.phase else {
            return;
        };
        let Some(album_lufs) = result.integrated_lufs else {
            self.toast_error(self.t("loudness_failed"), "no measurable tracks".to_owned());
            return;
        };
        let reference = modal.reference_lufs;
        let write_r128 = self.settings.replaygain_write_r128;
        let album_gain = library::gain_db(reference, album_lufs);
        let album_peak = result.true_peak_dbfs.map(library::loudness::db_to_linear);
        let mut jobs: Vec<(String, ReplayGainTags)> = Vec::new();
        for track in &result.tracks {
            let Some(lufs) = track.integrated_lufs else {
                continue;
            };
            let Some(peak_db) = track.true_peak_dbfs.or(track.sample_peak_dbfs) else {
                continue;
            };
            jobs.push((
                track.path.clone(),
                ReplayGainTags {
                    track_gain_db: library::gain_db(reference, lufs),
                    track_peak: library::loudness::db_to_linear(peak_db),
                    album_gain_db: Some(album_gain),
                    album_peak,
                    r128_track_gain_db: write_r128.then(|| -23.0 - lufs),
                    r128_album_gain_db: write_r128.then(|| -23.0 - album_lufs),
                },
            ));
        }
        if jobs.is_empty() {
            self.toast_error(self.t("loudness_failed"), "no measurable tracks".to_owned());
            return;
        }
        self.library.loudness_modal = None;
        let tx = self.events_tx.clone();
        std::thread::spawn(move || {
            let result = (|| -> Result<(), String> {
                let mut failures: Vec<String> = Vec::new();
                for (path, tags) in &jobs {
                    if let Err(error) = library::write_replaygain_tags(Path::new(path), tags) {
                        failures.push(format!("{path}: {error}"));
                    }
                }
                if let Some(first) = failures.first() {
                    return Err(if failures.len() > 1 {
                        format!("{first} (+{})", failures.len() - 1)
                    } else {
                        first.clone()
                    });
                }
                rescan_roots()
            })();
            let _ = tx.send(crate::UiEvent::LibraryEditDone { result });
        });
        cx.notify();
    }

    pub fn render_loudness_modal(&mut self, cx: &mut Context<Self>) -> Option<Div> {
        let pal = self.pal();
        let modal = self.library.loudness_modal.clone()?;
        let scanning = matches!(modal.phase, LoudnessPhase::Scanning { .. });
        let mut panel_body: Vec<Div> = Vec::new();
        let mut footer_buttons: Vec<gpui::Stateful<Div>> = Vec::new();
        match &modal.phase {
            LoudnessPhase::Setup => {
                let current_preset = library::loudness::REFERENCE_PRESETS
                    .iter()
                    .find(|(_, _, lufs)| (*lufs - modal.reference_lufs).abs() < 0.001)
                    .map(|(key, _, _)| *key)
                    .unwrap_or("replaygain");
                let options: Vec<(&'static str, String)> = library::loudness::REFERENCE_PRESETS
                    .iter()
                    .map(|(key, label, _)| (*key, (*label).to_owned()))
                    .collect();
                let reference_drop = widgets::dropdown(
                    cx,
                    pal,
                    "loudness-ref",
                    current_preset,
                    options,
                    Self::select_loudness_reference,
                );
                let mut oversample_chips = div().flex().items_center().gap_2();
                for factor in library::loudness::TRUE_PEAK_OVERSAMPLE_CHOICES {
                    let active = modal.oversample == *factor;
                    let chip = div()
                        .id(("loudness-oversample", *factor as u32))
                        .flex()
                        .items_center()
                        .justify_center()
                        .px(px(11.0))
                        .py(px(5.0))
                        .rounded_full()
                        .border_1()
                        .border_color(rgb(if active { pal.ok } else { pal.control_border() }))
                        .bg(rgb(if active { pal.card_hover } else { pal.card }))
                        .text_sm()
                        .text_color(rgb(if active { pal.ok } else { pal.muted }))
                        .cursor_pointer()
                        .hover(move |s| s.bg(rgb(pal.card_hover)))
                        .child(format!("x{factor}"));
                    oversample_chips =
                        oversample_chips.child(widgets::click(chip, cx, move |this, _, cx| {
                            if let Some(modal) = this.library.loudness_modal.as_mut() {
                                modal.oversample = *factor;
                            }
                            this.settings.replaygain_true_peak_oversample = *factor;
                            let _ = this.settings.save(Path::new(crate::settings::CONFIG_PATH));
                            cx.notify();
                        }));
                }
                panel_body.push(div().text_sm().text_color(rgb(pal.muted)).child(format!(
                    "{} {}",
                    modal.tracks.len(),
                    self.t("lib_track_unit")
                )));
                panel_body.push(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_4()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(rgb(pal.muted))
                                        .child(self.t("loudness_reference")),
                                )
                                .child(reference_drop),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(rgb(pal.muted))
                                        .child(self.t("loudness_oversample")),
                                )
                                .child(oversample_chips),
                        )
                        .child(widgets::switch(
                            ("loudness-r128", 0u32),
                            self.t("loudness_write_r128"),
                            self.settings.replaygain_write_r128,
                            pal,
                            self.switch_focus.clone(),
                                                        cx,
                            |this, _, cx| {
                                this.settings.replaygain_write_r128 =
                                    !this.settings.replaygain_write_r128;
                                let _ = this.settings.save(Path::new(crate::settings::CONFIG_PATH));
                                cx.notify();
                            },
                        )),
                );
                footer_buttons.push(widgets::text_button(
                    ("loudness-cancel", 0u32),
                    None,
                    self.t("cancel"),
                    pal,
                    widgets::ButtonKind::Secondary,
                    false,
                    cx,
                    |this, _, cx| {
                        this.library.loudness_modal = None;
                        cx.notify();
                    },
                ));
                footer_buttons.push(widgets::text_button(
                    ("loudness-start", 0u32),
                    Some("signal"),
                    self.t("loudness_start"),
                    pal,
                    widgets::ButtonKind::Primary,
                    false,
                    cx,
                    |this, _, cx| this.begin_loudness_scan(cx),
                ));
            }
            LoudnessPhase::Scanning {
                processed,
                total,
                title,
            } => {
                let fraction = if *total > 0 {
                    (*processed as f32 / *total as f32).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                panel_body.push(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .text_sm()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(if title.is_empty() {
                                    self.t("loudness_scanning").to_owned()
                                } else {
                                    format!("{} · {}", self.t("loudness_scanning"), title)
                                }),
                        )
                        .child(format!("{processed}/{total}")),
                );
                panel_body.push(
                    div()
                        .h(px(6.0))
                        .w_full()
                        .rounded_full()
                        .bg(rgb(pal.card_hover))
                        .child(
                            div()
                                .h_full()
                                .w(relative(fraction))
                                .rounded_full()
                                .bg(rgb(pal.fg)),
                        ),
                );
                footer_buttons.push(widgets::text_button(
                    ("loudness-cancel", 0u32),
                    None,
                    self.t("cancel"),
                    pal,
                    widgets::ButtonKind::Secondary,
                    false,
                    cx,
                    |this, _, cx| this.cancel_loudness(cx),
                ));
            }
            LoudnessPhase::Results(result) => {
                let valid_tracks = result
                    .tracks
                    .iter()
                    .filter(|t| t.integrated_lufs.is_some())
                    .count();
                let mut summary_parts: Vec<String> = Vec::new();
                let mut clip_warning = false;
                if let Some(lufs) = result.integrated_lufs {
                    let gain = library::gain_db(modal.reference_lufs, lufs);
                    summary_parts.push(format!(
                        "{} {lufs:.2} LUFS",
                        self.t("loudness_album_summary")
                    ));
                    summary_parts.push(format!("{gain:+.2} dB"));
                    if let Some(tp) = result.true_peak_dbfs {
                        summary_parts.push(format!("TP {tp:.2} dBFS"));
                        if library::loudness::db_to_linear(tp) * 10.0f64.powf(gain / 20.0) > 1.0 {
                            clip_warning = true;
                        }
                    }
                }
                let mut summary = div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(summary_parts.join(" · "));
                if clip_warning {
                    summary = summary.child(widgets::badge(
                        pal.danger_bg,
                        pal.danger,
                        self.t("loudness_clip_warning"),
                    ));
                }
                let header_row = div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .pb(px(6.0))
                    .border_b_1()
                    .border_color(rgb(pal.border))
                    .text_size(px(12.0))
                    .text_color(rgb(pal.muted))
                    .child(div().flex_1().child(self.t("loudness_track")))
                    .child(
                        div()
                            .w(px(110.0))
                            .child(format!("{} (LUFS)", self.t("loudness_lufs"))),
                    )
                    .child(div().w(px(90.0)).child(self.t("loudness_gain")))
                    .child(div().w(px(110.0)).child(self.t("loudness_true_peak")));
                let mut rows = div().flex().flex_col();
                for track in &result.tracks {
                    let mut row = div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .text_sm()
                        .py(px(6.0))
                        .border_b_1()
                        .border_color(rgb(pal.border))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(track.title.clone()),
                        );
                    if let Some(error) = &track.error {
                        row = row.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(rgb(pal.danger))
                                .child(error.clone()),
                        );
                    } else {
                        let lufs_text = track
                            .integrated_lufs
                            .map(|v| format!("{v:.2}"))
                            .unwrap_or_else(|| "—".to_owned());
                        let gain_text = track
                            .integrated_lufs
                            .map(|v| {
                                format!("{:+.2} dB", library::gain_db(modal.reference_lufs, v))
                            })
                            .unwrap_or_else(|| "—".to_owned());
                        let tp_text = track
                            .true_peak_dbfs
                            .map(|v| format!("{v:.2} dBFS"))
                            .unwrap_or_else(|| "—".to_owned());
                        row = row
                            .child(div().w(px(110.0)).child(lufs_text))
                            .child(div().w(px(90.0)).child(gain_text))
                            .child(div().w(px(110.0)).child(tp_text));
                    }
                    rows = rows.child(row);
                }
                panel_body.push(summary);
                panel_body.push(div().h(px(1.0)).w_full().bg(rgb(pal.border)));
                panel_body.push(header_row);
                panel_body.push(rows);
                footer_buttons.push(widgets::text_button(
                    ("loudness-cancel", 0u32),
                    None,
                    self.t("cancel"),
                    pal,
                    widgets::ButtonKind::Secondary,
                    false,
                    cx,
                    |this, _, cx| {
                        this.library.loudness_modal = None;
                        cx.notify();
                    },
                ));
                footer_buttons.push(widgets::text_button(
                    ("loudness-apply", 0u32),
                    Some("check"),
                    self.t("loudness_apply"),
                    pal,
                    widgets::ButtonKind::Primary,
                    valid_tracks == 0,
                    cx,
                    |this, _, cx| this.apply_loudness_modal(cx),
                ));
            }
        }
        let title = match modal.phase {
            LoudnessPhase::Setup => self.t("loudness_scan"),
            LoudnessPhase::Scanning { .. } => self.t("loudness_scanning"),
            LoudnessPhase::Results(_) => self.t("loudness_title"),
        };
        let mut body = div()
            .id("loudness-body")
            .flex()
            .flex_col()
            .gap_3()
            .flex_1()
            .min_h_0();
        for child in panel_body {
            body = body.child(child);
        }
        let body = widgets::modal_body(body);
        let footer = widgets::modal_footer(pal, None, footer_buttons);
        let close = widgets::icon_button(
            "lib-loudness-close",
            "x-mark",
            self.t("close"),
            pal,
            false,
            false,
            cx,
            |this, _, cx| {
                if this
                    .library
                    .loudness_modal
                    .as_ref()
                    .is_some_and(|m| matches!(m.phase, LoudnessPhase::Scanning { .. }))
                {
                    this.cancel_loudness(cx);
                } else {
                    this.library.loudness_modal = None;
                    cx.notify();
                }
            },
        );
        let panel = widgets::panel(pal)
            .flex()
            .flex_col()
            .w(px(760.0))
            .max_h(relative(0.85))
            .min_h_0()
            .shadow_lg()
            .child(widgets::modal_header(pal, title, close))
            .child(body)
            .child(footer);
        Some(
            widgets::modal_base(pal, &self.modal_focus, panel).on_key_down(
                cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                    if event.keystroke.key == "escape" {
                        if scanning {
                            this.cancel_loudness(cx);
                        } else {
                            this.library.loudness_modal = None;
                            cx.notify();
                        }
                        cx.stop_propagation();
                    }
                }),
            ),
        )
    }

    /// 删除专辑的进度弹窗：不可取消（后台继续删），只展示进度。
    pub fn render_delete_modal(&mut self, cx: &mut Context<Self>) -> Option<Div> {
        let pal = self.pal();
        let modal = self.library.delete_modal.clone()?;
        let fraction = if modal.total > 0 {
            (modal.done as f32 / modal.total as f32).min(1.0)
        } else {
            1.0
        };
        let body = widgets::modal_body(
            div()
                .id("lib-delete-body")
                .flex()
                .flex_col()
                .gap_3()
                .child(
                    div()
                        .text_sm()
                        .text_color(rgb(pal.muted))
                        .child(format!("{} / {}", modal.done, modal.total)),
                )
                .child(widgets::progress_bar(
                    ("lib-delete-progress", 0u32),
                    Some(fraction),
                    false,
                    pal.bar,
                    pal,
                )),
        );
        let close = widgets::icon_button(
            "lib-delete-close",
            "x-mark",
            self.t("close"),
            pal,
            false,
            false,
            cx,
            |this, _, cx| {
                this.library.delete_modal = None;
                cx.notify();
            },
        );
        let panel = widgets::panel(pal)
            .flex()
            .flex_col()
            .w(px(420.0))
            .shadow_lg()
            .child(widgets::modal_header(pal, self.t("lib_deleting"), close))
            .child(body);
        Some(widgets::modal_base(pal, &self.modal_focus, panel))
    }

    fn spawn_mb_search(&mut self, tracks: Vec<(String, String)>, cx: &mut Context<Self>) {
        let total = tracks.len();
        self.library.mb_modal = Some(MbModalState {
            fill_edit: false,
            tracks: tracks
                .iter()
                .map(|(path, title)| MbTrackResult {
                    path: path.clone(),
                    title: title.clone(),
                    current: library::read_editable(Path::new(path)).ok(),
                    candidates: Vec::new(),
                    error: None,
                    searched: false,
                })
                .collect(),
            selected: vec![None; total],
            pending: total,
            expanded: None,
        });
        let tx = self.events_tx.clone();
        let proxy = self.settings.proxy.clone();
        std::thread::spawn(move || {
            let http = crate::build_http_client(&proxy);
            for (index, (_, title)) in tracks.iter().enumerate() {
                if index > 0 {
                    // MusicBrainz 限速：1 请求/秒（留一点余量）。
                    std::thread::sleep(std::time::Duration::from_millis(1100));
                }
                let result =
                    library::lookup::search_recordings(&http, title).map_err(|e| e.to_string());
                let _ = tx.send(crate::UiEvent::LibraryMbTrack { index, result });
            }
            let _ = tx.send(crate::UiEvent::LibraryMbDone);
        });
        cx.notify();
    }

    fn open_mb_for_edit(&mut self, cx: &mut Context<Self>) {
        let Some(modal) = self.library.edit_modal.as_ref() else {
            return;
        };
        let title = modal
            .inputs
            .iter()
            .find(|(field, _)| *field == EditField::Title)
            .map(|(_, input)| input.read(cx).content())
            .unwrap_or_default();
        let path = modal.path.clone();
        let tracks = vec![(path, title)];
        self.spawn_mb_search(tracks, cx);
        if let Some(mb) = self.library.mb_modal.as_mut() {
            mb.fill_edit = true;
        }
        cx.notify();
    }

    fn open_mb_for_album(&mut self, detail: &AlbumDetail, cx: &mut Context<Self>) {
        let tracks: Vec<(String, String)> = detail
            .tracks
            .iter()
            .map(|t| (t.path.clone(), t.title.clone()))
            .collect();
        self.library.album_menu_open = false;
        self.spawn_mb_search(tracks, cx);
    }

    fn close_mb_modal(&mut self, cx: &mut Context<Self>) {
        self.library.mb_modal = None;
        cx.notify();
    }

    fn apply_mb_modal(&mut self, cx: &mut Context<Self>) {
        let Some(modal) = self.library.mb_modal.clone() else {
            return;
        };
        if modal.fill_edit {
            let Some(candidate) = modal
                .selected
                .first()
                .copied()
                .flatten()
                .and_then(|index| modal.tracks.first()?.candidates.get(index).cloned())
            else {
                self.toast_error(self.t("mb_error"), "no selection".to_owned());
                return;
            };
            if let Some(edit) = self.library.edit_modal.as_ref() {
                for (field, input) in &edit.inputs {
                    let value = match field {
                        EditField::Title => Some(candidate.title.clone()),
                        EditField::Artist => Some(candidate.artist.clone()),
                        EditField::AlbumArtist => Some(candidate.album_artist.clone()),
                        EditField::Album => Some(candidate.album.clone()),
                        EditField::Year => candidate.year.map(|y| y.to_string()),
                        EditField::TrackNo => candidate.track_no.map(|n| n.to_string()),
                        EditField::DiscNo => candidate.disc_no.map(|n| n.to_string()),
                        EditField::Genre => None,
                    };
                    if let Some(value) = value.filter(|v| !v.is_empty()) {
                        input.update(cx, |input, _| input.set_content(&value));
                    }
                }
            }
            self.library.mb_modal = None;
            cx.notify();
            return;
        }
        let mut jobs: Vec<(String, MbCandidate)> = Vec::new();
        for (index, track) in modal.tracks.iter().enumerate() {
            if !track.searched || track.error.is_some() {
                continue;
            }
            if let Some(candidate) = modal
                .selected
                .get(index)
                .copied()
                .flatten()
                .and_then(|ci| track.candidates.get(ci).cloned())
            {
                jobs.push((track.path.clone(), candidate));
            }
        }
        if jobs.is_empty() {
            self.toast_error(self.t("mb_error"), "no selection".to_owned());
            return;
        }
        self.library.mb_modal = None;
        let tx = self.events_tx.clone();
        std::thread::spawn(move || {
            let result = (|| -> Result<(), String> {
                let mut failures: Vec<String> = Vec::new();
                for (path, candidate) in &jobs {
                    let p = Path::new(path);
                    let apply = (|| -> Result<(), String> {
                        let mut tags = library::read_editable(p).map_err(|e| e.to_string())?;
                        if !candidate.title.trim().is_empty() {
                            tags.title = candidate.title.clone();
                        }
                        if !candidate.artist.trim().is_empty() {
                            tags.artist = candidate.artist.clone();
                        }
                        if !candidate.album_artist.trim().is_empty() {
                            tags.album_artist = candidate.album_artist.clone();
                        }
                        if !candidate.album.trim().is_empty() {
                            tags.album = candidate.album.clone();
                        }
                        if candidate.year.is_some() {
                            tags.year = candidate.year;
                        }
                        if candidate.track_no.is_some() {
                            tags.track_no = candidate.track_no;
                        }
                        if candidate.disc_no.is_some() {
                            tags.disc_no = candidate.disc_no;
                        }
                        library::write_track_tags(p, &tags).map_err(|e| e.to_string())
                    })();
                    if let Err(error) = apply {
                        failures.push(format!("{path}: {error}"));
                    }
                }
                if let Some(first) = failures.first() {
                    return Err(if failures.len() > 1 {
                        format!("{first} (+{})", failures.len() - 1)
                    } else {
                        first.clone()
                    });
                }
                rescan_roots()
            })();
            let _ = tx.send(crate::UiEvent::LibraryEditDone { result });
        });
        cx.notify();
    }

    pub fn render_mb_modal(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let pal = self.pal();
        let modal = self.library.mb_modal.clone()?;
        let has_selection = modal.selected.iter().any(|s| s.is_some());
        let mut body = div()
            .id("mb-body")
            .flex()
            .flex_col()
            .gap_2()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll();
        // 全局表头。
        body = body.child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .pb(px(6.0))
                .border_b_1()
                .border_color(rgb(pal.border))
                .text_size(px(12.0))
                .text_color(rgb(pal.muted))
                .child(div().w(px(220.0)).child(self.t("mb_col_title")))
                .child(div().w(px(150.0)).child(self.t("mb_col_artist")))
                .child(div().flex_1().child(self.t("mb_col_album")))
                .child(div().w(px(48.0)).child(self.t("mb_col_year"))),
        );
        for (track_index, track) in modal.tracks.iter().enumerate() {
            if !modal.fill_edit {
                body = body.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .pt(px(6.0))
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(track.title.clone()),
                );
            }
            if let Some(error) = &track.error {
                let retry = widgets::icon_button(
                    ("mb-retry", track_index as u32),
                    "arrow-path",
                    self.t("retry"),
                    pal,
                    false,
                    false,
                    cx,
                    move |this, _, cx| this.retry_mb_track(track_index, cx),
                );
                body = body.child(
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
                                .child(format!("{}: {error}", self.t("mb_error"))),
                        )
                        .child(retry),
                );
                continue;
            }
            if !track.searched {
                body = body.child(
                    div()
                        .text_sm()
                        .text_color(rgb(pal.muted))
                        .child(format!("{}…", self.t("mb_searching"))),
                );
                continue;
            }
            if track.candidates.is_empty() {
                body = body.child(
                    div()
                        .text_sm()
                        .text_color(rgb(pal.muted))
                        .child(self.t("mb_no_results")),
                );
                continue;
            }
            for (candidate_index, candidate) in track.candidates.iter().enumerate() {
                let selected = modal.selected[track_index] == Some(candidate_index);
                let expanded = modal.expanded == Some((track_index, candidate_index));
                // 箭头与展开面板共用同一进度：动画期间（含收起）面板仍需构建。
                let reveal = widgets::reveal_progress(
                    ("mb-reveal", (track_index * 100 + candidate_index) as u64),
                    expanded,
                    window,
                    cx,
                );
                let selectable = div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .flex_1()
                    .min_w_0()
                    .cursor_pointer()
                    .child(
                        div()
                            .w(px(220.0))
                            .min_w_0()
                            .truncate()
                            .child(candidate.title.clone()),
                    )
                    .child(
                        div()
                            .w(px(150.0))
                            .min_w_0()
                            .truncate()
                            .child(candidate.artist.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(candidate.album.clone()),
                    )
                    .child(
                        div()
                            .w(px(48.0))
                            .child(candidate.year.map(|y| y.to_string()).unwrap_or_default()),
                    );
                let toggle_btn = widgets::click(
                    div()
                        .id(("mb-toggle", track_index * 100 + candidate_index))
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(24.0))
                        .flex_shrink_0()
                        .rounded_md()
                        .cursor_pointer()
                        .hover(move |s| s.bg(rgb(pal.card_hover)))
                        .child(widgets::reveal_chevron_right(reveal, pal.muted, 13.0)),
                    cx,
                    move |this, _, cx| {
                        if let Some(modal) = this.library.mb_modal.as_mut() {
                            modal.expanded =
                                if modal.expanded == Some((track_index, candidate_index)) {
                                    None
                                } else {
                                    Some((track_index, candidate_index))
                                };
                        }
                        cx.notify();
                    },
                );
                let row = div()
                    .id(("mb-row", track_index * 100 + candidate_index))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px(px(8.0))
                    .py(px(6.0))
                    .rounded_md()
                    .text_sm()
                    // 选中态统一中性灰白（gpui kit 风格）：比 hover 稍亮的中性底 + 中性描边，不用 accent 蓝。
                    .bg(rgb(if selected { pal.card_hover } else { pal.card }))
                    .when(selected, |el| {
                        el.border_1().border_color(rgb(pal.control_border()))
                    })
                    .hover(move |s| s.bg(rgb(pal.card_hover)))
                    .child(widgets::click(selectable, cx, move |this, _, cx| {
                        if let Some(modal) = this.library.mb_modal.as_mut() {
                            if modal.selected[track_index] == Some(candidate_index) {
                                modal.selected[track_index] = None;
                            } else {
                                modal.selected[track_index] = Some(candidate_index);
                            }
                        }
                        cx.notify();
                    }))
                    .child(toggle_btn);
                body = body.child(row);
                if reveal > 0.0 {
                    let current = track.current.clone();
                    let diff_cell = |label: &'static str, value: String| -> Div {
                        div()
                            .flex()
                            .items_start()
                            .gap_2()
                            .text_sm()
                            .child(
                                div()
                                    .w(px(60.0))
                                    .flex_shrink_0()
                                    .text_color(rgb(pal.muted))
                                    .child(label),
                            )
                            .child(div().flex_1().min_w_0().whitespace_normal().child(value))
                    };
                    let current_col = {
                        let mut col = div().flex().flex_col().gap_1().flex_1().min_w_0();
                        if let Some(cur) = &current {
                            col = col
                                .child(diff_cell(self.t("mb_col_title"), cur.title.clone()))
                                .child(diff_cell(self.t("mb_col_artist"), cur.artist.clone()))
                                .child(diff_cell(
                                    self.t("lib_meta_album_artist"),
                                    cur.album_artist.clone(),
                                ))
                                .child(diff_cell(self.t("mb_col_album"), cur.album.clone()))
                                .child(diff_cell(
                                    self.t("mb_col_year"),
                                    cur.year.map(|y| y.to_string()).unwrap_or_default(),
                                ))
                                .child(diff_cell(self.t("lib_meta_genre"), cur.genre.clone()))
                                .child(diff_cell(
                                    self.t("lib_meta_track_no"),
                                    cur.track_no.map(|n| n.to_string()).unwrap_or_default(),
                                ))
                                .child(diff_cell(
                                    self.t("lib_meta_disc_no"),
                                    cur.disc_no.map(|n| n.to_string()).unwrap_or_default(),
                                ));
                        } else {
                            col = col.child(div().text_sm().text_color(rgb(pal.muted)).child("—"));
                        }
                        col
                    };
                    let candidate_col = div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .flex_1()
                        .min_w_0()
                        .child(diff_cell(self.t("mb_col_title"), candidate.title.clone()))
                        .child(diff_cell(self.t("mb_col_artist"), candidate.artist.clone()))
                        .child(diff_cell(
                            self.t("lib_meta_album_artist"),
                            candidate.album_artist.clone(),
                        ))
                        .child(diff_cell(self.t("mb_col_album"), candidate.album.clone()))
                        .child(diff_cell(
                            self.t("mb_col_year"),
                            candidate.year.map(|y| y.to_string()).unwrap_or_default(),
                        ))
                        .child(diff_cell(self.t("lib_meta_genre"), String::new()))
                        .child(diff_cell(
                            self.t("lib_meta_track_no"),
                            candidate
                                .track_no
                                .map(|n| n.to_string())
                                .unwrap_or_default(),
                        ))
                        .child(diff_cell(
                            self.t("lib_meta_disc_no"),
                            candidate.disc_no.map(|n| n.to_string()).unwrap_or_default(),
                        ));
                    body = body.child(widgets::reveal(
                        ("mb-reveal-panel", (track_index * 100 + candidate_index) as u64),
                        reveal,
                        div()
                            .flex()
                            .items_start()
                            .gap_4()
                            .px(px(12.0))
                            .py(px(12.0))
                            .mb(px(4.0))
                            .rounded_lg()
                            .border_1()
                            .border_color(rgb(pal.border))
                            .bg(rgb(pal.bg))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_2()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(rgb(pal.muted))
                                            .child(self.t("mb_current")),
                                    )
                                    .child(current_col),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_2()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(rgb(pal.muted))
                                            .child(self.t("mb_candidate")),
                                    )
                                    .child(candidate_col),
                            ),
                    ));
                }
            }
        }
        let apply_disabled = !has_selection;
        let apply = widgets::text_button(
            ("mb-apply", 0u32),
            Some("check"),
            self.t("loudness_apply"),
            pal,
            widgets::ButtonKind::Primary,
            apply_disabled,
            cx,
            |this, _, cx| this.apply_mb_modal(cx),
        );
        let cancel = widgets::text_button(
            ("mb-cancel", 0u32),
            None,
            self.t("cancel"),
            pal,
            widgets::ButtonKind::Secondary,
            false,
            cx,
            |this, _, cx| this.close_mb_modal(cx),
        );
        let body = widgets::modal_body(body).gap_2();
        let close = widgets::icon_button(
            "lib-mb-close",
            "x-mark",
            self.t("close"),
            pal,
            false,
            false,
            cx,
            |this, _, cx| {
                this.library.mb_modal = None;
                cx.notify();
            },
        );
        let title = div()
            .flex()
            .items_center()
            .gap_3()
            .child("MusicBrainz")
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(pal.muted))
                    .child(self.t("mb_hint")),
            );
        let panel = widgets::panel(pal)
            .flex()
            .flex_col()
            .w(px(880.0))
            .max_h(relative(0.86))
            .min_h_0()
            .shadow_lg()
            .child(widgets::modal_header(pal, title, close))
            .child(body)
            .child(widgets::modal_footer(pal, None, [cancel, apply]));
        Some(
            widgets::modal_base(pal, &self.modal_focus, panel).on_key_down(
                cx.listener(|this, event: &KeyDownEvent, _, cx| {
                    if event.keystroke.key == "escape" {
                        this.library.mb_modal = None;
                        cx.stop_propagation();
                        cx.notify();
                    }
                }),
            ),
        )
    }

    fn retry_mb_track(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(modal) = self.library.mb_modal.as_mut() else {
            return;
        };
        let Some(track) = modal.tracks.get_mut(index) else {
            return;
        };
        track.searched = false;
        track.error = None;
        track.candidates.clear();
        if let Some(selected) = modal.selected.get_mut(index) {
            *selected = None;
        }
        if modal.expanded.is_some_and(|(t, _)| t == index) {
            modal.expanded = None;
        }
        modal.pending = modal.pending.saturating_add(1);
        let title = track.title.clone();
        let tx = self.events_tx.clone();
        let proxy = self.settings.proxy.clone();
        std::thread::spawn(move || {
            // 与批量搜索共用同一限速节奏（MusicBrainz 1 req/s）。
            std::thread::sleep(std::time::Duration::from_millis(1100));
            let http = crate::build_http_client(&proxy);
            let result =
                library::lookup::search_recordings(&http, &title).map_err(|e| e.to_string());
            let _ = tx.send(crate::UiEvent::LibraryMbTrack { index, result });
        });
        cx.notify();
    }

    fn normalize_manual_order(&mut self) {
        let mut ordered: Vec<String> = Vec::new();
        for key in &self.library.manual_order {
            if self.library.albums.iter().any(|a| &a.key == key) && !ordered.contains(key) {
                ordered.push(key.clone());
            }
        }
        for album in &self.library.albums {
            if !ordered.contains(&album.key) {
                ordered.push(album.key.clone());
            }
        }
        self.library.manual_order = ordered;
    }

    fn save_manual_order(&self) {
        let path = Path::new(crate::settings::CONFIG_PATH);
        let mut cfg = LibraryConfig::load(path);
        cfg.album_order = self.library.manual_order.clone();
        let _ = cfg.save(path);
    }

    fn set_library_sort(&mut self, sort: LibrarySort, cx: &mut Context<Self>) {
        self.library.sort = sort;
        if sort == LibrarySort::Manual {
            self.normalize_manual_order();
            self.save_manual_order();
        }
        cx.notify();
    }

    fn move_album(&mut self, key: &str, delta: i32, cx: &mut Context<Self>) {
        self.normalize_manual_order();
        let Some(pos) = self.library.manual_order.iter().position(|k| k == key) else {
            return;
        };
        let target = pos as i32 + delta;
        if target < 0 || target as usize >= self.library.manual_order.len() {
            return;
        }
        self.library.manual_order.swap(pos, target as usize);
        self.save_manual_order();
        cx.notify();
    }

    pub fn view_library(
        &mut self,
        viewport_width: f32,
        viewport_height: f32,
        maximized: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let pal = self.pal();
        // 专辑详情占满整个内容区（从「资料库」标题所在高度到最下），右上角 X 返回。
        if self.library.selected_album.is_some() {
            if let Some(detail) = self.library.detail.clone() {
                return self.render_album_detail(&detail, viewport_height, window, cx);
            }
        }
        let mut page = widgets::page();

        // 工具栏：搜索 + 扫描状态在左，排序/重扫/添加目录图标右对齐。
        let query_text = self.library.query.read(cx).content();
        let track_mode = self.tab == crate::Tab::LibraryTracks;
        let (sort_icon, sort_label) = if track_mode {
            // 单曲模式：排序走表头点击，不显示独立排序按钮。
            ("bars-arrow-up", "")
        } else {
            match self.library.sort {
                LibrarySort::TitleAsc => ("bars-arrow-up", self.t("lib_sort_asc")),
                LibrarySort::TitleDesc => ("bars-arrow-down", self.t("lib_sort_desc")),
                LibrarySort::Manual => ("arrows-up-down", self.t("lib_sort_manual")),
            }
        };
        let scan_text = if self.library.scanning {
            let progress = self.library.progress.clone().unwrap_or_default();
            format!(
                "{} {}/{}",
                self.t("lib_scanning"),
                progress.processed + progress.skipped,
                progress.discovered
            )
        } else if self.library.loudness_scanning {
            self.t("loudness_scanning").to_owned()
        } else if !self.library.errors.is_empty() {
            format!("{}: {}", self.t("lib_errors"), self.library.errors.len())
        } else {
            String::new()
        };
        // 三个纯图标工具钮（无边框无底色）：输出设备 / 文件目录 / 刷新，固定最右。
        let device_button = {
            let bounds = std::rc::Rc::new(std::cell::Cell::new(gpui::Bounds::<gpui::Pixels>::default()));
            let capture = bounds.clone();
            let btn = div()
                .id("lib-device-dd")
                .relative()
                .flex()
                .items_center()
                .justify_center()
                .size(px(32.0))
                .rounded_md()
                .cursor_pointer()
                .hover(move |s| s.bg(rgb(pal.card_hover)))
                .child(crate::icons::icon("signal", pal.muted, 16.0))
                .child(
                    gpui::canvas(move |b, _, _| capture.set(b), |_, _, _, _| {})
                        .absolute()
                        .inset_0(),
                );
            widgets::click(
                widgets::attach_tooltip(btn, self.t("player_devices"), pal),
                cx,
                move |this, window, cx| {
                    // 设备列表未就绪时先扫描。
                    if this.player.endpoints.is_empty() && this.player.scanning.is_none() {
                        this.scan_player_endpoints();
                    }
                    // gpui-kit menu：打开时键盘高亮定位首项并接管焦点。
                    this.device_menu_open = true;
                    this.device_menu_bounds = Some(bounds.get());
                    this.menu_highlight = 0;
                    this.menu_focus.focus(window, cx);
                    cx.notify();
                },
            )
        };
        let roots_button = {
            let bounds = std::rc::Rc::new(std::cell::Cell::new(gpui::Bounds::<gpui::Pixels>::default()));
            let capture = bounds.clone();
            let btn = div()
                .id("lib-roots-dd")
                .relative()
                .flex()
                .items_center()
                .justify_center()
                .size(px(32.0))
                .rounded_md()
                .cursor_pointer()
                .hover(move |s| s.bg(rgb(pal.card_hover)))
                .child(crate::icons::icon("folder-open", pal.muted, 16.0))
                .child(
                    gpui::canvas(move |b, _, _| capture.set(b), |_, _, _, _| {})
                        .absolute()
                        .inset_0(),
                );
            widgets::click(
                widgets::attach_tooltip(btn, self.t("lib_roots"), pal),
                cx,
                move |this, window, cx| {
                    // gpui-kit menu：打开时键盘高亮定位首项并接管焦点。
                    this.library.roots_menu_open = true;
                    this.library.roots_menu_bounds = Some(bounds.get());
                    this.menu_highlight = 0;
                    this.menu_focus.focus(window, cx);
                    cx.notify();
                },
            )
        };
        let refresh_button = {
            let scanning = self.library.scanning;
            let btn = div()
                .id("lib-rescan")
                .flex()
                .items_center()
                .justify_center()
                .size(px(32.0))
                .rounded_md()
                .text_color(rgb(pal.muted))
                .child(crate::icons::icon("arrow-path", pal.muted, 16.0));
            if scanning {
                widgets::attach_tooltip(btn, self.t("lib_rescan"), pal)
            } else {
                let btn = btn.cursor_pointer().hover(move |s| s.bg(rgb(pal.card_hover)));
                widgets::click(
                    widgets::attach_tooltip(btn, self.t("lib_rescan"), pal),
                    cx,
                    |this, _, cx| this.library_start_scan(cx),
                )
            }
        };
        let mut toolbar = div()
            .flex()
            .items_center()
            .gap_2()
            .flex_shrink_0()
            .child(
                div()
                    .w(px(200.0))
                    .flex_shrink_0()
                    .child(self.library.query.clone()),
            );
        if !scan_text.is_empty() {
            let color = if self.library.scanning {
                pal.muted
            } else {
                pal.danger
            };
            toolbar = toolbar.child(div().text_sm().text_color(rgb(color)).child(scan_text));
        }
        toolbar = toolbar
            .pb(px(metrics::MD))
            .border_b_1()
            .border_color(rgb(pal.border))
            .child(div().flex_1())
            .when(!track_mode, |el| {
                // 排序：与设备/目录/刷新一致的无边框纯图标钮。
                let sort_bounds =
                    std::rc::Rc::new(std::cell::Cell::new(gpui::Bounds::<gpui::Pixels>::default()));
                let sort_capture = sort_bounds.clone();
                let sort_icon_button = div()
                    .id("lib-sort")
                    .relative()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(32.0))
                    .rounded_md()
                    .cursor_pointer()
                    .hover(move |s| s.bg(rgb(pal.card_hover)))
                    .child(crate::icons::icon(sort_icon, pal.muted, 16.0))
                    .child(
                        gpui::canvas(move |b, _, _| sort_capture.set(b), |_, _, _, _| {})
                            .absolute()
                            .inset_0(),
                    );
                let sort_bounds_for_open = sort_bounds.clone();
                el.child(widgets::click(
                    widgets::attach_tooltip(sort_icon_button, sort_label, pal),
                    cx,
                    move |this, window, cx| {
                        this.library.sort_menu_open = true;
                        this.library.sort_menu_bounds = Some(sort_bounds_for_open.get());
                        this.menu_highlight = 0;
                        this.menu_focus.focus(window, cx);
                        cx.notify();
                    },
                ))
            })
            .child(device_button)
            .child(roots_button)
            .child(refresh_button);
        page = page.child(toolbar);

        if let Some(error) = self.library.scan_error.clone() {
            page = page.child(div().text_sm().text_color(rgb(pal.danger)).child(error));
        } else if let Some(first) = self.library.errors.first().cloned() {
            let extra = self.library.errors.len().saturating_sub(1);
            let line = if extra > 0 {
                format!("{} (+{extra})", first.path)
            } else {
                first.path.clone()
            };
            page = page.child(div().text_sm().text_color(rgb(pal.danger)).child(line));
        }

        // 搜索：无关键词展示专辑墙；有关键词走库层元数据检索（专辑 + 曲目）。
        let needle = query_text.trim().to_lowercase();
        let search = if needle.is_empty() {
            None
        } else {
            open_library_db().and_then(|db| library::search(&db, query_text.trim()).ok())
        };
        let root_filtered = !self.library.selected_roots.is_empty();
        let mut albums: Vec<AlbumSummary> = if needle.is_empty() {
            self.library.albums.clone()
        } else if let Some(results) = &search {
            results.albums.clone()
        } else {
            self.library
                .albums
                .iter()
                .filter(|album| {
                    album.title.to_lowercase().contains(&needle)
                        || album.album_artist.to_lowercase().contains(&needle)
                })
                .cloned()
                .collect()
        };
        // 目录过滤（方案 A）：专辑按其曲目的根目录归属（unknown 汇聚专辑傴显示）。
        if root_filtered {
            let keys: std::collections::HashSet<String> = self
                .library
                .tracks
                .iter()
                .filter(|track| self.root_visible(&track.path))
                .map(|track| track.album_key.clone())
                .collect();
            albums.retain(|album| album.key == "unknown" || keys.contains(&album.key));
        }
        match self.library.sort {
            LibrarySort::TitleAsc => {}
            LibrarySort::TitleDesc => albums.reverse(),
            LibrarySort::Manual => {
                let order: HashMap<&str, usize> = self
                    .library
                    .manual_order
                    .iter()
                    .enumerate()
                    .map(|(index, key)| (key.as_str(), index))
                    .collect();
                albums.sort_by_key(|album| {
                    order.get(album.key.as_str()).copied().unwrap_or(usize::MAX)
                });
            }
        }
        let tracks = search
            .as_ref()
            .map(|results| results.tracks.clone())
            .unwrap_or_default();

        let card_width = Self::album_card_width(viewport_width, maximized);
        let mut album_list: Option<gpui::AnyElement> = None;
        let content = if track_mode {
            // 单曲视图：内容由 render_track_table 的 uniform_list 自带虚拟滚动，此处不装配专辑墙。
            div().into_any_element()
        } else if needle.is_empty() {
            if albums.is_empty() {
                widgets::empty(
                    pal,
                    "musical-note",
                    self.t("lib_empty_title"),
                    self.t("lib_empty_hint"),
                )
                .into_any_element()
            } else {
                // 专辑墙虚拟化：专辑墙非虚拟列表会把全库专辑卡片都建进 DOM，
                // 封面加载/重渲染全量放大（卡顿根源）；按列数分行走 gpui::list，
                // 只渲染可视行，行高由 list 实测。
                let cols = Self::album_columns(viewport_width, maximized);
                self.library.albums_view = Arc::from(albums.as_slice());
                self.library.album_cols = cols;
                self.library.album_card_w = card_width;
                // 最后一项是统计行：跟内容一起滚动，滚到墙底才可见（与原设计一致）。
                let rows = albums.len().div_ceil(cols) + 1;
                if self.library.album_list_state.item_count() != rows {
                    self.library.album_list_state.reset(rows);
                }
                let state = self.library.album_list_state.clone();
                let entity = cx.entity();
                let list = gpui::list(state, move |row: usize, _, cx: &mut gpui::App| {
                    entity.update(cx, |this, cx| this.render_album_row(row, cx))
                })
                .flex_1()
                .min_h_0()
                .w_full()
                .into_any_element();
                album_list = Some(list);
                div().into_any_element()
            }
        } else if albums.is_empty() && tracks.is_empty() {
            let (title, hint) = if self.library.albums.is_empty() {
                (self.t("lib_empty_title"), self.t("lib_empty_hint"))
            } else {
                (self.t("lib_no_match"), self.t("lib_no_match_hint"))
            };
            widgets::empty(pal, "musical-note", title, hint).into_any_element()
        } else {
            let mut results_stack = div().flex().flex_col().gap_6();
            if !albums.is_empty() {
                let label = self.t("lib_search_albums");
                let mut grid = div().flex().flex_wrap().gap_4().content_start();
                for (index, album) in albums.into_iter().enumerate() {
                    grid = grid.child(self.render_album_card(index, album, card_width, cx));
                }
                results_stack = results_stack.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(pal.muted))
                                .child(label),
                        )
                        .child(grid),
                );
            }
            if !tracks.is_empty() {
                let label = self.t("lib_search_tracks");
                let unknown_label = self.t("lib_album_unknown").to_owned();
                let mut list = div().flex().flex_col().text_sm();
                for track in tracks {
                    let track_id = track.id;
                    let album_key = if self
                        .library
                        .albums
                        .iter()
                        .any(|album| album.key == track.album_key)
                    {
                        track.album_key.clone()
                    } else {
                        "unknown".to_owned()
                    };
                    let artist = if track.artist.trim().is_empty() {
                        "—".to_owned()
                    } else {
                        track.artist.clone()
                    };
                    let album = if track.album.trim().is_empty() {
                        unknown_label.clone()
                    } else {
                        track.album.clone()
                    };
                    let row = widgets::click(
                        div()
                            .id(("lib-search-track", track_id as u64))
                            .flex()
                            .items_center()
                            .gap_3()
                            .px(px(8.0))
                            .py(px(6.0))
                            .border_b_1()
                            .border_color(rgb(pal.border))
                            .cursor_pointer()
                            .hover(move |s| s.bg(rgb(pal.card_hover)))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(track.title.clone()),
                            )
                            .child(
                                div()
                                    .max_w(px(180.0))
                                    .truncate()
                                    .text_color(rgb(pal.muted))
                                    .child(artist),
                            )
                            .child(
                                div()
                                    .max_w(px(180.0))
                                    .truncate()
                                    .text_color(rgb(pal.muted))
                                    .child(album),
                            )
                            .child(
                                div()
                                    .w(px(56.0))
                                    .flex_shrink_0()
                                    .flex()
                                    .justify_end()
                                    .text_color(rgb(pal.muted))
                                    .child(fmt_duration(track.duration_ms.unwrap_or(0))),
                            ),
                        cx,
                        move |this, _, cx| {
                            this.library_open_album(&album_key, cx);
                            this.library.expanded_track = Some(track_id);
                            cx.notify();
                        },
                    );
                    list = list.child(row);
                }
                results_stack = results_stack.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(pal.muted))
                                .child(label),
                        )
                        .child(list),
                );
            }
            results_stack.into_any_element()
        };
        if track_mode {
            // 单曲视图：表格自带 uniform_list 虚拟滚动，不经通用滚动容器。
            return page
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .child(self.render_track_table(&query_text, cx)),
                );
        }
        // 统计行跟随专辑墙内容滚动：专辑多到一页放不下时需滚到底才可见。
        let stats = div()
            .flex()
            .justify_center()
            .text_sm()
            .text_color(rgb(pal.muted))
            .child(format!(
                "{} {} · {} {} · {}",
                self.library.stats.albums,
                self.t("lib_album_unit"),
                self.library.stats.tracks,
                self.t("lib_track_unit"),
                fmt_total_duration(self.library.stats.duration_ms)
            ));
        if let Some(list) = album_list {
            // 专辑墙虚拟化：列表自带滚动，不经通用滚动容器；统计行是列表最后一项。
            // wrapper 必须 overflow_hidden：list 内容高度超过可视区时会被裁剪，
            // 否则会溢出盖住下方内容（list 内部滚动仍正常）。
            return page.child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(list),
            );
        }
        page.child(
            widgets::scroll("library-scroll")
                .child(div().flex().flex_col().gap_4().child(content).child(stats)),
        )
    }

    /// 单曲视图排序切换（持久化 track_sort，独立于专辑排序；None=默认顺序）。
    pub fn set_track_sort(&mut self, sort: Option<TrackSort>, cx: &mut Context<Self>) {
        self.library.track_sort = sort;
        self.settings.track_sort = match sort {
            None => "default",
            Some(TrackSort::TitleAsc) => "title_asc",
            Some(TrackSort::TitleDesc) => "title_desc",
            Some(TrackSort::AlbumAsc) => "album_asc",
            Some(TrackSort::AlbumDesc) => "album_desc",
        }
        .into();
        if let Err(error) = self
            .settings
            .save(std::path::Path::new(crate::settings::CONFIG_PATH))
        {
            self.toast_error(self.t("save_failed"), error.to_string());
        }
        self.library_reload(cx);
        cx.notify();
    }

    /// 单曲视图：foobar2000 风行式表格——无背景 + 底部分割线，表头点击排序，
    /// `gpui::list` 变高虚拟滚动（行高 32px，展开面板撑高所在行）。
    fn render_track_table(&mut self, query: &str, cx: &mut Context<Self>) -> gpui::Div {
        let pal = self.pal();
        let needle = query.trim().to_lowercase();
        let rows: Vec<TrackRow> = self
            .library
            .tracks
            .iter()
            .filter(|track| {
                needle.is_empty()
                    || track.title.to_lowercase().contains(&needle)
                    || track.artist.to_lowercase().contains(&needle)
                    || track.album.to_lowercase().contains(&needle)
            })
            // 目录过滤（方案 A）：勾选根目录时只显示其内容。
            .filter(|track| self.root_visible(&track.path))
            .cloned()
            .collect();
        let playback: std::sync::Arc<[(reprise_runtime::player::QueueTrack, crate::view_player::PlayerTrackInfo)]> =
            rows.iter()
                .map(|track| {
                    let cover = self.library_cover(track.cover_path.as_deref(), cx);
                    (
                        reprise_runtime::player::QueueTrack {
                            path: track.path.clone().into(),
                            title: track.title.clone(),
                        },
                        crate::view_player::PlayerTrackInfo {
                            subtitle: if track.artist.is_empty() {
                                track.album.clone()
                            } else {
                                track.artist.clone()
                            },
                            cover,
                            cover_path: track.cover_path.clone(),
                        },
                    )
                })
                .collect();
        self.library.tracks_view = Arc::from(rows);
        self.library.tracks_playback = playback;
        let count = self.library.tracks_view.len();
        if self.library.track_list_state.item_count() != count {
            self.library.track_list_state.reset(count);
        }

        // 批量选择工具行（复用专辑详情的形态）。
        let selected_count = self.library.selected_tracks.len();
        let all_ids: Vec<i64> = self
            .library
            .tracks_view
            .iter()
            .map(|track| track.id)
            .collect();
        let all_selected = count > 0
            && all_ids.iter().all(|id| self.library.selected_tracks.contains(id));
        let batch_toolbar = if self.library.batch_selecting {
            let mut toolbar = div()
                .flex()
                .items_center()
                .gap_2()
                .flex_shrink_0()
                .child(widgets::checkbox(
                    ("lib-track-select-all", 0u32),
                    all_selected,
                    pal,
                    cx,
                    move |this, _, cx| {
                        if all_selected {
                            for id in &all_ids {
                                this.library.selected_tracks.remove(id);
                            }
                        } else {
                            for id in &all_ids {
                                this.library.selected_tracks.insert(*id);
                            }
                        }
                        cx.notify();
                    },
                ))
                .child(
                    div()
                        .text_sm()
                        .text_color(rgb(pal.muted))
                        .child(self.t("lib_select_all")),
                )
                .child(div().flex_1())
                .child(widgets::text_button(
                    ("lib-track-batch-cancel", 0u32),
                    None,
                    self.t("cancel"),
                    pal,
                    widgets::ButtonKind::Secondary,
                    false,
                    cx,
                    |this, _, cx| {
                        this.library.batch_selecting = false;
                        this.library.selected_tracks.clear();
                        cx.notify();
                    },
                ));
            if selected_count > 0 {
                toolbar = toolbar.child(widgets::text_button(
                    ("lib-track-batch-edit", 0u32),
                    Some("pencil-square"),
                    format!("{} ({selected_count})", self.t("lib_batch_edit")),
                    pal,
                    widgets::ButtonKind::Primary,
                    false,
                    cx,
                    |this, _, cx| this.open_batch_edit(cx),
                ));
            }
            Some(toolbar)
        } else {
            None
        };

        // DataTable 排序指示器：排序列标旁 12px 箭头（未排序不显示；简约纯箭头）。
        let (title_arrow, album_arrow) = match self.library.track_sort {
            Some(TrackSort::TitleAsc) => (Some("arrow-up"), None),
            Some(TrackSort::TitleDesc) => (Some("arrow-down"), None),
            Some(TrackSort::AlbumAsc) => (None, Some("arrow-up")),
            Some(TrackSort::AlbumDesc) => (None, Some("arrow-down")),
            None => (None, None),
        };
        let sort_head = |label: &'static str,
                         width: Option<f32>,
                         arrow: Option<&'static str>|
         -> gpui::Div {
            let mut cell = div()
                .flex()
                .items_center()
                .gap(px(2.0))
                .text_xs()
                .text_color(rgb(pal.fg))
                .font_weight(gpui::FontWeight::MEDIUM)
                .child(label)
                .when_some(arrow, |el, name| {
                    // 排序指示箭头用 muted 灰白：是状态提示而非可点交互，不用 accent 蓝。
                    el.child(crate::icons::icon(name, pal.muted, 12.0))
                });
            if let Some(width) = width {
                cell = cell.w(px(width)).flex_shrink_0();
            } else {
                cell = cell.flex_1().min_w_0();
            }
            cell
        };
        let title_head = sort_head(self.t("lib_meta_title"), None, title_arrow);
        let album_head = sort_head(self.t("lib_meta_album"), Some(200.0), album_arrow);
        let header = |label: &'static str, width: Option<f32>, sort_key: bool| -> gpui::Div {
            let mut cell = div()
                .text_xs()
                .text_color(rgb(if sort_key { pal.fg } else { pal.muted }))
                .font_weight(gpui::FontWeight::MEDIUM)
                .child(label);
            if let Some(width) = width {
                cell = cell.w(px(width)).flex_shrink_0();
            } else {
                cell = cell.flex_1().min_w_0();
            }
            cell
        };
        let header_row = div()
            .flex()
            .items_center()
            .gap_3()
            .px(px(8.0))
            .h(px(30.0))
            .border_b_1()
            .border_color(rgb(pal.border))
            // 批量模式下列首多出勾选框，表头同步占位保持各列垂直对齐。
            .when(self.library.batch_selecting, |el| {
                el.child(div().w(px(18.0)).flex_shrink_0())
            })
            .child(header(self.t("lib_col_no"), Some(40.0), false))
            .child(widgets::click(title_head, cx, |this, _, cx| {
                // DataTable 排序规范：未排序 → 降序 → 升序 → 取消（默认顺序）循环。
                let next = match this.library.track_sort {
                    None => Some(TrackSort::TitleDesc),
                    Some(TrackSort::TitleDesc) => Some(TrackSort::TitleAsc),
                    _ => None,
                };
                this.set_track_sort(next, cx);
            }))
            .child(header(self.t("lib_meta_artist"), Some(160.0), false))
            .child(widgets::click(album_head, cx, |this, _, cx| {
                // 同 DataTable 排序规范：未排序 → 降序 → 升序 → 取消，按专辑列独立循环。
                let next = match this.library.track_sort {
                    None => Some(TrackSort::AlbumDesc),
                    Some(TrackSort::AlbumDesc) => Some(TrackSort::AlbumAsc),
                    _ => None,
                };
                this.set_track_sort(next, cx);
            }))
            .child(header(self.t("lib_meta_format"), Some(56.0), false))
            .child(header(self.t("lib_meta_duration"), Some(56.0), false))
            .child(
                div()
                    .w(px(24.0))
                    .flex_shrink_0()
                    .flex()
                    .justify_center()
                    .child({
                        let icon_name = if self.library.batch_selecting {
                            "x-mark"
                        } else {
                            "pencil-square"
                        };
                        let btn = div()
                            .id(("lib-track-batch-toggle", 0u32))
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(24.0))
                            .rounded_md()
                            .cursor_pointer()
                            .hover(move |s| s.bg(rgb(pal.card_hover)))
                            .child(crate::icons::icon(icon_name, pal.muted, 14.0));
                        widgets::click(
                            widgets::attach_tooltip(btn, self.t("lib_batch_edit"), pal),
                            cx,
                            |this, _, cx| {
                                this.library.batch_selecting = !this.library.batch_selecting;
                                if !this.library.batch_selecting {
                                    this.library.selected_tracks.clear();
                                }
                                cx.notify();
                            },
                        )
                    }),
            );

        let state = self.library.track_list_state.clone();
        let entity = cx.entity();
        let list = gpui::list(state, move |index: usize, window: &mut gpui::Window, cx: &mut gpui::App| {
            entity.update(cx, |this, cx| this.render_track_row(index, window, cx))
        })
        .flex_1()
        .min_h_0()
        .w_full();

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .w_full()
            .children(batch_toolbar)
            .child(header_row)
            .when(count == 0, |el| {
                el.child(widgets::empty(
                    pal,
                    "musical-note",
                    self.t("lib_empty_title"),
                    self.t("lib_empty_hint"),
                ))
            })
            .when(count > 0, |el| el.child(list))
    }

    /// 单曲表格行 + 展开面板（gpui::list 渲染项，经 entity.update 回到视图上下文）。
    fn render_track_row(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let pal = self.pal();
        let Some(track) = self.library.tracks_view.get(index).cloned() else {
            return div().h(px(32.0)).into_any_element();
        };
        let expanded = self.library.expanded_track == Some(track.id);
        // 行箭头与展开面板共用同一进度；动画期间（含收起）面板仍需构建。
        let reveal =
            widgets::reveal_progress(("lib-track-reveal", track.id as u64), expanded, window, cx);
        let track_id = track.id;
        let selected = self.library.selected_tracks.contains(&track_id);
        let batch_selecting = self.library.batch_selecting;
        let check = batch_selecting.then(|| {
            widgets::checkbox(
                ("lib-track-check", track_id as u64),
                selected,
                pal,
                cx,
                move |this, _, cx| {
                    if !this.library.selected_tracks.remove(&track_id) {
                        this.library.selected_tracks.insert(track_id);
                    }
                    cx.notify();
                },
            )
        });

        let playback = std::sync::Arc::clone(&self.library.tracks_playback);
        let menu_track = playback
            .get(index)
            .map(|(queue, _)| queue.clone())
            .unwrap_or(reprise_runtime::player::QueueTrack {
                path: track.path.clone().into(),
                title: track.title.clone(),
            });
        let menu_info = playback
            .get(index)
            .map(|(_, info)| info.clone())
            .unwrap_or(crate::view_player::PlayerTrackInfo {
                subtitle: track.artist.clone(),
                cover: None,
                cover_path: track.cover_path.clone(),
            });
        let menu_path = track.path.clone();

        let mut row = div()
            .id(("lib-track-row", track_id as u64))
            .flex()
            .w_full()
            .items_center()
            .gap_3()
            .px(px(8.0))
            .h(px(32.0))
            .text_sm()
            .border_b_1()
            .border_color(rgb(pal.border))
            .cursor_pointer()
            .hover(move |s| s.bg(rgb(pal.card_hover)))
            .when(batch_selecting && selected, |el| el.bg(rgb(pal.card)))
            .when_some(check, |el, check| el.child(check))
            .child(
                div()
                    .w(px(40.0))
                    .flex_shrink_0()
                    .text_color(rgb(pal.muted))
                    .child(
                        track
                            .track_no
                            .map(|n| format!("{n:02}"))
                            .unwrap_or_else(|| "—".to_owned()),
                    ),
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
                    .w(px(160.0))
                    .flex_shrink_0()
                    .min_w_0()
                    .truncate()
                    .text_color(rgb(pal.muted))
                    .child(track.artist.clone()),
            )
            .child(
                div()
                    .w(px(200.0))
                    .flex_shrink_0()
                    .min_w_0()
                    .truncate()
                    .text_color(rgb(pal.muted))
                    .child(track.album.clone()),
            )
            .child(
                div()
                    .w(px(56.0))
                    .flex_shrink_0()
                    .text_size(px(11.0))
                    .text_color(rgb(pal.muted))
                    .child(track.format.to_uppercase()),
            )
            .child(
                div()
                    .w(px(56.0))
                    .flex_shrink_0()
                    .text_color(rgb(pal.muted))
                    .child(fmt_duration(track.duration_ms.unwrap_or(0))),
            )
            .child(widgets::click(
                div()
                    .id(("lib-track-toggle", track_id as u64))
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(24.0))
                    .rounded_md()
                    .hover(move |s| s.bg(rgb(pal.card_hover)))
                    .child(widgets::reveal_chevron(reveal, pal.muted, 14.0)),
                cx,
                move |this, _, cx| this.toggle_track_expand(track_id, cx),
            ));

        // 批量模式单击 = 勾选；普通模式双击 = 播放（队列 = 过滤后全量曲目）。
        if batch_selecting {
            row = row.on_click(cx.listener(move |this, _: &gpui::ClickEvent, _, cx| {
                if !this.library.selected_tracks.remove(&track_id) {
                    this.library.selected_tracks.insert(track_id);
                }
                cx.notify();
            }));
        } else {
            let queue = std::sync::Arc::clone(&self.library.tracks_playback);
            row = row.on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                if event.click_count() >= 2 {
                    this.play_library_track(&queue, index, cx);
                }
            }));
        }
        row = row.on_mouse_down(
            gpui::MouseButton::Right,
            cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                this.library.track_menu = Some(TrackContextMenu {
                    position: event.position,
                    path: menu_path.clone(),
                    track: menu_track.clone(),
                    info: menu_info.clone(),
                });
                cx.stop_propagation();
                cx.notify();
            }),
        );

        let mut item = div().flex().flex_col().w_full().child(row);
        if reveal > 0.0 {
            let panel =
                self.render_track_expand(&track, track.cover_path.as_deref(), cx);
            item = item.child(widgets::reveal(
                ("lib-track-reveal-panel", track_id as u64),
                reveal,
                panel,
            ));
        }
        item.into_any_element()
    }

    fn render_album_card(
        &mut self,
        index: usize,
        album: AlbumSummary,
        card_width: f32,
        cx: &mut Context<Self>,
    ) -> Div {
        let pal = self.pal();
        let scale = card_width / 168.0;
        let title = if album.title.trim().is_empty() {
            self.t("lib_album_unknown").to_owned()
        } else {
            album.title.clone()
        };
        let cover = match self.library_cover(album.cover_path.as_deref(), cx) {
            Some(image) => img(image)
                .size(px(card_width))
                .rounded_lg()
                .object_fit(ObjectFit::Cover)
                .into_any_element(),
            None => widgets::cover(pal, "musical-note", card_width).into_any_element(),
        };
        let key = album.key.clone();
        let meta = if album.album_artist.trim().is_empty() {
            format!("{} {}", album.track_count, self.t("lib_track_unit"))
        } else {
            format!(
                "{} · {} {}",
                album.album_artist,
                album.track_count,
                self.t("lib_track_unit")
            )
        };
        let manual = self.library.sort == LibrarySort::Manual;
        let mut card = div()
            .id(("lib-album", index))
            .relative()
            .flex()
            .flex_col()
            .gap(px(8.0 * scale))
            .w(px(card_width))
            .cursor_pointer()
            .child(cover)
            .child(
                div()
                    .text_size(px(14.0 * scale))
                    .font_weight(FontWeight::SEMIBOLD)
                    .truncate()
                    .child(title),
            )
            .child(
                div()
                    .text_size(px(12.0 * scale))
                    .text_color(rgb(pal.muted))
                    .truncate()
                    .child(meta),
            );
        if manual {
            let key_left = album.key.clone();
            let key_right = album.key.clone();
            let left = widgets::click(
                div()
                    .id(("lib-move-left", index))
                    .size(px(24.0 * scale))
                    .rounded_full()
                    .border_1()
                    .border_color(rgb(pal.border))
                    .bg(rgb(pal.card))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(rgb(pal.card_hover)))
                    .child(crate::icons::icon("chevron-left", pal.fg, 13.0 * scale)),
                cx,
                move |this, _, cx| this.move_album(&key_left, -1, cx),
            );
            let right = widgets::click(
                div()
                    .id(("lib-move-right", index))
                    .size(px(24.0 * scale))
                    .rounded_full()
                    .border_1()
                    .border_color(rgb(pal.border))
                    .bg(rgb(pal.card))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(rgb(pal.card_hover)))
                    .child(crate::icons::icon("chevron-right", pal.fg, 13.0 * scale)),
                cx,
                move |this, _, cx| this.move_album(&key_right, 1, cx),
            );
            card = card.child(
                div()
                    .absolute()
                    .top(px(4.0))
                    .right(px(4.0))
                    .flex()
                    .gap_1()
                    .child(left)
                    .child(right),
            );
        }
        let key_for_menu = album.key.clone();
        div()
            .child(widgets::click(card, cx, move |this, _, cx| {
                this.library_open_album(&key, cx);
            }))
            .on_mouse_down(
                gpui::MouseButton::Right,
                cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                    this.library.album_wall_menu = Some((event.position, key_for_menu.clone()));
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
    }

    fn start_cover_pick(&mut self, target: CoverTarget, cx: &mut Context<Self>) {
        let tx = self.events_tx.clone();
        std::thread::spawn(move || {
            let picked = rfd::FileDialog::new()
                .add_filter("Image", &["jpg", "jpeg", "png", "webp", "bmp", "gif"])
                .pick_file();
            let Some(picked) = picked else {
                return;
            };
            let result = (|| -> Result<(), String> {
                let bytes =
                    std::fs::read(&picked).map_err(|e| format!("{}: {e}", picked.display()))?;
                match target {
                    CoverTarget::Track { path } => {
                        library::write_track_cover(Path::new(&path), &bytes)
                            .map_err(|e| e.to_string())?;
                    }
                    CoverTarget::Album { paths } => {
                        let failures = library::write_album_cover(&paths, &bytes)
                            .map_err(|e| e.to_string())?;
                        if let Some((path, error)) = failures.first() {
                            return Err(format!("{path}: {error}"));
                        }
                    }
                }
                rescan_roots()
            })();
            let _ = tx.send(crate::UiEvent::LibraryEditDone { result });
        });
        cx.notify();
    }

    fn render_editable_cover(
        &mut self,
        id: gpui::ElementId,
        tag: u64,
        key: String,
        image: Option<Arc<Image>>,
        size: f32,
        large: bool,
        target: CoverTarget,
        cx: &mut Context<Self>,
    ) -> Div {
        let pal = self.pal();
        let hovered = self.library.hovered_cover.as_deref() == Some(key.as_str());
        let inner = match image {
            Some(image) => {
                let img_el = img(image).size(px(size)).object_fit(ObjectFit::Cover);
                let img_el = if large {
                    img_el.rounded_xl()
                } else {
                    img_el.rounded_lg()
                };
                img_el.into_any_element()
            }
            None => {
                let cover = widgets::cover(pal, "musical-note", size);
                if large {
                    cover.rounded_xl().into_any_element()
                } else {
                    cover.into_any_element()
                }
            }
        };
        let key_for_hover = key.clone();
        let mut el = div()
            .id(("lib-cover-wrap", tag))
            .relative()
            .size(px(size))
            .flex_shrink_0()
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                if *hovered {
                    this.library.hovered_cover = Some(key_for_hover.clone());
                } else if this.library.hovered_cover.as_deref() == Some(key_for_hover.as_str()) {
                    this.library.hovered_cover = None;
                }
                cx.notify();
            }))
            .child(inner);
        if hovered {
            let overlay = div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(rgba(pal.overlay))
                .when(large, |el| el.rounded_xl())
                .when(!large, |el| el.rounded_lg())
                .child(widgets::icon_button(
                    id,
                    "pencil-square",
                    self.t("lib_edit_cover"),
                    pal,
                    false,
                    false,
                    cx,
                    move |this, _, cx| this.start_cover_pick(target.clone(), cx),
                ));
            el = el.child(overlay);
        }
        div().child(el)
    }

    pub(crate) fn library_close_album(&mut self) {
        if self.library.selected_album.take().is_some() {
            self.library.detail = None;
            self.library.expanded_track = None;
            self.library.album_menu_open = false;
            self.library.batch_selecting = false;
            self.library.selected_tracks.clear();
            self.library.track_menu = None;
        }
    }

    fn render_album_detail(
        &mut self,
        detail: &AlbumDetail,
        viewport_height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let pal = self.pal();
        let album = &detail.album;
        // 仅上半部分（封面与专辑信息）随分辨率等比缩放，下方歌曲列表保持原尺寸。
        let ui = (viewport_height / 1080.0).clamp(1.0, 3.0);
        let title = if album.title.trim().is_empty() {
            self.t("lib_album_unknown").to_owned()
        } else {
            album.title.clone()
        };
        let album_cover_image = self.library_cover(album.cover_path.as_deref(), cx);
        let cover = self.render_editable_cover(
            ("lib-cover-edit-album", 0u32).into(),
            0,
            format!("album:{}", album.key),
            album_cover_image.clone(),
            200.0 * ui,
            true,
            CoverTarget::Album {
                paths: detail.tracks.iter().map(|t| t.path.clone()).collect(),
            },
            cx,
        );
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
        let genres: Vec<String> = {
            let mut seen: Vec<String> = Vec::new();
            for track in &detail.tracks {
                let genre = track.genre.trim();
                if !genre.is_empty() && !seen.iter().any(|g| g == genre) {
                    seen.push(genre.to_owned());
                }
            }
            seen
        };
        let dash = |value: &str| {
            if value.trim().is_empty() {
                "—".to_owned()
            } else {
                value.trim().to_owned()
            }
        };
        let album_meta = div()
            .flex()
            .flex_wrap()
            .gap_x(px(16.0 * ui))
            .gap_y(px(4.0 * ui))
            .child(meta_cell(
                pal,
                self.t("lib_meta_album"),
                dash(&album.title),
                ui,
            ))
            .child(meta_cell(
                pal,
                self.t("lib_meta_album_artist"),
                dash(&album.album_artist),
                ui,
            ))
            .child(meta_cell(
                pal,
                self.t("lib_meta_year"),
                album
                    .year
                    .map(|y| y.to_string())
                    .unwrap_or_else(|| "—".to_owned()),
                ui,
            ))
            .child(meta_cell(
                pal,
                self.t("lib_meta_genre"),
                if genres.is_empty() {
                    "—".to_owned()
                } else {
                    genres.join(" / ")
                },
                ui,
            ));

        let close = widgets::icon_button(
            ("lib-close", 0u32),
            "x-mark",
            self.t("lib_back"),
            pal,
            false,
            false,
            cx,
            |this, _, cx| {
                this.library_close_album();
                cx.notify();
            },
        );
        let more = widgets::icon_button(
            ("lib-more", 0u32),
            "ellipsis-horizontal",
            self.t("lib_menu"),
            pal,
            false,
            false,
            cx,
            |this, window, cx| {
                if this.library.album_menu_open {
                    this.close_app_menu(window, cx);
                } else {
                    // gpui-kit menu：打开时键盘高亮定位首项并接管焦点。
                    this.library.album_menu_open = true;
                    this.menu_highlight = 0;
                    this.menu_focus.focus(window, cx);
                    cx.notify();
                }
            },
        );
        let actions = div().flex().items_center().gap_2().child(more).child(close);
        let menu = if self.library.album_menu_open {
            let location_path = detail.tracks.first().map(|t| t.path.clone());
            let mb_detail = detail.clone();
            let loudness_detail = detail.clone();
            let delete_detail = detail.clone();
            // gpui-kit menu 最佳实践：最常用的操作靠前；危险项（删除）红字并置于分隔线之后。
            let entries = vec![
                MenuEntry {
                    id: "lib-menu-open",
                    icon_name: "folder-open",
                    label: self.t("lib_open_location").to_owned(),
                    checked: false,
                    keep_open: false,
                    on_remove: None,
                    danger: false,
                    sep_before: false,
                    action: std::rc::Rc::new(move |_this, _, cx| {
                        if let Some(path) = &location_path {
                            Self::open_location(path);
                        }
                        cx.notify();
                    }),
                },
                MenuEntry {
                    id: "lib-menu-mb",
                    icon_name: "magnifying-glass",
                    label: self.t("mb_search").to_owned(),
                    checked: false,
                    keep_open: false,
                    on_remove: None,
                    danger: false,
                    sep_before: false,
                    action: std::rc::Rc::new(move |this, _, cx| {
                        this.open_mb_for_album(&mb_detail, cx);
                    }),
                },
                MenuEntry {
                    id: "lib-menu-loudness",
                    icon_name: "signal",
                    label: self.t("loudness_scan").to_owned(),
                    checked: false,
                    keep_open: false,
                    on_remove: None,
                    danger: false,
                    sep_before: false,
                    action: std::rc::Rc::new(move |this, _, cx| {
                        this.open_loudness_scan(&loudness_detail, cx);
                    }),
                },
                MenuEntry {
                    id: "lib-menu-batch",
                    icon_name: "pencil-square",
                    label: self.t("lib_batch_edit").to_owned(),
                    checked: false,
                    keep_open: false,
                    on_remove: None,
                    danger: false,
                    sep_before: false,
                    action: std::rc::Rc::new(move |this, _, cx| {
                        this.library.batch_selecting = true;
                        this.library.selected_tracks.clear();
                        cx.notify();
                    }),
                },
                MenuEntry {
                    id: "lib-menu-delete",
                    icon_name: "trash",
                    label: self.t("lib_delete").to_owned(),
                    danger: true,
                    sep_before: true,
                    checked: false,
                    keep_open: false,
                    on_remove: None,
                    action: std::rc::Rc::new(move |this, window, cx| {
                        this.show_delete_album_dialog(&delete_detail, window, cx);
                    }),
                },
            ];
            let panel = self.render_menu_panel(entries, pal, cx);
            // 菜单打开时全屏遮罩：点击任意按钮关闭（gpui-kit menu 点击外部关闭语义）。
            Some(
                div()
                    .absolute()
                    .inset_0()
                    .occlude()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| this.close_app_menu(window, cx)),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|this, _, window, cx| this.close_app_menu(window, cx)),
                    )
                    .child(
                        div()
                            .absolute()
                            .top(px(68.0))
                            .right(px(24.0))
                            .child(widgets::swallow(panel)),
                    ),
            )
        } else {
            None
        };
        let header = div()
            .flex()
            .items_start()
            .gap(px(16.0 * ui))
            .flex_shrink_0()
            .child(cover)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0 * ui))
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_size(px(24.0 * ui))
                            .font_weight(FontWeight::BOLD)
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(px(14.0 * ui))
                            .text_color(rgb(pal.muted))
                            .child(meta_line),
                    )
                    .child(album_meta),
            )
            .child(actions);

        let all_ids: Vec<i64> = detail.tracks.iter().map(|t| t.id).collect();
        let selected_count = all_ids
            .iter()
            .filter(|id| self.library.selected_tracks.contains(id))
            .count();
        let all_selected = !all_ids.is_empty() && selected_count == all_ids.len();
        let toolbar = if self.library.batch_selecting {
            let select_all = widgets::checkbox(
                ("lib-select-all", 0u32),
                all_selected,
                pal,
                cx,
                move |this, _, cx| {
                    if all_selected {
                        for id in &all_ids {
                            this.library.selected_tracks.remove(id);
                        }
                    } else {
                        for id in &all_ids {
                            this.library.selected_tracks.insert(*id);
                        }
                    }
                    cx.notify();
                },
            );
            let select_all_label = self.t("lib_select_all");
            let mut toolbar = div()
                .flex()
                .items_center()
                .gap_2()
                .flex_shrink_0()
                .child(select_all)
                .child(
                    div()
                        .text_sm()
                        .text_color(rgb(pal.muted))
                        .child(select_all_label),
                )
                .child(div().flex_1())
                .child(widgets::text_button(
                    ("lib-batch-cancel", 0u32),
                    None,
                    self.t("cancel"),
                    pal,
                    widgets::ButtonKind::Secondary,
                    false,
                    cx,
                    |this, _, cx| {
                        this.library.batch_selecting = false;
                        this.library.selected_tracks.clear();
                        cx.notify();
                    },
                ));
            if selected_count > 0 {
                toolbar = toolbar.child(widgets::text_button(
                    ("lib-batch-edit", 0u32),
                    Some("pencil-square"),
                    format!("{} ({selected_count})", self.t("lib_batch_edit")),
                    pal,
                    widgets::ButtonKind::Primary,
                    false,
                    cx,
                    |this, _, cx| this.open_batch_edit(cx),
                ));
            }
            Some(toolbar)
        } else {
            None
        };

        let mut rows = div().flex().flex_col().text_sm();
        let playback_tracks: std::sync::Arc<[_]> = detail
            .tracks
            .iter()
            .map(|track| {
                (
                    reprise_runtime::player::QueueTrack {
                        path: track.path.clone().into(),
                        title: track.title.clone(),
                    },
                    crate::view_player::PlayerTrackInfo {
                        subtitle: match (track.artist.is_empty(), track.album.is_empty()) {
                            (false, false) => format!("{} — {}", track.artist, track.album),
                            (false, true) => track.artist.clone(),
                            _ => track.album.clone(),
                        },
                        cover: album_cover_image.clone(),
                        cover_path: track
                            .cover_path
                            .clone()
                            .or_else(|| album.cover_path.clone()),
                    },
                )
            })
            .collect();
        for (index, track) in detail.tracks.iter().enumerate() {
            let number = track
                .track_no
                .map(|n| format!("{n:02}"))
                .unwrap_or_else(|| "—".to_owned());
            let expanded = self.library.expanded_track == Some(track.id);
            let track_id = track.id;
            // 行箭头与展开面板共用同一进度：动画期间（含收起）面板仍需构建。
            let reveal = widgets::reveal_progress(
                ("lib-track-reveal", track_id as u64),
                expanded,
                window,
                cx,
            );
            let selected = self.library.selected_tracks.contains(&track_id);
            let check = self.library.batch_selecting.then(|| {
                widgets::checkbox(
                    ("lib-track-check", track_id as u64),
                    selected,
                    pal,
                    cx,
                    move |this, _, cx| {
                        if !this.library.selected_tracks.remove(&track_id) {
                            this.library.selected_tracks.insert(track_id);
                        }
                        cx.notify();
                    },
                )
            });
            let toggle = widgets::click(
                div()
                    .id(("lib-track-toggle", track_id as u64))
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(24.0))
                    .flex_shrink_0()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(move |s| s.bg(rgb(pal.card_hover)))
                    .child(widgets::reveal_chevron(reveal, pal.muted, 14.0)),
                cx,
                move |this, _, cx| this.toggle_track_expand(track_id, cx),
            );
            #[allow(unused_mut)]
            let mut row = div()
                .id(("lib-track", track_id as u64))
                .flex()
                .items_center()
                .gap_3()
                .px(px(8.0))
                .py(px(6.0))
                .border_b_1()
                .border_color(rgb(pal.border))
                .when(expanded, |el| el.bg(rgb(pal.card_hover)))
                .when_some(check, |el, check| el.child(check))
                .child(
                    div()
                        .w(px(26.0))
                        .flex_shrink_0()
                        .text_color(rgb(pal.muted))
                        .child(number),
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
                )
                .child(toggle);
            let queue = playback_tracks.clone();
            row = row.on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                if event.click_count() >= 2 {
                    this.play_library_track(&queue, index, cx);
                }
            }));
            let menu_track = playback_tracks[index].0.clone();
            let menu_info = playback_tracks[index].1.clone();
            let menu_path = track.path.clone();
            row = row.on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.library.album_menu_open = false;
                    this.library.track_menu = Some(TrackContextMenu {
                        position: event.position,
                        path: menu_path.clone(),
                        track: menu_track.clone(),
                        info: menu_info.clone(),
                    });
                    // gpui-kit menu：打开时键盘高亮定位首项并接管焦点。
                    this.menu_highlight = 0;
                    this.menu_focus.focus(window, cx);
                    cx.stop_propagation();
                    cx.notify();
                }),
            );
            rows = rows.child(row);
            if reveal > 0.0 {
                let panel = self.render_track_expand(track, album.cover_path.as_deref(), cx);
                rows = rows.child(widgets::reveal(
                    ("lib-track-reveal-panel", track_id as u64),
                    reveal,
                    panel,
                ));
            }
        }

        div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(
                widgets::page()
                    .w_full()
                    .pt(px(metrics::XXL))
                    .child(header)
                    .when_some(toolbar, |el, toolbar| el.child(toolbar))
                    .child(widgets::scroll("library-detail-scroll").child(rows)),
            )
            .when_some(menu, |el, menu| el.child(menu))
    }

    /// 关闭任一弹出菜单并归还焦点。
    pub(crate) fn close_app_menu(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        self.library.album_menu_open = false;
        self.library.track_menu = None;
        self.library.album_wall_menu = None;
        self.library.roots_menu_open = false;
        self.library.sort_menu_open = false;
        self.log_filter_menu_open = false;
        self.device_menu_open = false;
        if self.modal.is_some() {
            self.modal_focus.focus(window, cx);
        } else {
            window.blur(cx);
        }
        cx.notify();
    }

    /// gpui-kit menu 规范的弹出面板：Up/Down/Home/End 移动键盘高亮，Enter/Space
    /// 激活，Esc/Tab 关闭；悬停与键盘高亮同行；危险项红字置于分隔线之后。
    pub(crate) fn render_menu_panel(
        &self,
        items: Vec<MenuEntry>,
        pal: crate::theme::Palette,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let count = items.len();
        let highlight = self.menu_highlight.min(count.saturating_sub(1));
        let items = std::rc::Rc::new(items);
        let mut children: Vec<gpui::AnyElement> = Vec::new();
        for (index, item) in items.iter().enumerate() {
            if item.sep_before {
                children.push(
                    div()
                        .h(px(1.0))
                        .mx(px(5.0))
                        .my(px(3.0))
                        .bg(rgb(pal.border))
                        .into_any_element(),
                );
            }
            children.push(
                menu_item_row(item, index, index == highlight, pal, cx).into_any_element(),
            );
        }
        let key_items = items.clone();
        widgets::panel(pal)
            .flex()
            .flex_col()
            .p(px(4.0))
            .min_w(px(190.0))
            .track_focus(&self.menu_focus)
            .on_key_down(cx.listener(move |this, event: &gpui::KeyDownEvent, window, cx| {
                let count = key_items.len();
                match event.keystroke.key.as_str() {
                    "escape" | "tab" => this.close_app_menu(window, cx),
                    "up" => {
                        if this.menu_highlight > 0 {
                            this.menu_highlight -= 1;
                            cx.notify();
                        }
                    }
                    "down" => {
                        if this.menu_highlight + 1 < count {
                            this.menu_highlight += 1;
                            cx.notify();
                        }
                    }
                    "home" => {
                        this.menu_highlight = 0;
                        cx.notify();
                    }
                    "end" => {
                        this.menu_highlight = count - 1;
                        cx.notify();
                    }
                    "enter" | "space" => {
                        let action =
                            key_items[this.menu_highlight.min(count - 1)].action.clone();
                        action(this, window, cx);
                        this.close_app_menu(window, cx);
                    }
                    _ => {}
                }
                if matches!(
                    event.keystroke.key.as_str(),
                    "escape" | "tab" | "up" | "down" | "home" | "end" | "enter" | "space"
                ) {
                    cx.stop_propagation();
                }
            }))
            .children(children)
    }

    pub fn render_track_menu(&mut self, cx: &mut Context<Self>) -> Option<Div> {
        let menu = self.library.track_menu.clone()?;
        let pal = self.pal();
        let next_track = menu.track.clone();
        let next_info = menu.info.clone();
        let last_track = menu.track;
        let last_info = menu.info;
        let path = menu.path;
        let entries = vec![
            MenuEntry {
                id: "lib-track-menu-next",
                icon_name: "player-next",
                label: self.t("player_play_next").to_owned(),
                checked: false,
                keep_open: false,
                on_remove: None,
                danger: false,
                sep_before: false,
                action: std::rc::Rc::new(move |this, _, cx| {
                    this.play_next_library_track(next_track.clone(), next_info.clone(), cx);
                }),
            },
            MenuEntry {
                id: "lib-track-menu-last",
                icon_name: "queue-list",
                label: self.t("player_play_last").to_owned(),
                checked: false,
                keep_open: false,
                on_remove: None,
                danger: false,
                sep_before: false,
                action: std::rc::Rc::new(move |this, _, cx| {
                    this.enqueue_library_track(last_track.clone(), last_info.clone(), cx);
                }),
            },
            MenuEntry {
                id: "lib-track-menu-open",
                icon_name: "folder-open",
                label: self.t("lib_open_location").to_owned(),
                checked: false,
                keep_open: false,
                on_remove: None,
                danger: false,
                sep_before: false,
                action: std::rc::Rc::new(move |_this, _, cx| {
                    Self::open_location(&path);
                    cx.notify();
                }),
            },
        ];
        let panel = self.render_menu_panel(entries, pal, cx);
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| this.close_app_menu(window, cx)),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, _, window, cx| this.close_app_menu(window, cx)),
                )
                .child(
                    anchored()
                        .position(menu.position)
                        .child(widgets::swallow(panel)),
                ),
        )
    }

    /// 专辑墙卡片右键菜单：与专辑详情页菜单同款（少了「批量编辑」——需要先进入详情页）。
    pub fn render_album_wall_menu(&mut self, cx: &mut Context<Self>) -> Option<Div> {
        let (position, key) = self.library.album_wall_menu.clone()?;
        let pal = self.pal();
        let db = open_library_db()?;
        let detail = library::album_detail(&db, &key).ok().flatten()?;
        let location_path = detail.tracks.first().map(|t| t.path.clone());
        let mb_detail = detail.clone();
        let loudness_detail = detail.clone();
        let delete_detail = detail.clone();
        let entries = vec![
            MenuEntry {
                id: "lib-wall-menu-open",
                icon_name: "folder-open",
                label: self.t("lib_open_location").to_owned(),
                checked: false,
                keep_open: false,
                on_remove: None,
                danger: false,
                sep_before: false,
                action: std::rc::Rc::new(move |this, _, cx| {
                    this.library.album_wall_menu = None;
                    if let Some(path) = &location_path {
                        Self::open_location(path);
                    }
                    cx.notify();
                }),
            },
            MenuEntry {
                id: "lib-wall-menu-mb",
                icon_name: "magnifying-glass",
                label: self.t("mb_search").to_owned(),
                checked: false,
                keep_open: false,
                on_remove: None,
                danger: false,
                sep_before: false,
                action: std::rc::Rc::new(move |this, _, cx| {
                    this.library.album_wall_menu = None;
                    this.open_mb_for_album(&mb_detail, cx);
                }),
            },
            MenuEntry {
                id: "lib-wall-menu-loudness",
                icon_name: "signal",
                label: self.t("loudness_scan").to_owned(),
                checked: false,
                keep_open: false,
                on_remove: None,
                danger: false,
                sep_before: false,
                action: std::rc::Rc::new(move |this, _, cx| {
                    this.library.album_wall_menu = None;
                    this.open_loudness_scan(&loudness_detail, cx);
                }),
            },
            MenuEntry {
                id: "lib-wall-menu-delete",
                icon_name: "trash",
                label: self.t("lib_delete").to_owned(),
                danger: true,
                sep_before: true,
                checked: false,
                keep_open: false,
                on_remove: None,
                action: std::rc::Rc::new(move |this, window, cx| {
                    this.library.album_wall_menu = None;
                    this.show_delete_album_dialog(&delete_detail, window, cx);
                }),
            },
        ];
        let panel = self.render_menu_panel(entries, pal, cx);
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| this.close_app_menu(window, cx)),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, _, window, cx| this.close_app_menu(window, cx)),
                )
                .child(
                    anchored()
                        .position(position)
                        .child(widgets::swallow(panel)),
                ),
        )
    }

    fn toggle_track_expand(&mut self, track_id: i64, cx: &mut Context<Self>) {
        self.library.expanded_track = if self.library.expanded_track == Some(track_id) {
            None
        } else {
            Some(track_id)
        };
        cx.notify();
    }

    fn render_track_expand(
        &mut self,
        track: &library::TrackRow,
        album_cover: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Div {
        let pal = self.pal();
        let cover_path = track.cover_path.as_deref().or(album_cover);
        let cover_image = self.library_cover(cover_path, cx);
        let cover = self.render_editable_cover(
            ("lib-cover-edit-track", track.id as u64).into(),
            track.id as u64,
            format!("track:{}", track.id),
            cover_image,
            96.0,
            false,
            CoverTarget::Track {
                path: track.path.clone(),
            },
            cx,
        );
        let mut cells: Vec<Div> = Vec::new();
        let mut push = |label: &'static str, value: String| {
            cells.push(
                div()
                    .flex()
                    .items_start()
                    .gap_2()
                    .w(px(220.0))
                    .flex_shrink_0()
                    .text_sm()
                    .child(
                        div()
                            .w(px(64.0))
                            .flex_shrink_0()
                            .text_color(rgb(pal.muted))
                            .child(label),
                    )
                    .child(div().flex_1().min_w_0().whitespace_normal().child(value)),
            );
        };
        push(self.t("lib_meta_title"), track.title.clone());
        push(self.t("lib_meta_artist"), track.artist.clone());
        if !track.album_artist.trim().is_empty() {
            push(self.t("lib_meta_album_artist"), track.album_artist.clone());
        }
        push(self.t("lib_meta_album"), track.album.clone());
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
        push(self.t("lib_meta_track"), track_pos);
        if let Some(year) = track.year {
            push(self.t("lib_meta_year"), year.to_string());
        }
        if !track.genre.trim().is_empty() {
            push(self.t("lib_meta_genre"), track.genre.clone());
        }
        push(self.t("lib_meta_format"), track.format.to_uppercase());
        if let Some(rate) = track.sample_rate {
            push(self.t("lib_meta_sample_rate"), fmt_sample_rate(rate));
        }
        if let Some(bits) = track.bits_per_sample {
            push(self.t("lib_meta_bits"), format!("{bits} bit"));
        }
        if let Some(bitrate) = track.bitrate {
            push(self.t("lib_meta_bitrate"), format!("{bitrate} kbps"));
        }
        push(
            self.t("lib_meta_duration"),
            fmt_duration(track.duration_ms.unwrap_or(0)),
        );
        push(self.t("lib_meta_size"), fmt_size(track.file_size));

        let mut meta = div()
            .flex()
            .flex_wrap()
            .gap_x_4()
            .gap_y_1()
            .flex_1()
            .min_w_0();
        for cell in cells {
            meta = meta.child(cell);
        }

        let track_edit = track.clone();
        let edit = widgets::icon_button(
            ("lib-edit-track", track.id as u64),
            "pencil-square",
            self.t("lib_edit"),
            pal,
            false,
            false,
            cx,
            move |this, _, cx| this.open_track_edit(&track_edit, cx),
        );
        div()
            .w_full()
            .flex()
            .items_start()
            .gap_4()
            .p(px(16.0))
            .mb(px(4.0))
            .rounded_lg()
            .border_1()
            .border_color(rgb(pal.border))
            .bg(rgb(pal.card))
            .child(cover)
            .child(meta)
            .child(edit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cover_thumb_path_is_stable_and_unique_per_path() {
        let a = RepriseApp::library_cover_thumb_path("D:/music/album1/cover.jpg");
        let b = RepriseApp::library_cover_thumb_path("D:/music/album2/cover.jpg");
        assert_ne!(a, b);
        assert_eq!(a, RepriseApp::library_cover_thumb_path("D:/music/album1/cover.jpg"));
        assert!(a.extension().is_some_and(|e| e == "jpg"));
    }

    #[test]
    fn album_card_width_uses_five_or_eight_columns_by_window_state() {
        let cols = |card: f32, viewport: f32| {
            let content = viewport - 232.0 - 48.0;
            ((content + 16.0) / (card + 16.0)).floor() as usize
        };
        // 默认窗口：5 列，保持 168px 下限
        let normal = RepriseApp::album_card_width(1280.0, false);
        assert!(normal >= 168.0);
        assert_eq!(cols(normal, 1280.0), 5);
        // 最大化：8 列，封面随窗口尺寸变大
        let full = RepriseApp::album_card_width(1920.0, true);
        assert!(full > normal);
        assert_eq!(cols(full, 1920.0), 8);
        let wide = RepriseApp::album_card_width(3840.0, true);
        assert!(wide > full);
        assert_eq!(cols(wide, 3840.0), 8);
    }
}

