//! reprised 桌面应用（GPUI 薄壳）。
//!
//! 构建前置（实测见 TODO.md 阶段 8「gpui 工具链探针」；一次性配置 `scripts/setup-env.ps1`）：
//! - `GPUI_FXC_PATH` 指向 Windows SDK 的 `fxc.exe`；
//! - PATH 里有 WinLibs mingw64 的 `windres`/`gcc`（embed-resource 编译窗口 manifest 用）；
//! - 工具链由根 `rust-toolchain.toml` 钉为 windows-gnu；日常入口 `build.bat`（release→dist→启动）。
//!
//! 模块划分：本文件只有外壳（tab/状态/worker 事件泵）；五个视图在 view_*.rs，
//! 均为 `impl RepriseApp` 块，保持「GUI 薄壳、业务在 runtime」。

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod branding;
mod feedback;
mod i18n;
mod icons;
mod search_input;
mod settings;
mod theme;
mod view_account;
mod view_devices;
mod view_download;
mod view_library;
mod view_logs;
#[cfg(windows)]
mod view_player;
mod view_queue;
mod view_settings;
mod view_update;
mod widgets;

pub use theme::Palette;

/// 持久化会话目录（相对 cwd，与 CLI 一致）。
pub const STATE_DIR: &str = "state";

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::{
    App, Bounds, Context, Entity, Focusable, IntoElement, ParentElement, Render, Styled,
    TitlebarOptions, Window, WindowBounds, WindowControlArea, WindowOptions, div, prelude::*, px,
    relative, rgb, size,
};
use gpui_platform::application;
use i18n::Lang;
use search_input::TextInput;
use settings::{CONFIG_PATH, Settings};

use reprise_net::{HttpAll, HttpGet, UreqClient};
use reprise_runtime::orchestrate::{
    self, AppleJob, DownloadJob, NeteaseJob, NeteaseOptions, ProgressEvent, ProgressFn, QobuzJob,
    QobuzOptions, QobuzTarget,
};
use reprise_runtime::run::RunOptions;
use reprise_runtime::runtime::{CreateOptions, Runtime};
use reprise_runtime::sources::Source;
use reprise_runtime::sources::naming::NamingTemplates;
use reprise_runtime::sources::netease::client::QrState;
use reprise_runtime::sources::netease::link::ResourceKind;
use reprise_runtime::sources::netease::session::Session;
use reprise_runtime::sources::netease::{ClientOptions, NeteaseClient, ResolveSource};
use reprise_runtime::sources::qobuz::{QobuzClient, QobuzSession};
use reprise_runtime::sources::search::{self, SearchHit, SearchOptions, SourceResult};
#[cfg(windows)]
use reprise_runtime::player::{OutputMode, SampleKind, SourceFormat};

/// 左侧导航叶子页面。侧栏按 `NAV` 分组渲染（下载为可展开父项，参考 gpui-kit Sidebar）。
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    LibraryAlbums,
    LibraryTracks,
    DownloadSearch,
    DownloadTasks,
    DownloadSources,
    Logs,
    Settings,
}

impl Tab {
    /// 导航项文案。
    pub fn label(self) -> &'static str {
        match self {
            Tab::LibraryAlbums => "lib_view_albums",
            Tab::LibraryTracks => "lib_view_tracks",
            Tab::DownloadSearch => "tab_download_search",
            Tab::DownloadTasks => "tab_download_tasks",
            Tab::DownloadSources => "tab_download_sources",
            Tab::Logs => "tab_logs",
            Tab::Settings => "tab_settings",
        }
    }
}

/// 侧栏导航定义：父项可展开，子项为叶子页。
pub enum NavNode {
    Leaf {
        tab: Tab,
        icon: &'static str,
    },
    Parent {
        icon: &'static str,
        children: &'static [Tab],
    },
}

