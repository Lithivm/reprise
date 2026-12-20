//! reprised 桌面应用（GPUI 薄壳）。
//!
//! 构建前置（实测见 TODO.md 阶段 8「gpui 工具链探针」）：
//! - `GPUI_FXC_PATH` 指向 Windows SDK 的 `fxc.exe`；
//! - PATH 里有 WinLibs mingw64 的 `windres`/`gcc`（embed-resource 编译窗口 manifest 用）。
//!
//! 模块划分：本文件只有外壳（tab/状态/worker 事件泵）；五个视图在 view_*.rs，
//! 均为 `impl RepriseApp` 块，保持「GUI 薄壳、业务在 runtime」。

mod i18n;
mod icons;
mod search_input;
mod settings;
mod view_account;
mod view_download;
mod view_logs;
mod view_queue;
mod view_settings;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::{
    div, px, rgb, size, prelude::*, App, Bounds, Context, Entity, IntoElement, ParentElement,
    Render, SharedString, Styled, TitlebarOptions, Window, WindowBounds, WindowOptions,
};
use gpui_platform::application;
use i18n::Lang;
use search_input::TextInput;
use settings::{Settings, CONFIG_PATH};

use reprise_net::{HttpAll, UreqClient};
use reprise_runtime::orchestrate::{
    self, DownloadJob, NeteaseJob, NeteaseOptions, ProgressEvent, ProgressFn, QobuzJob,
    QobuzOptions, QobuzTarget,
};
use reprise_runtime::sources::naming::NamingTemplates;
use reprise_runtime::sources::netease::link::ResourceKind;
use reprise_runtime::sources::netease::session::Session;
use reprise_runtime::sources::netease::{ClientOptions, NeteaseClient};
use reprise_runtime::sources::netease::client::QrState;
use reprise_runtime::sources::qobuz::{QobuzClient, QobuzSession};
use reprise_runtime::sources::search::{self, SearchHit, SearchOptions, SourceResult};
use reprise_runtime::sources::Source;

/// 左侧 tab 顺序即定稿顺序。
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Download,
    Queue,
    Account,
    Logs,
    Settings,
}

pub const TABS: [(Tab, &str, &str); 5] = [
    (Tab::Download, "tab_download", "arrow-down-tray"),
    (Tab::Queue, "tab_queue", "queue-list"),
    (Tab::Account, "tab_account", "user-circle"),
    (Tab::Logs, "tab_logs", "document-text"),
    (Tab::Settings, "tab_settings", "cog-6-tooth"),
];

/// 深/浅主题调色板（system 暂回落 dark，跟随系统检测待补）。
pub struct Palette {
    pub bg: u32,
    pub card: u32,
    pub card_hover: u32,
    pub fg: u32,
    pub muted: u32,
    pub accent: u32,
    pub ok: u32,
    pub danger: u32,
    pub danger_bg: u32,
}

impl Palette {
    pub fn for_theme(theme: &str) -> Self {
        if theme == "light" {
            Palette {
                bg: 0xf5f5f5,
                card: 0xffffff,
                card_hover: 0xe8e8e8,
                fg: 0x1a1a1a,
                muted: 0x6a6a6a,
                accent: 0x2f6f3f,
                ok: 0x2f6f3f,
                danger: 0x8a2f2f,
                danger_bg: 0xf3dcdc,
            }
        } else {
            Palette {
                bg: 0x181818,
                card: 0x222222,
                card_hover: 0x2f2f2f,
                fg: 0xe0e0e0,
                muted: 0x9a9a9a,
                accent: 0x2f6f3f,
                ok: 0x2f6f3f,
                danger: 0x8a2f2f,
                danger_bg: 0x3a2222,
            }
        }
    }
}