pub const NAV: &[NavNode] = &[
    NavNode::Parent {
        icon: "musical-note",
        children: &[Tab::LibraryAlbums, Tab::LibraryTracks],
    },
    NavNode::Parent {
        icon: "arrow-down-tray",
        children: &[Tab::DownloadSearch, Tab::DownloadTasks, Tab::DownloadSources],
    },
    NavNode::Leaf {
        tab: Tab::Logs,
        icon: "document-text",
    },
    NavNode::Leaf {
        tab: Tab::Settings,
        icon: "cog-6-tooth",
    },
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SearchFilter {
    All,
    Tracks,
    Albums,
    Artists,
}

/// 队列任务的可重建参数（Apple / Qobuz / 网易云）。
#[derive(Clone)]
pub enum JobParams {
    Apple {
        url: String,
        quality: String,
        quality_priority: Option<String>,
        out_dir: String,
        embed_cover: bool,
        fetch_lyrics: bool,
        concurrency: u32,
    },
    Qobuz {
        target: QobuzTarget,
        quality: String,
        out_dir: String,
        embed_cover: bool,
        write_lyrics: bool,
        concurrency: u32,
    },
    Netease {
        target: String,
        bare_id_kind: ResourceKind,
        quality_priority: Option<String>,
        out_dir: String,
        embed_cover: bool,
        write_lyrics: bool,
        concurrency: u32,
        resolve_source: ResolveSource,
    },
}

impl JobParams {
    pub fn out_dir(&self) -> &str {
        match self {
            JobParams::Apple { out_dir, .. }
            | JobParams::Qobuz { out_dir, .. }
            | JobParams::Netease { out_dir, .. } => out_dir,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ItemStatus {
    Running,
    Done,
    Failed,
}

#[derive(Default)]
pub struct TrackProgress {
    label: String,
    done: u64,
    total: u64,
    speed: f64,
    sample: Option<(u64, Instant)>,
    byte_sample: Option<(u64, Instant)>,
    result: Option<bool>,
}

pub struct QueueItem {
    pub params: JobParams,
    pub label: String,
    pub source: Source,
    pub status: ItemStatus,
    pub bytes_done: u64,
    pub bytes_total: u64,
    /// 最近一次字节采样（算速度用）。
    pub sample: Option<(u64, Instant)>,
    pub byte_sample: Option<(u64, Instant)>,
    pub speed_bps: f64,
    pub error: Option<String>,
    pub out_paths: Vec<String>,
    pub cover_url: Option<String>,
    pub expanded: bool,
    pub album: bool,
    pub track_total: usize,
    pub tracks: BTreeMap<usize, TrackProgress>,
    pub last_activity: Instant,
}

/// 下载模态：源锁定的 hit + 临时质量链 + 并发选择；专辑模态还带曲目勾选。
#[derive(Clone)]
pub struct ModalState {
    pub hit: SearchHit,
    pub chain: Vec<String>,
    pub concurrency: u8,
    /// 专辑在其它源的候选（同组 hits），供模态内切换来源。
    pub providers: Vec<SearchHit>,
    /// 专辑曲目（加载完成后 Some）。
    pub tracks: Option<Vec<SearchHit>>,
    pub tracks_loading: bool,
    pub tracks_error: Option<String>,
    /// 与 `tracks` 等长的勾选状态（默认全选）。
    pub selected: Vec<bool>,
    /// 歌手模态：该歌手的专辑列表。
    pub albums: Option<Vec<SearchHit>>,
    pub albums_loading: bool,
    pub albums_error: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum QrStatus {
    Waiting,
    Scanned,
    Confirmed,
    Expired,
    None,
}

pub struct QrSession {
    pub key: String,
    pub width: usize,
    /// 行主序布尔矩阵（true=黑模块）。
    pub cells: Vec<bool>,
    pub status: QrStatus,
}

/// 账户页消息类别（文案本地化，不落英文硬编码）。
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AcctMsgKind {
    LoggedIn,
    LoginFail,
    LoginCancelled,
    TestOk,
    TestFail,
    QrLoggedIn,
}

#[derive(Clone)]
pub struct AcctMsg {
    pub kind: AcctMsgKind,
    pub detail: Option<String>,
}

pub struct AccountState {
    pub expanded: [bool; 3],
    pub apple_email: Entity<TextInput>,
    pub apple_pwd: Entity<TextInput>,
    pub apple_2fa: Entity<TextInput>,
    /// 2FA 回调槽：login 回调轮询此处等用户填码。
    pub otp_slot: Arc<Mutex<Option<String>>>,
    pub otp_cancel: Arc<std::sync::atomic::AtomicBool>,
    pub apple_otp_open: bool,
    pub apple_otp_error: bool,
    pub apple_otp_focus: bool,
    pub qobuz_email: Entity<TextInput>,
    pub qobuz_pwd: Entity<TextInput>,
    pub qr: Option<QrSession>,
    /// 每源状态（登录/测试连接结果）。
    pub status: [Option<AcctMsg>; 3],
    pub busy: [bool; 3],
}

/// worker 线程 → UI 的事件。
pub enum UiEvent {
    SearchDone {
        generation: u64,
        results: Vec<SourceResult>,
    },
    AlbumTracksLoaded {
        generation: u64,
        tracks: Result<Vec<SearchHit>, String>,
    },
    ArtistAlbumsLoaded {
        generation: u64,
        albums: Result<Vec<SearchHit>, String>,
    },
    CoverLoaded {
        url: String,
        bytes: Option<Vec<u8>>,
    },
    /// 资料库封面缩略图后台生成完成（ok=false 表示原图不可解码）
    LibraryThumbReady { path: String, ok: bool },
    #[cfg(windows)]
    /// 全屏背景素材后台生成完成。
    FsCoverVisualReady {
        key: String,
        visual: Option<Arc<view_player::FullscreenCoverVisual>>,
    },
    Progress {
        idx: usize,
        event: ProgressEvent,
    },
    Done {
        idx: usize,
        files: Vec<String>,
        errors: Vec<String>,
        skipped: usize,
    },
    /// 账户操作结果（idx = 源序号 0 Apple / 1 Qobuz / 2 网易云）。
    AcctMsg {
        idx: usize,
        kind: AcctMsgKind,
        detail: Option<String>,
    },
    /// 网易云 QR 状态轮询更新。
    QrStatus {
        generation: u64,
        status: QrStatus,
    },
    /// 网易云 QR 初始化（key + 模块矩阵）。
    QrInit {
        generation: u64,
        key: String,
        width: usize,
        cells: Vec<bool>,
    },
    /// 原生目录选择器结果（None=取消）。
    OutDirPicked(Option<String>),
    /// 资料库扫描进度。
    LibraryScanProgress(reprise_runtime::library::ScanProgress),
    /// 资料库扫描完成。
    LibraryScanDone {
        result: Result<reprise_runtime::library::ScanReport, String>,
    },
    /// 资料库根目录文件变化（监听去抖后触发增量刷新）。
    LibraryFsChanged,
    /// 资料库添加根目录选择结果（None=取消）。
    LibraryRootPicked(Option<String>),
    /// 资料库元数据编辑/删除完成（后台写回+增量重扫）。
    LibraryEditDone {
        result: Result<(), String>,
    },
    /// 资料库删除进度（已删/总数）。
    LibraryDeleteProgress {
        done: usize,
        total: usize,
    },
    /// 资料库响度扫描进度（当前曲目 index/total 与曲名）。
    LibraryLoudnessProgress {
        index: usize,
        total: usize,
        title: String,
    },
    /// 资料库响度扫描完成。
    LibraryLoudnessDone {
        album_key: String,
        tracks: Vec<(String, String)>,
        result: Result<reprise_runtime::library::AlbumLoudness, String>,
    },
    /// MusicBrainz 单曲搜索完成。
    LibraryMbTrack {
        index: usize,
        result: Result<Vec<reprise_runtime::library::MbCandidate>, String>,
    },
    /// MusicBrainz 批量搜索全部完成。
    LibraryMbDone,
    AppleOtpRequired,
    AppleReauthDone,
    DeviceSlotsLoaded(Result<view_devices::AppleDeviceSlots, String>),
    DeviceUnbound {
        target: String,
        error: Option<String>,
        report: Option<Result<view_devices::AppleDeviceSlots, String>>,
    },
    UpdateChecked {
        result: Result<reprise_runtime::update::UpdateInfo, String>,
        manual: bool,
    },
    /// 更新包下载进度：（已下载字节，预期总字节）。
    UpdateProgress {
        done: u64,
        total: Option<u64>,
    },
    UpdateApplied(Result<(), String>),
}

/// 全局状态（阶段 7）。
pub struct RepriseApp {
    pub tab: Tab,
    /// 侧栏可展开父组状态（资料库/下载），会话态。
    pub nav_library_open: bool,
    pub nav_download_open: bool,
    appearance: gpui::WindowAppearance,
    modal_focus: gpui::FocusHandle,
    dropdown_focus: gpui::FocusHandle,
    /// 弹出菜单（专辑「更多」/单曲右键）的键盘导航焦点与高亮行（gpui-kit menu 规范）。
    menu_focus: gpui::FocusHandle,
    menu_highlight: usize,
    /// 药丸开关（switch）的键盘焦点（共享，多停靠点 Tab 遍历未做）。
    pub(crate) switch_focus: gpui::FocusHandle,
    dialog_focus: gpui::FocusHandle,
    pub toasts: feedback::ToastCenter,
    pub dialog: Option<feedback::DialogState>,
    pub dialog_copied: bool,
    pub input: Entity<TextInput>,
    /// [Apple, Qobuz, 网易云] 搜索源开关。
    pub sources: [bool; 3],
    pub filter: SearchFilter,
    pub searching: bool,
    /// 每次搜索自增；只接收与当前代号一致的结果（防慢响应覆盖新搜索）。
    pub search_gen: u64,
    pub results: Vec<SourceResult>,
    pub queue: Vec<QueueItem>,
    pub events_rx: Receiver<UiEvent>,
    pub events_tx: Sender<UiEvent>,
    pub logs_rx: Receiver<reprise_net::log::LogRecord>,
    pub settings: Settings,
    /// 最近一次点击「复制错误」的按钮 key（用于按钮显示「已复制」反馈）。
    pub copied_error: Option<String>,
    /// 原生目录选择器打开中（保持动画帧以轮询结果）。
    pub picking_dir: bool,
    /// 自定义主题色选择卡展开态与 SV/色相条的元素 bounds（鼠标坐标换算用）。
    pub accent_sv_bounds: std::rc::Rc<std::cell::RefCell<Option<gpui::Bounds<gpui::Pixels>>>>,
    pub accent_hue_bounds: std::rc::Rc<std::cell::RefCell<Option<gpui::Bounds<gpui::Pixels>>>>,
    /// 设置页字符串字段的编辑实体（内容变更即写盘生效）。
    pub edit_out: Entity<TextInput>,
    pub edit_proxy: Entity<TextInput>,
    /// 日志缓冲（ring，最多 500 行）。
    pub logs: Vec<reprise_net::log::LogRecord>,
    pub log_query: Entity<TextInput>,
    pub log_filter: view_logs::LogFilter,
    /// 日志级别筛选菜单展开态与锚点 bounds（与目录菜单同模式）。
    pub log_filter_menu_open: bool,
    pub log_filter_menu_bounds: Option<gpui::Bounds<gpui::Pixels>>,
    /// 资料库页输出设备菜单展开态与锚点 bounds。
    pub device_menu_open: bool,
    pub device_menu_bounds: Option<gpui::Bounds<gpui::Pixels>>,
    pub log_scroll: gpui::ScrollHandle,
    pub modal: Option<ModalState>,
    /// 专辑曲目加载代号；只接收当前代号的结果。
    pub album_gen: u64,
    pub cover_tx: Sender<String>,
    pub cover_cache: HashMap<String, Arc<gpui::Image>>,
    pub cover_cache_order: Vec<String>,
    pub cover_pending: HashSet<String>,
    pub cover_failed: HashSet<String>,
    pub acct: AccountState,
    pub devices: view_devices::DeviceAdminState,
    pub update: view_update::UpdateState,
    /// QR 初始化/轮询代号（重进账户页或重新生成时自增，丢弃旧线程事件）。
    pub qr_gen: u64,
    pub qr_polling: bool,
    /// 打开的下拉（模态并发/设置下拉共用一个槽）。
    pub open_drop: Option<widgets::Dropdown>,
    /// 参数 EQ：当前选中段索引 + 拖拽中的段（拖拽期间不写盘，松手写盘）。
    pub eq_selected: usize,
    pub eq_drag: Option<usize>,
    /// 拖拽起点：按下后移动超过阈值才算拖拽，否则只是点选 band。
    pub eq_drag_origin: Option<gpui::Point<gpui::Pixels>>,
    /// 网易云取流源折叠段展开状态：[Official, GD]，默认两段都折叠。
    pub netease_open: [bool; 2],
    /// 资料库页状态。
    pub library: view_library::LibraryUiState,
    #[cfg(windows)]
    pub player: view_player::PlayerUi,
    /// 资料库根目录文件监听句柄（根目录变化时重建）。
    pub library_watcher: Option<reprise_runtime::library::LibraryWatcher>,
    pub library_watched_roots: Vec<PathBuf>,
}

impl RepriseApp {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        reprise_runtime::update::cleanup_after_update();
        apply_window_icon(window);
        let (tx, rx) = mpsc::channel();
        let (log_tx, log_rx) = mpsc::channel();
        reprise_net::log::add_log_sink(Arc::new(move |line| {
            let _ = log_tx.send(line);
        }));
        let settings = Settings::load(Path::new(CONFIG_PATH));
        let (cover_tx, cover_rx) = mpsc::channel::<String>();
        let cover_rx = Arc::new(Mutex::new(cover_rx));
        let cover_proxy = settings.proxy.clone();
        for _ in 0..4 {
            let rx = cover_rx.clone();
            let tx = tx.clone();
            let cover_proxy = cover_proxy.clone();
            std::thread::spawn(move || {
                let http = build_http_client(&cover_proxy);
                loop {
                    let url = match rx.lock().unwrap().recv() {
                        Ok(url) => url,
                        Err(_) => break,
                    };
                    let bytes = fetch_cover_bytes(&http, &url);
                    if tx.send(UiEvent::CoverLoaded { url, bytes }).is_err() {
                        break;
                    }
                }
            });
        }
        let mut app = Self {
            tab: Tab::LibraryAlbums,
            nav_download_open: true,
            nav_library_open: true,
            appearance: window.appearance(),
            modal_focus: cx.focus_handle(),
            dropdown_focus: cx.focus_handle(),
            menu_focus: cx.focus_handle(),
            menu_highlight: 0,
            switch_focus: cx.focus_handle(),
            dialog_focus: cx.focus_handle(),
            toasts: feedback::ToastCenter::default(),
            dialog: None,
            dialog_copied: false,
            input: cx.new(|cx| TextInput::new(cx)),
            sources: settings.search_sources,
            filter: match settings.search_filter.as_str() {
                "track" => SearchFilter::Tracks,
                "album" => SearchFilter::Albums,
                "artist" => SearchFilter::Artists,
                _ => SearchFilter::All,
            },
            searching: false,
            search_gen: 0,
            results: Vec::new(),
            queue: Vec::new(),
            events_rx: rx,
            events_tx: tx,
            logs_rx: log_rx,
            settings: settings.clone(),
            copied_error: None,
            picking_dir: false,
            accent_sv_bounds: std::rc::Rc::new(std::cell::RefCell::new(None)),
            accent_hue_bounds: std::rc::Rc::new(std::cell::RefCell::new(None)),
            edit_out: cx.new(|cx| {
                let mut t = TextInput::new(cx);
                t.set_content(&settings.out_dir);
                t
            }),
            edit_proxy: cx.new(|cx| {
                let mut t = TextInput::new(cx);
                t.set_content(&settings.proxy);
                // 占位提示代理 URL 格式；留空则跟随系统代理（见“网络”卡片说明）。
                t.set_placeholder("http://127.0.0.1:7890");
                t
            }),
            logs: Vec::new(),
            log_query: cx.new(TextInput::new),
            log_filter: view_logs::LogFilter::All,
            log_filter_menu_open: false,
            log_filter_menu_bounds: None,
            device_menu_open: false,
            device_menu_bounds: None,
            log_scroll: gpui::ScrollHandle::new(),
            modal: None,
            album_gen: 0,
            cover_tx,
            cover_cache: HashMap::new(),
            cover_cache_order: Vec::new(),
            cover_pending: HashSet::new(),
            cover_failed: HashSet::new(),
            acct: AccountState {
                expanded: [false, false, false],
                apple_email: cx.new(|cx| TextInput::new(cx)),
                apple_pwd: cx.new(|cx| TextInput::new(cx)),
                apple_2fa: cx.new(|cx| TextInput::new(cx)),
                otp_slot: Arc::new(Mutex::new(None)),
                otp_cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                apple_otp_open: false,
                apple_otp_error: false,
                apple_otp_focus: false,
                qobuz_email: cx.new(|cx| TextInput::new(cx)),
                qobuz_pwd: cx.new(|cx| TextInput::new(cx)),
                qr: None,
                status: [None, None, None],
                busy: [false, false, false],
            },
            qr_gen: 0,
            qr_polling: false,
            devices: view_devices::DeviceAdminState::default(),
            update: view_update::UpdateState::default(),
            open_drop: None,
            eq_selected: 0,
            eq_drag: None,
            eq_drag_origin: None,
            netease_open: [false, false],
            library: view_library::LibraryUiState::new(cx),
            #[cfg(windows)]
            player: view_player::PlayerUi::default(),
            library_watcher: None,
            library_watched_roots: Vec::new(),
        };
        // 单曲视图排序恢复自持久化设置（default/旧版 title_asc 均为默认顺序态）。
        app.library.track_sort = match app.settings.track_sort.as_str() {
            "title_desc" => Some(reprise_runtime::library::TrackSort::TitleDesc),
            "album_asc" => Some(reprise_runtime::library::TrackSort::AlbumAsc),
            "album_desc" => Some(reprise_runtime::library::TrackSort::AlbumDesc),
            _ => None,
        };
        app.restore_playback_mode();
        app.refresh_input_styles(cx);
        let update_proxy = app.settings.proxy.clone();
        let update_tx = app.events_tx.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(2));
            let http = build_http_client(&update_proxy);
            let result = reprise_runtime::update::check_for_update(&http);
            let _ = update_tx.send(UiEvent::UpdateChecked {
                result,
                manual: false,
            });
        });
        for field in [&app.log_query, &app.library.query] {
            cx.observe(field, |_, _, cx| cx.notify()).detach();
        }
        for field in [&app.edit_out, &app.edit_proxy] {
            cx.observe(field, |this, field, cx| {
                if field.read(cx).is_composing() {
                    return;
                }
                this.apply_settings(cx);
            })
            .detach();
        }
        cx.observe_window_appearance(window, |this, window, cx| {
            this.appearance = window.appearance();
            if this.settings.theme == "system" {
                this.refresh_input_styles(cx);
                cx.notify();
            }
        })
        .detach();
        app.library_reload(cx);
        app.library_sync_watcher(cx);
        app.library_start_scan(cx);
        app
    }

    /// 主题/语言变化后刷新全部输入框样式与占位文案（密码框掩码）。
    pub fn refresh_input_styles(&mut self, cx: &mut Context<Self>) {
        let pal = self.pal();
        let normal = pal.input_style(false);
        let masked = pal.input_style(true);
        let placeholder = self.t("search_ph").to_owned();
        // 下载页搜索框是仅次于页面标题的视觉焦点：字号/行高介于标题（30）与正文（14）之间。
        let mut search_style = normal;
        search_style.font_size = 18.0;
        search_style.line_height = 26.0;
        let input = self.input.clone();
        input.update(cx, |t, _| {
            t.set_style(search_style);
            t.set_placeholder(&placeholder);
        });
        let log_placeholder = self.t("log_search");
        self.log_query.update(cx, |t, _| {
            t.set_style(normal);
            t.set_placeholder(log_placeholder);
        });
        let lib_placeholder = self.t("lib_search_ph");
        self.library.query.update(cx, |t, _| {
            t.set_style(normal);
            t.set_placeholder(lib_placeholder);
        });
        for (entity, is_masked) in [
            (self.edit_out.clone(), false),
            (self.edit_proxy.clone(), false),
            (self.acct.apple_email.clone(), false),
            (self.acct.apple_pwd.clone(), true),
            (self.acct.apple_2fa.clone(), false),
            (self.acct.qobuz_email.clone(), false),
            (self.acct.qobuz_pwd.clone(), true),
        ] {
            entity.update(cx, |t, _| {
                t.set_style(if is_masked { masked } else { normal })
            });
        }
    }

    /// 是否有后台活动（活动期间事件泵需逐帧轮询）。
    pub fn select_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.tab = tab;
        self.open_drop = None;
        // 导航落到子页时自动展开所属父组；父项点击默认进入其第一个子页。
        match tab {
            Tab::LibraryAlbums | Tab::LibraryTracks => {
                self.nav_library_open = true;
            }
            Tab::DownloadSearch | Tab::DownloadTasks | Tab::DownloadSources => {
                self.nav_download_open = true;
            }
            _ => {}
        }
        // 下载源页平铺展示登录表单：切到该页时若网易云官方源未登录且无二维码，自动拉起。
        if tab == Tab::DownloadSources
            && self.netease_effective_source() == ResolveSource::Official
            && !self.account_logged_in(2)
            && self.acct.qr.is_none()
            && self.acct.status[2].is_none()
        {
            self.start_netease_qr();
        }
        if tab == Tab::Settings {
            self.ensure_apple_devices_loaded(cx);
            #[cfg(windows)]
            self.scan_player_endpoints();
        }
        if matches!(tab, Tab::LibraryAlbums | Tab::LibraryTracks) {
            self.library_reload(cx);
            self.library_sync_watcher(cx);
        }
    }

    pub fn has_activity(&self) -> bool {
        #[cfg(windows)]
        if self.fs_bg_pending() {
            return true;
        }
        self.searching
            || self.acct.busy.iter().any(|b| *b)
            || self.qr_polling
            || self.picking_dir
            || self.library.scanning
            || self.library.loudness_scanning
            || self.library.deleting
            || self
                .library
                .mb_modal
                .as_ref()
                .is_some_and(|m| m.pending > 0)
            || self.library.picking_root
            || self.devices.loading
            || self.devices.unbinding
            || !self.cover_pending.is_empty()
            || !self.library.thumb_pending.is_empty()
            || self
                .modal
                .as_ref()
                .is_some_and(|m| m.tracks_loading || m.albums_loading)
            || self.queue.iter().any(|q| q.status == ItemStatus::Running)
            || self.update.checking
            || self.update.applying
    }

    pub fn lang(&self) -> Lang {
        self.settings.language.unwrap_or_else(Lang::from_system)
    }
    pub fn t(&self, key: &str) -> &'static str {
        i18n::t(self.lang(), key)
    }
    pub fn pal(&self) -> Palette {
        Palette::preset(
            &self.settings.theme_family,
            &self.settings.theme,
            self.appearance,
        )
    }

    pub fn start_search(&mut self, cx: &mut Context<Self>) {
        let query = self.input.update(cx, |t, _| t.content());
        if self.searching || query.trim().is_empty() || !self.sources.contains(&true) {
            return;
        }
        self.searching = true;
        self.search_gen += 1;
        let generation = self.search_gen;
        self.results.clear();

        let mut sources = Vec::new();
        if self.sources[0] {
            sources.push(Source::Apple);
        }
        if self.sources[1] {
            sources.push(Source::Qobuz);
        }
        if self.sources[2] {
            sources.push(Source::Netease);
        }

        let http: Arc<dyn HttpAll> = Arc::new(build_http_client(&self.settings.proxy));
        let qobuz = qobuz_client(http.clone());
        let netease = NeteaseClient::new(
            http.clone(),
            Session::load(Path::new(STATE_DIR)).unwrap_or_default(),
            ClientOptions::default(),
        );
        let filter = self.filter;
        let tx = self.events_tx.clone();
        std::thread::spawn(move || {
            let results = search::unified_search(
                http,
                &query,
                qobuz.as_ref(),
                Some(&netease),
                &SearchOptions {
                    limit: 30,
                    sources,
                    include_tracks: matches!(filter, SearchFilter::All | SearchFilter::Tracks),
                    include_albums: matches!(filter, SearchFilter::All | SearchFilter::Albums),
                    include_artists: matches!(filter, SearchFilter::All | SearchFilter::Artists),
                },
            );
            let _ = tx.send(UiEvent::SearchDone {
                generation,
                results,
            });
        });
    }

    fn persist_search_state(&mut self) {
        let mut settings = self.settings.clone();
        settings.search_sources = self.sources;
        settings.search_filter = match self.filter {
            SearchFilter::Tracks => "track",
            SearchFilter::Albums => "album",
            SearchFilter::Artists => "artist",
            SearchFilter::All => "all",
        }
        .into();
        self.settings.search_sources = settings.search_sources;
        self.settings.search_filter = settings.search_filter.clone();
        if let Err(error) = settings.save_search_state(Path::new(CONFIG_PATH)) {
            eprintln!("搜索筛选保存失败：{error}");
        }
    }

    /// 搜索/下载页网络封面缓存：LRU，上限 128 张（封面本身已限 300~600px）
    pub const COVER_CACHE_CAP: usize = 128;

    fn cover_cache_touch(&mut self, key: &str) {
        if let Some(pos) = self.cover_cache_order.iter().position(|p| p == key) {
            let k = self.cover_cache_order.remove(pos);
            self.cover_cache_order.push(k);
        }
    }

    pub fn cover_image(&mut self, url: &str, cx: &mut Context<Self>) -> Option<Arc<gpui::Image>> {
        let key = cover_request_url(url);
        if self.cover_cache.contains_key(&key) {
            self.cover_cache_touch(&key);
            let image = self.cover_cache.get(&key).expect("just checked");
            return Some(image.clone());
        }
        if !self.cover_pending.contains(&key) && !self.cover_failed.contains(&key) {
            self.cover_pending.insert(key.clone());
            let _ = self.cover_tx.send(key);
            cx.notify();
        }
        None
    }

    /// 入队：质量链来自模态（临时），其余选项来自已保存设置。
    pub fn queue_hit(&mut self, hit: &SearchHit, chain: &[String], concurrency: u8) {
        let s = &self.settings;
        let concurrency = u32::from(concurrency.max(1));
        let params = match hit.source {
            Source::Apple => {
                let chain = apple_chain_priority(chain);
                let quality = chain.first().cloned().unwrap_or_else(|| "alac".into());
                let url = hit
                    .url
                    .clone()
                    .filter(|url| !url.trim().is_empty())
                    .unwrap_or_else(|| {
                        format!(
                            "https://music.apple.com/{}/{}",
                            if hit.kind.is_album() { "album" } else { "song" },
                            hit.source_id
                        )
                    });
                JobParams::Apple {
                    url,
                    quality,
                    quality_priority: if chain.is_empty() {
                        None
                    } else {
                        Some(chain.join(","))
                    },
                    out_dir: s.out_dir.clone(),
                    embed_cover: s.embed_cover,
                    fetch_lyrics: s.fetch_lyrics,
                    concurrency,
                }
            }
            Source::Qobuz => {
                let target = if hit.kind.is_album() {
                    QobuzTarget::Album(hit.source_id.clone())
                } else {
                    let Ok(id) = hit.source_id.parse::<i64>() else {
                        return;
                    };
                    QobuzTarget::Track(id)
                };
                JobParams::Qobuz {
                    target,
                    quality: chain.first().cloned().unwrap_or_else(|| "best".into()),
                    out_dir: s.out_dir.clone(),
                    embed_cover: s.embed_cover,
                    write_lyrics: s.fetch_lyrics,
                    concurrency,
                }
            }
            Source::Netease => JobParams::Netease {
                target: hit.source_id.clone(),
                bare_id_kind: if hit.kind.is_album() {
                    ResourceKind::Album
                } else {
                    ResourceKind::Song
                },
                quality_priority: if chain.is_empty() {
                    None
                } else {
                    Some(chain.join(","))
                },
                out_dir: s.out_dir.clone(),
                embed_cover: s.embed_cover,
                write_lyrics: s.fetch_lyrics,
                concurrency,
                resolve_source: ResolveSource::from_setting(&s.netease_source, netease_logged_in()),
            },
        };
        let label = format!("{} — {}", hit.title, hit.artist);
        let idx = self.queue.len();
        self.queue.push(QueueItem {
            params,
            label,
            source: hit.source,
            status: ItemStatus::Running,
            bytes_done: 0,
            bytes_total: 0,
            sample: None,
            byte_sample: None,
            speed_bps: 0.0,
            error: None,
            out_paths: Vec::new(),
            cover_url: hit.cover_url.clone(),
            expanded: true,
            album: hit.kind.is_album(),
            track_total: 0,
            tracks: BTreeMap::new(),
            last_activity: Instant::now(),
        });
        spawn_worker(
            idx,
            self.queue[idx].params.clone(),
            self.settings.proxy.clone(),
            self.events_tx.clone(),
        );
    }

    /// 原地重试失败/已完成项：重置状态后重跑 worker。
    pub fn retry_item(&mut self, idx: usize) {
        let Some(item) = self.queue.get_mut(idx) else {
            return;
        };
        item.status = ItemStatus::Running;
        item.bytes_done = 0;
        item.bytes_total = 0;
        item.speed_bps = 0.0;
        item.sample = None;
        item.byte_sample = None;
        item.error = None;
        item.out_paths.clear();
        item.tracks.clear();
        item.track_total = 0;
        item.last_activity = Instant::now();
        let params = item.params.clone();
        spawn_worker(
            idx,
            params,
            self.settings.proxy.clone(),
            self.events_tx.clone(),
        );
    }

    pub fn apply(&mut self, event: UiEvent, cx: &mut Context<Self>) {
        match event {
            UiEvent::SearchDone {
                generation,
                results,
            } => {
                if generation != self.search_gen {
                    return;
                }
                self.results = results;
                self.searching = false;
            }
            UiEvent::AlbumTracksLoaded { generation, tracks } => {
                if generation != self.album_gen {
                    return;
                }
                if let Some(modal) = self.modal.as_mut() {
                    modal.tracks_loading = false;
                    match tracks {
                        Ok(list) => {
                            modal.selected = vec![true; list.len()];
                            modal.tracks = Some(list);
                        }
                        Err(error) => modal.tracks_error = Some(error),
                    }
                }
            }
            UiEvent::ArtistAlbumsLoaded { generation, albums } => {
                if generation != self.album_gen {
                    return;
                }
                if let Some(modal) = self.modal.as_mut() {
                    modal.albums_loading = false;
                    match albums {
                        Ok(list) => modal.albums = Some(list),
                        Err(error) => modal.albums_error = Some(error),
                    }
                }
            }
            UiEvent::CoverLoaded { url, bytes } => {
                self.cover_pending.remove(&url);
                if let Some(bytes) = bytes {
                    if let Some(format) = detect_image_format(&bytes) {
                        let image = Arc::new(gpui::Image::from_bytes(format, bytes));
                        self.cover_cache.insert(url.clone(), image);
                        self.cover_cache_order.push(url);
                        while self.cover_cache_order.len() > Self::COVER_CACHE_CAP {
                            let evicted = self.cover_cache_order.remove(0);
                            if let Some(image) = self.cover_cache.remove(&evicted) {
                                // 同步从 GPUI asset 缓存摘掉解码结果，避免纹理滞留显存
                                image.remove_asset(cx);
                            }
                        }
                        return;
                    }
                }
                self.cover_failed.insert(url);
            }
            UiEvent::LibraryThumbReady { path, ok } => {
                self.library.thumb_pending.remove(&path);
                if ok {
                    // 缩略图已落盘，走正常加载路径入缓存
                    self.library_cover(Some(&path), cx);
                } else {
                    self.library.cover_failed.insert(path);
                }
                cx.notify();
            }
            #[cfg(windows)]
            UiEvent::FsCoverVisualReady { key, visual } => {
                self.fs_cover_visual_ready(key, visual);
                cx.notify();
            }
            UiEvent::Progress { idx, event } => {
                let Some(item) = self.queue.get_mut(idx) else {
                    return;
                };
                item.last_activity = Instant::now();
                match event {
                    ProgressEvent::Started { total, .. } if item.album => {
                        item.track_total = total;
                    }
                    ProgressEvent::TrackList { labels } => {
                        item.track_total = labels.len();
                        item.tracks = labels
                            .into_iter()
                            .enumerate()
                            .map(|(index, label)| {
                                (
                                    index,
                                    TrackProgress {
                                        label,
                                        ..Default::default()
                                    },
                                )
                            })
                            .collect();
                    }
                    ProgressEvent::TrackStarted {
                        index,
                        total,
                        label,
                    } => {
                        if item.album {
                            item.track_total = total;
                        }
                        item.tracks.insert(
                            index,
                            TrackProgress {
                                label,
                                ..Default::default()
                            },
                        );
                    }
                    ProgressEvent::TrackBytes { index, done, total } => {
                        if let Some(track) = item.tracks.get_mut(&index) {
                            let now = Instant::now();
                            if let Some((previous, time)) = track.sample {
                                let elapsed = now.duration_since(time).as_secs_f64();
                                if elapsed >= 0.2 {
                                    track.speed = done.saturating_sub(previous) as f64 / elapsed;
                                    track.sample = Some((done, now));
                                }
                            } else {
                                track.sample = Some((done, now));
                            }
                            track.done = done;
                            track.total = total;
                        }
                    }
                    ProgressEvent::TrackTransferred { index, bytes } => {
                        if let Some(track) = item.tracks.get_mut(&index) {
                            let now = Instant::now();
                            if let Some((previous, time)) = track.byte_sample {
                                let elapsed = now.duration_since(time).as_secs_f64();
                                if elapsed >= 0.2 {
                                    track.speed = bytes.saturating_sub(previous) as f64 / elapsed;
                                    track.byte_sample = Some((bytes, now));
                                }
                            } else {
                                track.byte_sample = Some((bytes, now));
                            }
                        } else if !item.album {
                            let now = Instant::now();
                            if let Some((previous, time)) = item.byte_sample {
                                let elapsed = now.duration_since(time).as_secs_f64();
                                if elapsed >= 0.2 {
                                    item.speed_bps = bytes.saturating_sub(previous) as f64 / elapsed;
                                    item.byte_sample = Some((bytes, now));
                                }
                            } else {
                                item.byte_sample = Some((bytes, now));
                            }
                        }
                    }
                    ProgressEvent::TrackFinished { index, ok } => {
                        if let Some(track) = item.tracks.get_mut(&index) {
                            track.result = Some(ok);
                            track.speed = 0.0;
                        }
                    }
                    ProgressEvent::FileBytes { done, total } => {
                        item.bytes_done = done;
                        item.bytes_total = total;
                        let now = Instant::now();
                        if let Some((last_bytes, last_t)) = item.sample {
                            let dt = now.duration_since(last_t).as_secs_f64();
                            if dt > 0.0 {
                                item.speed_bps = (done.saturating_sub(last_bytes)) as f64 / dt;
                            }
                        }
                        item.sample = Some((done, now));
                    }
                    ProgressEvent::FileSteps { done, total } => {
                        item.bytes_done = done;
                        item.bytes_total = total;
                        item.speed_bps = 0.0;
                        item.sample = None;
                    }
                    ProgressEvent::FileDone { path, .. } => {
                        item.out_paths.push(path.display().to_string());
                    }
                    ProgressEvent::FileFailed { error, .. } => {
                        item.error = Some(error);
                    }
                    _ => {}
                }
            }
            UiEvent::Done {
                idx,
                files,
                errors,
                skipped,
            } => {
                let skipped_msg = self.t("skipped").to_owned();
                let Some(item) = self.queue.get_mut(idx) else {
                    return;
                };
                item.out_paths.extend(files);
                if !errors.is_empty() {
                    item.status = ItemStatus::Failed;
                    item.error = Some(errors.join("; "));
                } else if skipped > 0 && item.out_paths.is_empty() {
                    item.status = ItemStatus::Done;
                    item.error = Some(skipped_msg);
                } else {
                    item.status = ItemStatus::Done;
                }
            }
            UiEvent::AcctMsg { idx, kind, detail } => {
                if idx == 0 {
                    self.acct.apple_otp_open = false;
                    self.acct.apple_otp_error = false;
                    self.acct.apple_otp_focus = false;
                    self.acct.apple_2fa.update(cx, |t, _| t.set_content(""));
                    if kind == AcctMsgKind::LoggedIn {
                        self.devices = view_devices::DeviceAdminState::default();
                    }
                }
                if let Some(slot) = self.acct.status.get_mut(idx) {
                    *slot = Some(AcctMsg { kind, detail });
                }
                if let Some(busy) = self.acct.busy.get_mut(idx) {
                    *busy = false;
                }
            }
            UiEvent::AppleOtpRequired => {
                self.acct.apple_otp_open = true;
                self.acct.apple_otp_error = false;
                self.acct.apple_otp_focus = true;
                self.acct.apple_2fa.update(cx, |t, _| t.set_content(""));
            }
            UiEvent::AppleReauthDone => {
                self.acct.apple_otp_open = false;
                self.acct.apple_otp_error = false;
                self.acct.apple_otp_focus = false;
                self.acct.apple_2fa.update(cx, |t, _| t.set_content(""));
            }
            UiEvent::DeviceSlotsLoaded(result) => {
                self.devices.loading = false;
                self.devices.loaded = true;
                match result {
                    Ok(report) => {
                        self.devices.authenticated = true;
                        self.devices.report = Some(report);
                        self.devices.error = None;
                    }
                    Err(error) => {
                        if reprise_runtime::device_remote::is_reauth_error(&error) {
                            self.devices.authenticated = false;
                        }
                        self.devices.error = Some(error);
                    }
                }
            }
            UiEvent::DeviceUnbound {
                target,
                error,
                report,
            } => {
                self.devices.unbinding = false;
                self.devices.confirm_guid = None;
                if let Some(error) = error {
                    if reprise_runtime::device_remote::is_reauth_error(&error) {
                        self.devices.authenticated = false;
                    }
                    self.devices.error = Some(error);
                } else {
                    self.devices.error = None;
                    let name = self
                        .devices
                        .report
                        .as_ref()
                        .and_then(|report| report.slots.iter().find(|slot| slot.guid == target))
                        .map(|slot| slot.device_name.clone())
                        .unwrap_or_default();
                    let removed = self.t("devices_removed");
                    self.devices.notice = Some(if name.trim().is_empty() {
                        removed.to_owned()
                    } else {
                        format!("{removed}: {name}")
                    });
                    match report {
                        Some(Ok(report)) => {
                            self.devices.report = Some(report);
                            self.devices.loaded = true;
                        }
                        Some(Err(error)) => {
                            if reprise_runtime::device_remote::is_reauth_error(&error) {
                                self.devices.authenticated = false;
                            }
                            self.devices.report = None;
                            self.devices.error = Some(error);
                        }
                        None => {}
                    }
                }
            }
            UiEvent::QrStatus { generation, status } => {
                if generation != self.qr_gen {
                    return;
                }
                if let Some(qr) = self.acct.qr.as_mut() {
                    qr.status = status;
                }
                if matches!(status, QrStatus::Confirmed | QrStatus::Expired) {
                    self.qr_polling = false;
                }
                if status == QrStatus::Confirmed {
                    self.acct.status[2] = Some(AcctMsg {
                        kind: AcctMsgKind::QrLoggedIn,
                        detail: None,
                    });
                    self.acct.busy[2] = false;
                }
            }
            UiEvent::OutDirPicked(path) => {
                self.picking_dir = false;
                if let Some(path) = path {
                    self.edit_out.update(cx, |t, _| t.set_content(&path));
                }
            }
            UiEvent::LibraryScanProgress(progress) => {
                self.library.progress = Some(progress);
            }
            UiEvent::LibraryScanDone { result } => {
                self.library.scanning = false;
                self.library.progress = None;
                match result {
                    Ok(report) => {
                        self.library.errors = report.errors;
                        self.library.scan_error = None;
                        self.library.cover_cache.clear();
                        self.library.cover_failed.clear();
                        self.library.thumb_pending.clear();
                        self.library_reload(cx);
                    }
                    Err(error) => {
                        self.library.scan_error = Some(error.clone());
                        self.toast_error(self.t("lib_scan_failed"), error);
                    }
                }
                if self.library.fs_refresh_pending {
                    self.library.fs_refresh_pending = false;
                    self.library_start_scan(cx);
                }
            }
            UiEvent::LibraryFsChanged => {
                if self.library.scanning {
                    self.library.fs_refresh_pending = true;
                } else {
                    self.library_start_scan(cx);
                }
            }
            UiEvent::LibraryDeleteProgress { done, total } => {
                if let Some(modal) = self.library.delete_modal.as_mut() {
                    modal.done = done;
                    modal.total = total;
                }
                cx.notify();
            }
            UiEvent::LibraryEditDone { result } => {
                match result {
                    Ok(()) => self.toast_success(self.t("saved")),
                    Err(error) => self.toast_error(self.t("edit_failed"), error),
                }
                self.library.edit_modal = None;
                self.library.batch_edit_modal = None;
                self.library.delete_modal = None;
                self.library.deleting = false;
                self.library.selected_tracks.clear();
                self.library.hovered_cover = None;
                self.library_reload(cx);
            }
            UiEvent::LibraryMbTrack { index, result } => {
                if let Some(modal) = self.library.mb_modal.as_mut() {
                    if let Some(track) = modal.tracks.get_mut(index) {
                        track.searched = true;
                        match result {
                            Ok(candidates) => track.candidates = candidates,
                            Err(error) => track.error = Some(error),
                        }
                    }
                    modal.pending = modal.pending.saturating_sub(1);
                }
                cx.notify();
            }
            UiEvent::LibraryMbDone => {
                if let Some(modal) = self.library.mb_modal.as_mut() {
                    modal.pending = 0;
                }
                cx.notify();
            }
            UiEvent::LibraryLoudnessProgress {
                index,
                total,
                title,
            } => {
                if let Some(modal) = self.library.loudness_modal.as_mut() {
                    let processed = if title.is_empty() {
                        index
                    } else {
                        (index + 1).min(total)
                    };
                    modal.phase = view_library::LoudnessPhase::Scanning {
                        processed,
                        total,
                        title,
                    };
                }
            }
            UiEvent::LibraryLoudnessDone {
                album_key,
                tracks,
                result,
            } => {
                self.library.loudness_scanning = false;
                self.library.loudness_cancel = None;
                match result {
                    Ok(result) if result.cancelled => {
                        self.library.loudness_modal = None;
                    }
                    Ok(result) => {
                        if let Some(modal) = self.library.loudness_modal.as_mut() {
                            if modal.album_key == album_key && modal.tracks == tracks {
                                modal.phase = view_library::LoudnessPhase::Results(result);
                            }
                        }
                    }
                    Err(error) => {
                        self.library.loudness_modal = None;
                        self.toast_error(self.t("loudness_failed"), error);
                    }
                }
            }
            UiEvent::LibraryRootPicked(path) => {
                self.library.picking_root = false;
                if let Some(path) = path {
                    let config_path = Path::new(CONFIG_PATH);
                    let mut cfg = reprise_runtime::library::LibraryConfig::load(config_path);
                    if cfg.add_root(PathBuf::from(path)) {
                        if let Err(error) = cfg.save(config_path) {
                            self.toast_error(self.t("save_failed"), error.to_string());
                        } else {
                            self.library_sync_watcher(cx);
                            self.library_start_scan(cx);
                        }
                    }
                }
            }
            UiEvent::QrInit {
                generation,
                key,
                width,
                cells,
            } => {
                if generation != self.qr_gen {
                    return;
                }
                self.acct.busy[2] = false;
                self.acct.status[2] = None;
                self.acct.qr = Some(QrSession {
                    key: key.clone(),
                    width,
                    cells,
                    status: QrStatus::Waiting,
                });
                self.qr_polling = true;
                // 单线程完成状态轮询：复用一个客户端，确认时落盘会话。
                let tx = self.events_tx.clone();
                let proxy = self.settings.proxy.clone();
                std::thread::spawn(move || {
                    let Ok(http) = netease_qr_http(&proxy) else {
                        let _ = tx.send(UiEvent::QrStatus {
                            generation,
                            status: QrStatus::Expired,
                        });
                        return;
                    };
                    let client = NeteaseClient::new(
                        Arc::new(http),
                        Session::load(Path::new(STATE_DIR)).unwrap_or_default(),
                        ClientOptions::default(),
                    );
                    loop {
                        std::thread::sleep(Duration::from_secs(2));
                        let qs = match client.qr_login_check(&key) {
                            Ok(QrState::Waiting) => QrStatus::Waiting,
                            Ok(QrState::Scanned { .. }) => QrStatus::Scanned,
                            Ok(QrState::Confirmed) => QrStatus::Confirmed,
                            Ok(QrState::Expired) => QrStatus::Expired,
                            Ok(QrState::Other { .. }) => QrStatus::Waiting,
                            Err(_) => QrStatus::Expired,
                        };
                        if qs == QrStatus::Confirmed {
                            let _ = client.session().save(Path::new(STATE_DIR));
                        }
                        let stop = matches!(qs, QrStatus::Confirmed | QrStatus::Expired);
                        let _ = tx.send(UiEvent::QrStatus {
                            generation,
                            status: qs,
                        });
                        if stop {
                            break;
                        }
                    }
                });
            }
            UiEvent::UpdateChecked { result, manual } => {
                self.update_check_event(result, manual);
            }
            UiEvent::UpdateProgress { done, total } => {
                self.update.progress = Some((done, total));
            }
            UiEvent::UpdateApplied(result) => {
                self.update_apply_event(result, cx);
            }
        }
    }

    /// 打开文件所在目录（Windows explorer）。
    pub fn open_location(path: &str) {
        let dir = Path::new(path);
        let dir = dir
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(dir);
        let _ = Command::new("explorer").arg(dir).spawn();
    }
}

/// Qobuz 应用凭据：已保存会话优先，其次环境变量。
pub fn qobuz_app_credentials() -> Option<(String, String)> {
    if let Some(session) = QobuzSession::load(Path::new(STATE_DIR)) {
        if !session.app_id.is_empty() && !session.app_secret.is_empty() {
            return Some((session.app_id, session.app_secret));
        }
    }
    let id = std::env::var("QOBUZ_APP_ID").unwrap_or_default();
    let secret = std::env::var("QOBUZ_APP_SECRET").unwrap_or_default();
    if id.is_empty() || secret.is_empty() {
        return None;
    }
    Some((id, secret))
}

/// Qobuz 客户端：优先用已保存会话（含登录 token），否则用环境变量里的应用凭据。
pub fn qobuz_client(http: Arc<dyn HttpAll>) -> Option<QobuzClient> {
    if let Some(session) = QobuzSession::load(Path::new(STATE_DIR)) {
        if !session.app_id.is_empty() && !session.app_secret.is_empty() {
            if let Ok(client) = QobuzClient::new(http.clone(), session) {
                return Some(client);
            }
        }
    }
    let (id, secret) = qobuz_app_credentials()?;
    QobuzClient::new(http, QobuzSession::unauthenticated(id, secret)).ok()
}

/// Qobuz 是否有可用会话/应用凭据（供视图禁用或提示）。
pub fn qobuz_available() -> bool {
    qobuz_app_credentials().is_some()
}