/// 队列任务的可重建参数（Apple 入队待账户接线，本刀不含）。
#[derive(Clone)]
pub enum JobParams {
    Qobuz {
        target: QobuzTarget,
        quality: String,
        out_dir: String,
        embed_cover: bool,
    },
    Netease {
        target: String,
        quality_priority: Option<String>,
        out_dir: String,
        embed_cover: bool,
        write_lyrics: bool,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ItemStatus {
    Running,
    Done,
    Failed,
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
    pub speed_bps: f64,
    pub error: Option<String>,
    pub out_paths: Vec<String>,
}

/// 下载模态：源锁定的 hit + 临时质量链 + 并发选择。
pub struct ModalState {
    pub hit: SearchHit,
    pub chain: Vec<String>,
    pub concurrency: u8,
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

pub struct AccountState {
    pub expanded: [bool; 3],
    pub apple_email: Entity<TextInput>,
    pub apple_pwd: Entity<TextInput>,
    pub apple_2fa: Entity<TextInput>,
    /// 2FA 回调槽：login 回调轮询此处等用户填码。
    pub otp_slot: Arc<Mutex<Option<String>>>,
    pub qobuz_email: Entity<TextInput>,
    pub qobuz_pwd: Entity<TextInput>,
    pub qr: Option<QrSession>,
    /// 每源状态文案（登录/测试连接结果）。
    pub status: [String; 3],
    pub busy: [bool; 3],
}

/// worker 线程 → UI 的事件。
pub enum UiEvent {
    SearchDone(Vec<SourceResult>),
    Progress { idx: usize, event: ProgressEvent },
    Done {
        idx: usize,
        files: Vec<String>,
        errors: Vec<String>,
        skipped: usize,
    },
    /// 账户操作结果（idx = 源序号 0 Apple / 1 Qobuz / 2 网易云）。
    AcctMsg { idx: usize, msg: String },
    /// 网易云 QR 状态轮询更新。
    QrStatus(QrStatus),
    /// 网易云 QR 初始化（key + 模块矩阵）。
    QrInit { key: String, width: usize, cells: Vec<bool> },
}

/// 全局状态（阶段 7）。
pub struct RepriseApp {
    pub tab: Tab,
    pub input: Entity<TextInput>,
    /// [Apple, Qobuz, 网易云] 搜索源开关。
    pub sources: [bool; 3],
    pub searching: bool,
    pub results: Vec<SourceResult>,
    /// 展开的结果卡片（分组键）。
    pub expanded: Option<String>,
    pub queue: Vec<QueueItem>,
    pub events_rx: Receiver<UiEvent>,
    pub events_tx: Sender<UiEvent>,
    pub logs_rx: Receiver<reprise_net::log::LogRecord>,
    pub settings: Settings,
    pub editing: Settings,
    /// 设置页字符串字段的编辑实体（保存时读回 editing）。
    pub edit_out: Entity<TextInput>,
    pub edit_proxy: Entity<TextInput>,
    pub edit_name_tpl: Entity<TextInput>,
    pub edit_dir_tpl: Entity<TextInput>,
    /// 日志缓冲（ring，最多 500 行）。
    pub logs: Vec<reprise_net::log::LogRecord>,
    pub modal: Option<ModalState>,
    pub acct: AccountState,
    /// 打开的下拉（模态并发/设置下拉共用一个槽）。
    pub open_drop: Option<String>,
}

impl RepriseApp {
    fn new(cx: &mut Context<Self>) -> Self {
        let (tx, rx) = mpsc::channel();
        let (log_tx, log_rx) = mpsc::channel();
        reprise_net::log::add_log_sink(Arc::new(move |line| {
            let _ = log_tx.send(line);
        }));
        let settings = Settings::load(Path::new(CONFIG_PATH));
        Self {
            tab: Tab::Download,
            input: cx.new(|cx| TextInput::new(cx)),
            sources: [true, true, true],
            searching: false,
            results: Vec::new(),
            expanded: None,
            queue: Vec::new(),
            events_rx: rx,
            events_tx: tx,
            logs_rx: log_rx,
            settings: settings.clone(),
            editing: settings.clone(),
            edit_out: cx.new(|cx| { let mut t = TextInput::new(cx); t.set_content(&settings.out_dir); t }),
            edit_proxy: cx.new(|cx| { let mut t = TextInput::new(cx); t.set_content(&settings.proxy); t }),
            edit_name_tpl: cx.new(|cx| { let mut t = TextInput::new(cx); t.set_content(&settings.name_template); t }),
            edit_dir_tpl: cx.new(|cx| { let mut t = TextInput::new(cx); t.set_content(&settings.dir_template); t }),
            logs: Vec::new(),
            modal: None,
            acct: AccountState {
                expanded: [false, false, false],
                apple_email: cx.new(|cx| TextInput::new(cx)),
                apple_pwd: cx.new(|cx| TextInput::new(cx)),
                apple_2fa: cx.new(|cx| TextInput::new(cx)),
                otp_slot: Arc::new(Mutex::new(None)),
                qobuz_email: cx.new(|cx| TextInput::new(cx)),
                qobuz_pwd: cx.new(|cx| TextInput::new(cx)),
                qr: None,
                status: [String::new(), String::new(), String::new()],
                busy: [false, false, false],
            },
            open_drop: None,
        }
    }

    pub fn lang(&self) -> Lang {
        Lang::from_str(&self.settings.language)
    }
    pub fn t(&self, key: &str) -> &'static str {
        i18n::t(self.lang(), key)
    }
    pub fn pal(&self) -> Palette {
        Palette::for_theme(&self.settings.theme)
    }

    pub fn start_search(&mut self, cx: &mut Context<Self>) {
        let query = self.input.update(cx, |t, _| t.content());
        if query.trim().is_empty() {
            return;
        }
        self.searching = true;
        self.results.clear();
        self.expanded = None;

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
        if sources.is_empty() {
            self.searching = false;
            return;
        }

        let http: Arc<dyn HttpAll> = Arc::new(UreqClient::new());
        let qobuz = qobuz_app_client(http.clone());
        let netease = NeteaseClient::new(
            http.clone(),
            Session::load(Path::new("state")).unwrap_or_default(),
            ClientOptions::default(),
        );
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
                },
            );
            let _ = tx.send(UiEvent::SearchDone(results));
        });
    }

    /// 入队：质量链来自模态（临时），其余选项来自已保存设置。
    pub fn queue_hit(&mut self, hit: &SearchHit, chain: &[String]) {
        let s = &self.settings;
        let params = match hit.source {
            Source::Qobuz => {
                let Ok(id) = hit.source_id.parse::<i64>() else {
                    return;
                };
                JobParams::Qobuz {
                    target: QobuzTarget::Track(id),
                    quality: chain.first().cloned().unwrap_or_else(|| "best".into()),
                    out_dir: s.out_dir.clone(),
                    embed_cover: s.embed_cover,
                }
            }
            Source::Netease => JobParams::Netease {
                target: hit.source_id.clone(),
                quality_priority: if chain.is_empty() {
                    None
                } else {
                    Some(chain.join(","))
                },
                out_dir: s.out_dir.clone(),
                embed_cover: s.embed_cover,
                write_lyrics: s.fetch_lyrics,
            },
            // Apple 排队待账户页接线（需登录会话）。
            Source::Apple => return,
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
            speed_bps: 0.0,
            error: None,
            out_paths: Vec::new(),
        });
        spawn_worker(idx, self.queue[idx].params.clone(), self.events_tx.clone());
    }

    pub fn apply(&mut self, event: UiEvent, _cx: &mut Context<Self>) {
        match event {
            UiEvent::SearchDone(results) => {
                self.results = results;
                self.searching = false;
            }
            UiEvent::Progress { idx, event } => {
                let Some(item) = self.queue.get_mut(idx) else {
                    return;
                };
                match event {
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
            UiEvent::AcctMsg { idx, msg } => {
                self.acct.status[idx] = msg;
                self.acct.busy[idx] = false;
            }
            UiEvent::QrStatus(status) => {
                if let Some(qr) = self.acct.qr.as_mut() {
                    qr.status = status;
                }
            }
            UiEvent::QrInit { key, width, cells } => {
                self.acct.qr = Some(QrSession {
                    key: key.clone(),
                    width,
                    cells,
                    status: QrStatus::Waiting,
                });
                // 轮询线程：每 2s 查一次扫码状态，确认/过期即停。
                let tx = self.events_tx.clone();
                std::thread::spawn(move || loop {
                    std::thread::sleep(Duration::from_secs(2));
                    let client = NeteaseClient::new(
                        Arc::new(UreqClient::new()),
                        Session::load(Path::new("state")).unwrap_or_default(),
                        ClientOptions::default(),
                    );
                    let qs = match client.qr_login_check(&key) {
                        Ok(QrState::Waiting) => QrStatus::Waiting,
                        Ok(QrState::Scanned { .. }) => QrStatus::Scanned,
                        Ok(QrState::Confirmed) => QrStatus::Confirmed,
                        Ok(QrState::Expired) => QrStatus::Expired,
                        Ok(QrState::Other { .. }) => QrStatus::Waiting,
                        Err(_) => QrStatus::Expired,
                    };
                    let stop = matches!(qs, QrStatus::Confirmed | QrStatus::Expired);
                    let _ = tx.send(UiEvent::QrStatus(qs));
                    if stop {
                        break;
                    }
                });
            }
        }
    }

    /// 打开文件所在目录（Windows explorer）。
    pub fn open_location(path: &str) {
        let dir = Path::new(path);
        let dir = dir.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(dir);
        let _ = Command::new("explorer").arg(dir).spawn();
    }
}

/// 仅含 app 凭据的 Qobuz 客户端（未登录；凭据缺失返回 None）。
fn qobuz_app_client(http: Arc<dyn HttpAll>) -> Option<QobuzClient> {
    let id = std::env::var("QOBUZ_APP_ID").unwrap_or_default();
    let secret = std::env::var("QOBUZ_APP_SECRET").unwrap_or_default();
    if id.is_empty() || secret.is_empty() {
        return None;
    }
    QobuzClient::new(http, QobuzSession::unauthenticated(id, secret)).ok()
}

/// worker：构造客户端 + 调统一编排层；进度/结果经 mpsc 回 UI。
pub fn spawn_worker(idx: usize, params: JobParams, tx: Sender<UiEvent>) {
    std::thread::spawn(move || {
        let progress: ProgressFn = {
            let tx = tx.clone();
            Arc::new(move |event: ProgressEvent| {
                let _ = tx.send(UiEvent::Progress { idx, event });
            })
        };
        let http: Arc<dyn HttpAll> = Arc::new(UreqClient::new());
        let outcome = match params {
            JobParams::Qobuz {
                target,
                quality,
                out_dir,
                embed_cover,
            } => {
                let id = std::env::var("QOBUZ_APP_ID").unwrap_or_default();
                let secret = std::env::var("QOBUZ_APP_SECRET").unwrap_or_default();
                if id.is_empty() || secret.is_empty() {
                    let _ = tx.send(UiEvent::Done {
                        idx,
                        files: Vec::new(),
                        errors: vec!["Qobuz app credentials missing (QOBUZ_APP_ID/QOBUZ_APP_SECRET)".to_owned()],
                        skipped: 0,
                    });
                    return;
                }
                let client = match QobuzClient::new(http.clone(), QobuzSession::unauthenticated(id, secret)) {
                    Ok(c) => c,
                    Err(e) => {
                        let _ = tx.send(UiEvent::Done {
                            idx,
                            files: Vec::new(),
                            errors: vec![e.to_string()],
                            skipped: 0,
                        });
                        return;
                    }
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
                            naming: NamingTemplates {
                                name_template: None,
                                dir_template: None,
                            },
                        },
                    }),
                    Some(progress),
                )
            }
            JobParams::Netease {
                target,
                quality_priority,
                out_dir,
                embed_cover,
                write_lyrics,
            } => {
                let client = NeteaseClient::new(
                    http.clone(),
                    Session::load(Path::new("state")).unwrap_or_default(),
                    ClientOptions::default(),
                );
                orchestrate::download(
                    DownloadJob::Netease(NeteaseJob {
                        client,
                        http: http.clone(),
                        target,
                        bare_id_kind: ResourceKind::Song,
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
                    files: o.files.iter().map(|f| f.path.display().to_string()).collect(),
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
        if self.queue.iter().any(|q| q.status == ItemStatus::Running) {
            window.request_animation_frame();
        } else if drained {
            // 收尾后再请求一帧，确保终态渲染。
            window.request_animation_frame();
        }

        let pal = self.pal();
        let tab_bar = div()
            .flex()
            .flex_col()
            .w(px(160.0))
            .p(px(8.0))
            .gap_2()
            .children(TABS.map(|(t, label, icon)| {
                let active = t == self.tab;
                let fg = if active { pal.fg } else { pal.muted };
                let mut item = div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded_md()
                    .cursor_pointer()
                    .bg(rgb(if active { pal.card_hover } else { pal.bg }))
                    .text_color(rgb(fg))
                    .child(crate::icons::icon(icon, fg, 16.0))
                    .child(SharedString::from(self.t(label)));
                item.interactivity().on_mouse_down(gpui::MouseButton::Left, cx.listener(move |this, _, _, _| {
                    this.tab = t;
                    reprise_net::log::get_logger("gui").info(&format!("ui click tab {}", t as u8));
                }));
                item
            }));

        let content = match self.tab {
            Tab::Download => self.view_download(cx),
            Tab::Queue => self.view_queue(cx),
            Tab::Account => self.view_account(cx),
            Tab::Logs => self.view_logs(cx),
            Tab::Settings => self.view_settings(cx),
        };

        let mut root = div()
            .size_full()
            .relative()
            .flex()
            .bg(rgb(pal.bg))
            .text_color(rgb(pal.fg))
            .on_mouse_down(gpui::MouseButton::Left, cx.listener(|_, _, _, cx| {
                // 鼠标监听不会自动 notify：任何按下都标脏重绘，覆盖所有按钮动作。
                cx.notify();
            }))
            .child(tab_bar)
            .child(content);
        if self.modal.is_some() {
            root = root.child(self.render_modal(cx));
        }
        root
    }
}

fn main() {
    application().run(|cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(1280.), px(800.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("reprised".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            |_, cx| cx.new(RepriseApp::new),
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}