/// 网易云是否已登录（有会话文件）。
pub fn netease_available() -> bool {
    Session::load(Path::new(STATE_DIR)).is_some()
}

/// 网易云会话是否带登录态（`MUSIC_U`），用于 `auto` 取流源选择。
pub fn netease_logged_in() -> bool {
    Session::load(Path::new(STATE_DIR))
        .map(|s| s.is_logged_in())
        .unwrap_or(false)
}

/// worker：构造客户端 + 调统一编排层；进度/结果经 mpsc 回 UI。
fn cover_request_url(url: &str) -> String {
    if url.contains("mzstatic.com") {
        url.replace("100x100bb", "300x300bb")
    } else if url.contains("music.126.net") {
        let base = url.split('?').next().unwrap_or(url);
        format!("{base}?param=300y300")
    } else if url.contains("qobuz.com") {
        url.replace("_230.jpg", "_600.jpg")
            .replace("_50.jpg", "_600.jpg")
    } else {
        url.to_owned()
    }
}

fn fetch_cover_bytes(http: &UreqClient, url: &str) -> Option<Vec<u8>> {
    let headers = BTreeMap::new();
    match http.get(url, &headers, None) {
        Ok(response)
            if response.status == 200
                && !response.body.is_empty()
                && response.body.len() <= 8 * 1024 * 1024 =>
        {
            Some(response.body)
        }
        _ => None,
    }
}

fn detect_image_format(bytes: &[u8]) -> Option<gpui::ImageFormat> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some(gpui::ImageFormat::Png)
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(gpui::ImageFormat::Jpeg)
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some(gpui::ImageFormat::Gif)
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some(gpui::ImageFormat::Webp)
    } else if bytes.starts_with(b"BM") {
        Some(gpui::ImageFormat::Bmp)
    } else {
        None
    }
}

fn apple_chain_priority(chain: &[String]) -> Vec<String> {
    let mut mapped = Vec::new();
    for raw in chain {
        let value = match raw.trim().to_lowercase().as_str() {
            "" => continue,
            "lossless" | "alac" => "alac",
            "hi_res_lossless" | "hi-res" | "hires" => "hi-res",
            "lossless-48" | "hi-res-96" | "hi-res-192" => {
                let tier = raw.trim().to_lowercase();
                if !mapped.iter().any(|existing| existing == &tier) {
                    mapped.push(tier);
                }
                continue;
            }
            "atmos" => "atmos",
            "ac3" => "ac3",
            "aac" | "mp3" => "aac",
            "auto" | "best" => "auto",
            other => {
                if !mapped.iter().any(|existing| existing == other) {
                    mapped.push(other.to_owned());
                }
                continue;
            }
        };
        if !mapped.iter().any(|existing| existing == value) {
            mapped.push(value.to_owned());
        }
    }
    if mapped.is_empty() {
        mapped.push("alac".to_owned());
    }
    mapped
}

pub fn spawn_worker(idx: usize, params: JobParams, proxy: String, tx: Sender<UiEvent>) {
    std::thread::spawn(move || {
        let progress: ProgressFn = {
            let tx = tx.clone();
            Arc::new(move |event: ProgressEvent| {
                let _ = tx.send(UiEvent::Progress { idx, event });
            })
        };
        let http: Arc<dyn HttpAll> = Arc::new(build_http_client(&proxy));
        let outcome = match params {
            JobParams::Apple {
                url,
                quality,
                quality_priority,
                out_dir,
                embed_cover,
                fetch_lyrics,
                concurrency,
            } => {
                let runtime = match Runtime::create_with(
                    STATE_DIR,
                    &CreateOptions {
                        http: Some(http.clone()),
                        store_state: Some(STATE_DIR),
                        backend: "port",
                        ..Default::default()
                    },
                ) {
                    Ok(runtime) => runtime,
                    Err(error) => {
                        let _ = tx.send(UiEvent::Done {
                            idx,
                            files: Vec::new(),
                            errors: vec![error.to_string()],
                            skipped: 0,
                        });
                        return;
                    }
                };
                orchestrate::download(
                    DownloadJob::Apple(AppleJob {
                        runtime,
                        urls: vec![url.clone()],
                        options: RunOptions {
                            url,
                            quality,
                            quality_priority,
                            out: Some(out_dir),
                            store_state: Some(STATE_DIR.to_owned()),
                            embed_artwork: embed_cover,
                            fetch_lyrics,
                            lyrics_format: "ttml".to_owned(),
                            song_concurrency: concurrency,
                            ..Default::default()
                        },
                    }),
                    Some(progress),
                )
            }
            JobParams::Qobuz {
                target,
                quality,
                out_dir,
                embed_cover,
                write_lyrics,
                concurrency,
            } => {
                let Some(client) = qobuz_client(http.clone()) else {
                    let _ = tx.send(UiEvent::Done {
                        idx,
                        files: Vec::new(),
                        errors: vec![
                            "Qobuz app credentials missing (QOBUZ_APP_ID/QOBUZ_APP_SECRET)"
                                .to_owned(),
                        ],
                        skipped: 0,
                    });
                    return;
                };
                orchestrate::download(
                    DownloadJob::Qobuz(QobuzJob {
                        client,
                        target,
                        options: QobuzOptions {
                            out_dir: PathBuf::from(out_dir),
                            quality,
                            overwrite: true,
                            embed_cover,
                            write_lyrics,
                            naming: NamingTemplates {
                                name_template: None,
                                dir_template: None,
                            },
                            concurrency,
                            track_selection: None,
                        },
                    }),
                    Some(progress),
                )
            }
            JobParams::Netease {
                target,
                bare_id_kind,
                quality_priority,
                out_dir,
                embed_cover,
                write_lyrics,
                concurrency,
                resolve_source,
            } => {
                let client = NeteaseClient::new(
                    http.clone(),
                    Session::load(Path::new(STATE_DIR)).unwrap_or_default(),
                    ClientOptions::default(),
                );
                orchestrate::download(
                    DownloadJob::Netease(NeteaseJob {
                        client,
                        http: http.clone(),
                        target,
                        bare_id_kind,
                        options: NeteaseOptions {
                            out_dir: PathBuf::from(out_dir),
                            level: quality_priority
                                .as_deref()
                                .and_then(|p| p.split(',').next())
                                .unwrap_or("lossless")
                                .to_owned(),
                            quality_priority,
                            overwrite: true,
                            embed_cover,
                            write_lyrics,
                            allow_lower_quality: true,
                            name_template: None,
                            dir_template: None,
                            concurrency,
                            resolve_source,
                            track_selection: None,
                        },
                    }),
                    Some(progress),
                )
            }
        };
        match outcome {
            Ok(o) => {
                let _ = tx.send(UiEvent::Done {
                    idx,
                    files: o
                        .files
                        .iter()
                        .map(|f| f.path.display().to_string())
                        .collect(),
                    errors: o.failed.iter().map(|f| f.error.clone()).collect(),
                    skipped: o.skipped.len(),
                });
            }
            Err(e) => {
                let _ = tx.send(UiEvent::Done {
                    idx,
                    files: Vec::new(),
                    errors: vec![e.to_string()],
                    skipped: 0,
                });
            }
        }
    });
}

/// GUI 统一 HTTP 客户端构造：显式代理（设置页）优先；留空时走
/// `UreqClient::new()` 的回退链（环境变量 → Windows 系统代理 → 直连）。
pub fn build_http_client(proxy_setting: &str) -> UreqClient {
    let trimmed = proxy_setting.trim();
    if trimmed.is_empty() {
        UreqClient::new()
    } else {
        UreqClient::with_proxy_url(trimmed).unwrap_or_else(|error| {
            // 非法代理不阻塞请求：回退默认链并记日志（日志页可见）。
            let log = reprise_net::log::get_logger("gui");
            log.warn(&format!("proxy config invalid, falling back: {error}"));
            UreqClient::new()
        })
    }
}

fn netease_qr_http(proxy: &str) -> Result<UreqClient, &'static str> {
    if proxy.trim().is_empty() {
        Ok(UreqClient::new())
    } else {
        UreqClient::with_proxy_url(proxy.trim())
            .map_err(|_| "QR login: invalid proxy configuration")
    }
}

fn qr_request_error(error: &reprise_runtime::sources::netease::Error) -> String {
    use reprise_runtime::sources::netease::Error;
    match error {
        Error::Http(_) => "QR login: network request failed; check the connection and proxy".into(),
        Error::Decode(_) => "QR login: unexpected server response".into(),
        Error::Api { code, .. } => format!("QR login: server returned code {code}"),
        Error::NeedLogin => "QR login: server requires an existing session (301)".into(),
    }
}

#[cfg(windows)]
fn format_source_format(source: &SourceFormat) -> String {
    if matches!(source.samples, SampleKind::Dsd) {
        // native DSD：帧 = 每通道 1 字节（8 bit），还原为 DSD 位率。
        let rate = source.signal.rate * 8;
        let base = if rate % 48_000 == 0 { 48_000 } else { 44_100 };
        return format!("Native DSD{} / {:.1} kHz", rate / base, rate as f64 / 1000.0);
    }
    let rate = source.signal.rate;
    let rate_label = if rate % 1000 == 0 {
        format!("{}k", rate / 1000)
    } else {
        format!("{:.1}k", rate as f64 / 1000.0)
    };
    if source.dop {
        let dsd_rate = rate * 16;
        let base = if dsd_rate % 48_000 == 0 { 48_000 } else { 44_100 };
        return format!("DoP DSD{} / {rate_label}", dsd_rate / base);
    }
    match source.samples {
        SampleKind::Integer { valid_bits } => format!("{rate_label}/{valid_bits}-bit"),
        SampleKind::Float { .. } => format!("{rate_label}/f32"),
        SampleKind::Dsd => format!("DSD"),
    }
}

#[cfg(windows)]
fn format_container(source: &SourceFormat, container_bits: u16) -> String {
    match source.samples {
        SampleKind::Float { .. } => "f32".to_owned(),
        SampleKind::Dsd => "DSD 1-bit".to_owned(),
        SampleKind::Integer { valid_bits } => {
            if valid_bits == u32::from(container_bits) {
                format!("{valid_bits}-bit")
            } else {
                format!("{valid_bits}-in-{container_bits}")
            }
        }
    }
}

pub fn fmt_speed(bps: f64) -> String {
    if bps <= 0.0 {
        return String::new();
    }
    if bps >= 1_000_000.0 {
        format!("{:.1} MB/s", bps / 1_000_000.0)
    } else {
        format!("{:.0} KB/s", bps / 1000.0)
    }
}

const WINDOW_BUTTON_HEIGHT: f32 = 38.0;
const TITLEBAR_HEIGHT: f32 = 57.0;

impl RepriseApp {
    #[cfg(windows)]
    fn view_sidebar_monitor(&self, pal: Palette) -> gpui::Div {
        let row = |label: &str, value: String, color: u32| {
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex_shrink_0()
                        .text_color(rgb(pal.muted))
                        .child(label.to_owned()),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(rgb(color))
                        .child(value),
                )
        };
        let (snapshot, error, visible) = self.sidebar_player_state();
        let mut card = div()
            .flex()
            .flex_col()
            .gap_1()
            .px(px(10.0))
            .text_size(px(11.0));
        if visible {
            let output = snapshot.output.as_ref();
            let mode = output.map_or_else(
                || "—".to_owned(),
                |output| {
                    if output.fallback.is_some() {
                        self.t("monitor_mode_fallback").to_owned()
                    } else if output.mode == OutputMode::Exclusive {
                        self.t("player_exclusive").to_owned()
                    } else if output.mode == OutputMode::Asio {
                        self.t("player_asio").to_owned()
                    } else {
                        self.t("player_shared").to_owned()
                    }
                },
            );
            let source = output.map_or_else(
                || "—".to_owned(),
                |output| format_source_format(&output.source),
            );
            let container = output.map_or_else(
                || "—".to_owned(),
                |output| format_container(&output.source, output.container_bits),
            );
            let codec = output.map_or_else(|| "—".to_owned(), |output| {
                output.source.codec_label().to_owned()
            });
            let replaygain = if let Some(gain) = snapshot.replaygain_gain_db {
                format!("{gain:+.1} dB")
            } else if self.settings.replaygain_mode == "off" {
                self.t("monitor_rg_off").to_owned()
            } else {
                "—".to_owned()
            };
            let buffer = if snapshot.ring_target > 0 {
                let pct = (snapshot.ring_filled as f64 / snapshot.ring_target as f64 * 100.0)
                    .min(100.0) as u32;
                format!("{pct}%")
            } else {
                "—".to_owned()
            };
            let underrun_color = if snapshot.underruns > 0 {
                pal.danger
            } else {
                pal.fg
            };
            card = card
                .child(row("Output", mode, pal.fg))
                .child(row("Source", source, pal.fg))
                .child(row("Container", container, pal.fg))
                .child(row("Codec", codec, pal.fg))
                .child(row("ReplayGain", replaygain, pal.fg))
                .child(row("Buffer", buffer, pal.fg))
                .child(row("Underruns", snapshot.underruns.to_string(), underrun_color));
            if let Some(error) = error {
                card = card.child(row("Error", error, pal.danger));
            }
        } else {
            card = card.child(div().text_color(rgb(pal.muted)).child(self.t("player_idle")));
        }

        let totals = QueueTotals::of(self);
        if totals.active > 0 || totals.failed > 0 {
            let progress = if totals.weight > 0.0 {
                format!("{}%", (totals.done / totals.weight * 100.0) as u32)
            } else {
                "—".to_owned()
            };
            let speed_label = {
                let value = fmt_speed(totals.speed);
                if value.is_empty() {
                    "—".to_owned()
                } else {
                    value
                }
            };
            let mut downloads = div()
                .flex()
                .flex_col()
                .gap_1()
                .mt(px(4.0))
                .child(
                    div()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(rgb(pal.muted))
                        .child("Downloads"),
                )
                .child(row("Active", totals.active.to_string(), pal.fg));
            if totals.failed > 0 {
                downloads = downloads.child(row("Failed", totals.failed.to_string(), pal.danger));
            }
            downloads = downloads
                .child(row("Speed", speed_label, pal.fg))
                .child(row("Progress", progress, pal.fg));
            card = card.child(downloads);
        }
        div().flex_shrink_0().child(card)
    }

    /// 侧栏下载进度条：只在音乐下载或本体更新下载进行时出现，无背景细线，不常驻。
    /// 更新优先（更新包下完后是校验与替换，进度停在 100% 直到重启）。
    fn view_sidebar_progress(&self, pal: Palette) -> Option<gpui::Div> {
        let (label, fraction) = if self.update.applying {
            let fraction = self
                .update
                .progress
                .as_ref()
                .and_then(|(done, total)| {
                    total.and_then(|total| crate::view_queue::progress_fraction(*done, total))
                });
            (self.t("update_now").to_owned(), fraction)
        } else {
            let totals = QueueTotals::of(self);
            if totals.active == 0 {
                return None;
            }
            let fraction = (totals.weight > 0.0)
                .then(|| (totals.done / totals.weight).min(1.0) as f32);
            (self.t("tab_download").to_owned(), fraction)
        };
        let mut head = div()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(label);
        if let Some(fraction) = fraction {
            head = head.child(format!("{}%", (fraction * 100.0) as u32));
        }
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .px(px(10.0))
                .pb(px(10.0))
                .text_size(px(11.0))
                .text_color(rgb(pal.muted))
                .child(head)
                .child(
                    div()
                        .h(px(2.0))
                        .w_full()
                        .rounded_full()
                        .bg(rgb(pal.border))
                        .child(
                            div()
                                .h_full()
                                .w(relative(fraction.unwrap_or(0.0)))
                                .rounded_full()
                                .bg(rgb(pal.fg)),
                        ),
                ),
        )
    }

    fn window_titlebar(&self, pal: Palette, maximized: bool, cx: &mut Context<Self>) -> gpui::Div {
        let ctrl = |name: &'static str, color: u32, hover_bg: u32| {
            div()
                .flex()
                .items_center()
                .justify_center()
                .w(px(45.0))
                .h(px(WINDOW_BUTTON_HEIGHT))
                .self_start()
                .hover(move |s| s.bg(rgb(hover_bg)))
                .child(crate::icons::icon(name, color, 15.0))
        };
        #[cfg(windows)]
        let leading = self.view_player(cx);
        #[cfg(not(windows))]
        let leading = div()
            .window_control_area(WindowControlArea::Drag)
            .flex_1()
            .h_full();
        div()
            .flex()
            .flex_row()
            .items_center()
            .h(px(TITLEBAR_HEIGHT))
            .flex_shrink_0()
            .when(cfg!(windows), |el| el.bg(rgb(pal.card)))
            .child(leading)
            // 最小化/关闭用客户区按钮：on_mouse_down + 窗口 API（minimize_window/
            // remove_window），hover 与应用其余控件走同一条重绘路径。
            .child(widgets::click(
                ctrl("window-minimize", pal.muted, pal.card_hover),
                cx,
                |_this, window, _cx| window.minimize_window(),
            ))
            // 最大化交给平台（window_control_area::Max）：客户区按钮只能调
            // zoom_window()，而它在 Windows 上只发 SW_MAXIMIZE——只最大化、不还原，
            // 点第二次没反应。NC 区域的点击若没有元素消费，gpui 会落回 Windows 默认
            // 行为，在最大化/还原之间切换（gpui_platform_windows 对 WM_NCLBUTTONDOWN
            // 的注释明确说明了这一点）。
            .child(
                div()
                    .window_control_area(WindowControlArea::Max)
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(45.0))
                    .h(px(WINDOW_BUTTON_HEIGHT))
                    .self_start()
                    .hover(move |s| s.bg(rgb(pal.card_hover)))
                    .child(crate::icons::icon(
                        if maximized {
                            "window-restore"
                        } else {
                            "window-maximize"
                        },
                        pal.muted,
                        15.0,
                    )),
            )
            .child(widgets::click(
                ctrl("x-mark", pal.fg, pal.danger),
                cx,
                |_this, window, _cx| window.remove_window(),
            ))
    }
}

/// 下载队列聚合：运行中任务数、失败数、加权总进度（专辑按曲目数、单曲按字节）与估算速度。
struct QueueTotals {
    active: usize,
    failed: usize,
    done: f64,
    weight: f64,
    speed: f64,
}

impl QueueTotals {
    fn of(app: &RepriseApp) -> Self {
        let running: Vec<&QueueItem> = app
            .queue
            .iter()
            .filter(|item| item.status == ItemStatus::Running)
            .collect();
        let failed = app
            .queue
            .iter()
            .filter(|item| item.status == ItemStatus::Failed)
            .count();
        let speed: f64 = running
            .iter()
            .map(|item| {
                if item.tracks.is_empty() {
                    item.speed_bps
                } else {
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
                        .sum()
                }
            })
            .sum();
        let mut done = 0.0f64;
        let mut weight = 0.0f64;
        for item in &running {
            if item.album && !item.tracks.is_empty() && item.track_total > 0 {
                let item_done: f64 = item
                    .tracks
                    .values()
                    .map(|track| {
                        if track.result.is_some() {
                            1.0
                        } else if track.total > 0 {
                            (track.done as f64 / track.total as f64).min(1.0)
                        } else {
                            0.0
                        }
                    })
                    .sum();
                done += item_done;
                weight += item.track_total as f64;
            } else if item.bytes_total > 0 {
                done += (item.bytes_done as f64 / item.bytes_total as f64).min(1.0);
                weight += 1.0;
            }
        }
        Self {
            active: running.len(),
            failed,
            done,
            weight,
            speed,
        }
    }
}

impl Render for RepriseApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // 排干 worker 事件与日志 sink；有运行中任务则请求下一帧继续轮询。
        let mut drained = false;
        while let Ok(ev) = self.events_rx.try_recv() {
            self.apply(ev, cx);
            drained = true;
        }
        let mut logs = Vec::new();
        while let Ok(line) = self.logs_rx.try_recv() {
            logs.push(line);
            drained = true;
        }
        if !logs.is_empty() {
            self.append_logs(logs);
        }
        #[cfg(windows)]
        if self.update_player() {
            window.request_animation_frame();
        }
        #[cfg(windows)]
        if self.player_fullscreen_needs_frame() {
            window.request_animation_frame();
        }
        if self.has_activity() || drained || !self.toasts.is_empty() {
            // 有后台活动（搜索/账户/QR/队列）或本帧刚收到事件：请求下一帧继续轮询与重绘。
            window.request_animation_frame();
        }
        if self.acct.apple_otp_focus && self.acct.apple_otp_open {
            self.acct.apple_otp_focus = false;
            let handle = self.acct.apple_2fa.read(cx).focus_handle(cx);
            handle.focus(window, cx);
        }

        let pal = self.pal();
        let mut tab_bar = div()
            .flex()
            .flex_col()
            .w(px(184.0))
            .flex_shrink_0()
            .h_full()
            .px(px(14.0))
            .pb(px(20.0))
            .gap_1()
            .bg(rgb(pal.sidebar))
            .border_r_1()
            .border_color(rgb(pal.border))
            .child(
                div()
                    .flex()
                    .items_center()
                    .px(px(10.0))
                    .gap_2()
                    .h(px(TITLEBAR_HEIGHT))
                    .window_control_area(WindowControlArea::Drag)
                    .child(branding::reprise(38.0))
                    .child(
                        div()
                            .text_size(px(20.0))
                            .font_weight(gpui::FontWeight::BOLD)
                            .child("Reprise"),
                    ),
            );
        let active_jobs = self
            .queue
            .iter()
            .filter(|item| item.status == ItemStatus::Running)
            .count();
        let render_nav_leaf = |tab_bar: gpui::Div,
                               tab: Tab,
                               icon: &'static str,
                               indent: bool,
                               this: &mut RepriseApp,
                               cx: &mut Context<RepriseApp>|
         -> gpui::Div {
            let active = tab == this.tab;
            // 选中态用灰白（card），不用强调色。
            let fg = pal.fg;
            let mut item = div()
                .id(("nav", tab as usize))
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .when(indent, |el| el.pl(px(10.0)))
                .px(px(10.0))
                .h(px(if indent { 36.0 } else { 42.0 }))
                .rounded_lg()
                .cursor_pointer()
                .bg(rgb(if active { pal.card } else { pal.sidebar }))
                .text_color(rgb(fg))
                .hover(move |s| {
                    s.bg(rgb(if active {
                        pal.card
                    } else {
                        pal.card_hover
                    }))
                });
            if indent {
                item = item.text_size(px(15.0)).font_weight(gpui::FontWeight::NORMAL);
            } else {
                item = item
                    .child(crate::icons::icon(icon, fg, 19.0))
                    .text_size(px(18.0))
                    .font_weight(gpui::FontWeight::NORMAL);
            }
            item = item.child(div().flex_1().child(this.t(tab.label())));
            if tab == Tab::DownloadTasks && active_jobs > 0 {
                item = item.child(widgets::badge(
                    pal.card,
                    pal.fg,
                    active_jobs.to_string(),
                ));
            }
            tab_bar.child(widgets::click(item, cx, move |this, _, cx| {
                if this.tab == tab
                    && matches!(tab, Tab::LibraryAlbums | Tab::LibraryTracks)
                {
                    this.library_close_album();
                }
                this.select_tab(tab, cx);
            }))
        };
        for (node_index, node) in NAV.iter().enumerate() {
            match node {
                NavNode::Leaf { tab, icon } => {
                    tab_bar = render_nav_leaf(tab_bar, *tab, icon, false, self, cx);
                }
                NavNode::Parent { icon, children } => {
                    let open = if children.contains(&Tab::LibraryAlbums) {
                        self.nav_library_open
                    } else {
                        self.nav_download_open
                    };
                    let active = children.contains(&self.tab);
                    // 选中态同子项：灰白底、常规字重。
                    let fg = pal.fg;
                    let parent_label = if children.contains(&Tab::LibraryAlbums) {
                        "tab_library"
                    } else {
                        "tab_download"
                    };
                    let parent = div()
                        .id(("nav-parent", node_index as u64))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .px(px(10.0))
                        .h(px(42.0))
                        .rounded_lg()
                        .cursor_pointer()
                        .bg(rgb(if active { pal.card } else { pal.sidebar }))
                        .text_color(rgb(fg))
                        .hover(move |s| {
                            s.bg(rgb(if active {
                                pal.card
                            } else {
                                pal.card_hover
                            }))
                        })
                        .child(crate::icons::icon(icon, fg, 19.0))
                        .child(
                            div()
                                .flex_1()
                                .text_size(px(18.0))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .child(self.t(parent_label)),
                        )
                        // 父项展开指示：右→下。箭头单独负责收展；点击行默认进入第一个子页。
                        .child(widgets::click(
                            div()
                                .id(("nav-parent-chevron", node_index as u64))
                                .flex()
                                .items_center()
                                .justify_center()
                                .size(px(24.0))
                                .rounded_md()
                                .hover(move |s| s.bg(rgb(pal.card_hover)))
                                .child(widgets::reveal_chevron_right(
                                    if open { 1.0 } else { 0.0 },
                                    fg,
                                    15.0,
                                )),
                            cx,
                            move |this, _, cx| {
                                if children.contains(&Tab::LibraryAlbums) {
                                    this.nav_library_open = !this.nav_library_open;
                                } else {
                                    this.nav_download_open = !this.nav_download_open;
                                }
                                cx.notify();
                            },
                        ));
                    tab_bar = tab_bar.child(widgets::click(parent, cx, move |this, _, cx| {
                        // 整行点击：收起态 → 展开并进入第一个子页；展开态 → 收起。
                        if children.contains(&Tab::LibraryAlbums) {
                            if this.nav_library_open {
                                this.nav_library_open = false;
                                cx.notify();
                            } else {
                                this.nav_library_open = true;
                                this.select_tab(children[0], cx);
                            }
                        } else if this.nav_download_open {
                            this.nav_download_open = false;
                            cx.notify();
                        } else {
                            this.nav_download_open = true;
                            this.select_tab(children[0], cx);
                        }
                    }));
                    if open {
                        // 子项包在带左竖线的缩进容器内（参考 gpui-kit Sidebar 演示的层级线）。
                        let mut sub = div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .ml(px(16.0))
                            .border_l_1()
                            .border_color(rgb(pal.border))
                            .pl(px(10.0));
                        for child in children.iter() {
                            sub = render_nav_leaf(sub, *child, "", true, self, cx);
                        }
                        tab_bar = tab_bar.child(sub);
                    }
                }
            }
        }
        tab_bar = tab_bar.child(div().flex_1());
        if let Some(row) = self.view_sidebar_update(pal, cx) {
            tab_bar = tab_bar.child(row);
        }
        if let Some(bar) = self.view_sidebar_progress(pal) {
            tab_bar = tab_bar.child(bar);
        }
        #[cfg(windows)]
        {
            tab_bar = tab_bar.child(div().pt(px(12.0)).child(self.view_sidebar_monitor(pal)));
        }

        let content = match self.tab {
            Tab::LibraryAlbums | Tab::LibraryTracks => {
                self.view_library(
                    f32::from(window.viewport_size().width),
                    f32::from(window.viewport_size().height),
                    window.is_maximized(),
                    window,
                    cx,
                )
            }
            Tab::DownloadSearch => self.view_download(
                f32::from(window.viewport_size().width) - 232.0,
                window,
                cx,
            ),
            Tab::DownloadTasks => self.view_queue(window, cx),
            Tab::DownloadSources => self.view_account(window, cx),
            Tab::Logs => self.view_logs(cx),
            Tab::Settings => self.view_settings(cx),
        };

        // 内容列 = 自绘标题栏 + 页面主体（侧栏保持全高，Spotify 式布局）。
        let mut content_col = div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .child(self.window_titlebar(pal, window.is_maximized(), cx));
        content_col = content_col.child(content);
        #[cfg(windows)]
        if let Some(panel) = self.view_player_panel(
            f32::from(window.viewport_size().width),
            f32::from(window.viewport_size().height),
            cx,
        ) {
            content_col = content_col.child(panel);
        }
        let mut root = div()
            .size_full()
            .relative()
            .flex()
            .bg(rgb(pal.bg))
            .text_color(rgb(pal.fg))
            .font(gpui::Font {
                family: "Inter".into(),
                fallbacks: Some(gpui::FontFallbacks::from_fonts(
                    UI_FONT_FALLBACKS
                        .iter()
                        .map(|name| (*name).to_owned())
                        .collect(),
                )),
                ..Default::default()
            })
            .child(tab_bar)
            .child(content_col);
        #[cfg(windows)]
        if let Some(fullscreen) = self.view_fullscreen_player(
            f32::from(window.viewport_size().width),
            f32::from(window.viewport_size().height),
            window,
            cx,
        ) {
            root = root.child(fullscreen);
        }
        if self.modal.is_some() {
            root = root.child(self.render_modal(cx));
        }
        if let Some(modal) = self.render_library_edit_modal(cx) {
            root = root.child(modal);
        }
        if let Some(modal) = self.render_library_batch_edit_modal(cx) {
            root = root.child(modal);
        }
        if let Some(modal) = self.render_mb_modal(window, cx) {
            root = root.child(modal);
        }
        if let Some(modal) = self.render_loudness_modal(cx) {
            root = root.child(modal);
        }
        if let Some(modal) = self.render_delete_modal(cx) {
            root = root.child(modal);
        }
        if self.acct.apple_otp_open {
            root = root.child(self.render_apple_otp_modal(cx));
        }
        if let Some(confirm) = self.render_device_confirm(cx) {
            root = root.child(confirm);
        }
        if let Some(menu) = self.dropdown_overlay(cx) {
            root = root.child(menu);
        }
        if let Some(menu) = self.render_roots_menu_overlay(cx) {
            root = root.child(menu);
        }
        if let Some(menu) = self.render_log_filter_menu_overlay(cx) {
            root = root.child(menu);
        }
        if let Some(menu) = self.render_device_menu_overlay(cx) {
            root = root.child(menu);
        }
        if let Some(menu) = self.render_sort_menu_overlay(cx) {
            root = root.child(menu);
        }
        if let Some(menu) = self.render_track_menu(cx) {
            root = root.child(menu);
        }
        if let Some(menu) = self.render_album_wall_menu(cx) {
            root = root.child(menu);
        }
        if let Some(dialog) = self.render_dialog(cx) {
            root = root.child(dialog);
        }
        if let Some(toasts) = self.render_toasts(cx) {
            root = root.child(toasts);
        }
        root
    }
}

/// UI 字体：内置 Inter（OFL-1.1，仅拉丁/数字），中文回退 Windows 系统雅黑。
/// 等宽场景（日志/版本号/错误详情）仍用系统 Consolas。
const UI_FONT_FALLBACKS: &[&str] = &["Microsoft YaHei UI", "Microsoft YaHei"];

fn main() {
    application().run(|cx: &mut App| {
        let fonts = [
            include_bytes!("../../../assets/fonts/Inter-Regular.ttf").as_slice(),
            include_bytes!("../../../assets/fonts/Inter-SemiBold.ttf").as_slice(),
            include_bytes!("../../../assets/fonts/Inter-Bold.ttf").as_slice(),
        ]
        .into_iter()
        .map(std::borrow::Cow::Borrowed)
        .collect();
        if let Err(error) = cx.text_system().add_fonts(fonts) {
            eprintln!("failed to register bundled fonts: {error}");
        }
        search_input::bind_keys(cx);
        let bounds = Bounds::centered(None, size(px(1180.), px(780.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(680.), px(460.))),
                titlebar: Some(TitlebarOptions {
                    title: Some("Reprise".into()),
                    // 无框窗口：隐藏系统标题栏（图标+应用名），改用应用内自绘标题栏。
                    appears_transparent: true,
                    ..Default::default()
                }),
                ..Default::default()
            },
            |window, cx| cx.new(|cx| RepriseApp::new(window, cx)),
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}

/// 从内嵌 ICO 设置窗口大/小图标（任务栏/Alt-Tab）。
///
/// 背景：
/// 1. 链接时 MinGW ld 合并 `.rsrc` 报 `multiple non-default manifests`（gpui manifest 与
///    MinGW default-manifest 冲突），winres 嵌入的 exe 图标资源被丢弃；GPUI 的
///    `load_icon()` 按 exe 资源 ID 1 加载图标失败（HICON 为空）。
/// 2. 本 ICO 的各帧是 PNG 压缩格式；`CreateIconFromResourceEx` 对 PNG 帧支持不可靠，
///    因此把内嵌 ICO 写到临时文件再用 `LoadImageW(LR_LOADFROMFILE)` 加载（支持 PNG 帧与
///    按尺寸选帧），并同时设置窗口图标（WM_SETICON）与窗口类图标（SetClassLongPtr）。
#[cfg(windows)]
fn apply_window_icon(window: &Window) {
    use raw_window_handle::RawWindowHandle;
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        GCLP_HICON, GCLP_HICONSM, GetSystemMetrics, ICON_BIG, ICON_SMALL, IMAGE_ICON,
        LR_LOADFROMFILE, LoadImageW, SM_CXICON, SM_CXSMICON, SM_CYICON, SM_CYSMICON, SendMessageW,
        SetClassLongPtrW, WM_SETICON,
    };

    const ICO: &[u8] = include_bytes!("../../../assets/branding/reprise-icon.ico");

    let Ok(handle) = raw_window_handle::HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(win32) = handle.as_raw() else {
        return;
    };
    let hwnd = HWND(win32.hwnd.get() as *mut core::ffi::c_void);

    // LoadImageW(LR_LOADFROMFILE) 需要磁盘路径：把内嵌 ICO 写到一个临时文件。
    let icon_path = std::env::temp_dir().join("reprise-gui-icon.ico");
    if std::fs::write(&icon_path, ICO).is_err() {
        return;
    }
    let wide: Vec<u16> = icon_path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let name = windows::core::PCWSTR(wide.as_ptr());
        for (which, cx_metric, cy_metric, class_index) in [
            (ICON_BIG, SM_CXICON, SM_CYICON, GCLP_HICON),
            (ICON_SMALL, SM_CXSMICON, SM_CYSMICON, GCLP_HICONSM),
        ] {
            let cx = GetSystemMetrics(cx_metric);
            let cy = GetSystemMetrics(cy_metric);
            let Ok(handle) = LoadImageW(None, name, IMAGE_ICON, cx, cy, LR_LOADFROMFILE) else {
                continue;
            };
            let hicon = handle.0 as isize;
            SendMessageW(
                hwnd,
                WM_SETICON,
                Some(WPARAM(which as usize)),
                Some(LPARAM(hicon)),
            );
            SetClassLongPtrW(hwnd, class_index, hicon);
        }
    }
}

#[cfg(not(windows))]
fn apply_window_icon(_window: &Window) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_icon_asset_is_valid_ico() {
        const ICO: &[u8] = include_bytes!("../../../assets/branding/reprise-icon.ico");
        assert!(ICO.len() > 6);
        // ICO 头：reserved=0, type=1, count>0。
        assert_eq!(&ICO[..4], &[0, 0, 1, 0]);
        let count = u16::from_le_bytes([ICO[4], ICO[5]]);
        assert!(count > 0);
    }

    #[test]
    fn normalizes_apple_chain_aliases() {
        let chain = vec![
            "lossless".to_owned(),
            "hi_res_lossless".to_owned(),
            "alac".to_owned(),
            "empty".to_owned(),
        ];
        assert_eq!(
            apple_chain_priority(&chain),
            vec!["alac".to_owned(), "hi-res".to_owned(), "empty".to_owned()]
        );
        assert_eq!(apple_chain_priority(&[]), vec!["alac".to_owned()]);
        assert_eq!(
            apple_chain_priority(&["hi-res-192".into(), "hi-res-96".into(), "lossless-48".into()]),
            vec!["hi-res-192".to_owned(), "hi-res-96".to_owned(), "lossless-48".to_owned()]
        );
    }

    #[test]
    fn cover_urls_request_larger_images() {
        assert_eq!(
            cover_request_url("https://is1-ssl.mzstatic.com/image/thumb/x/100x100bb.jpg"),
            "https://is1-ssl.mzstatic.com/image/thumb/x/300x300bb.jpg"
        );
        assert_eq!(
            cover_request_url("http://p1.music.126.net/x.jpg?param=130y130"),
            "http://p1.music.126.net/x.jpg?param=300y300"
        );
        assert_eq!(
            cover_request_url("https://static.qobuz.com/images/covers/x_230.jpg"),
            "https://static.qobuz.com/images/covers/x_600.jpg"
        );
        assert_eq!(
            cover_request_url("https://example.com/a.jpg"),
            "https://example.com/a.jpg"
        );
    }

    #[test]
    fn detects_cover_formats() {
        assert_eq!(
            detect_image_format(b"\x89PNG\r\n\x1a\nrest"),
            Some(gpui::ImageFormat::Png)
        );
        assert_eq!(
            detect_image_format(&[0xFF, 0xD8, 0xFF, 0xE0]),
            Some(gpui::ImageFormat::Jpeg)
        );
        assert_eq!(detect_image_format(b"not an image"), None);
    }
}
