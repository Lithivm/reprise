//! reprised 桌面应用（GPUI 薄壳）。
//!
//! 构建前置（实测见 TODO.md 阶段 8「gpui 工具链探针」）：
//! - `GPUI_FXC_PATH` 指向 Windows SDK 的 `fxc.exe`；
//! - PATH 里有 WinLibs mingw64 的 `windres`/`gcc`（embed-resource 编译窗口 manifest 用）。

mod search_input;

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::Instant;

use gpui::{
    div, px, rgb, size, prelude::*, App, Bounds, Context, Entity, IntoElement, ParentElement,
    Render, SharedString, Styled, TitlebarOptions, Window, WindowBounds, WindowOptions,
};
use gpui_platform::application;
use search_input::TextInput;

use reprise_net::{HttpAll, UreqClient};
use reprise_runtime::orchestrate::{
    self, DownloadJob, NeteaseJob, NeteaseOptions, ProgressEvent, ProgressFn, QobuzJob,
    QobuzOptions, QobuzTarget,
};
use reprise_runtime::sources::naming::NamingTemplates;
use reprise_runtime::sources::netease::link::ResourceKind;
use reprise_runtime::sources::netease::session::Session;
use reprise_runtime::sources::netease::{ClientOptions, NeteaseClient};
use reprise_runtime::sources::qobuz::{QobuzClient, QobuzSession};
use reprise_runtime::sources::search::{self, SearchHit, SearchOptions, SourceResult};
use reprise_runtime::sources::Source;

/// 左侧 tab 顺序即定稿顺序。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Download,
    Queue,
    Account,
    Logs,
    Settings,
}

const TABS: [(Tab, &str); 5] = [
    (Tab::Download, "下载"),
    (Tab::Queue, "队列"),
    (Tab::Account, "账户"),
    (Tab::Logs, "日志"),
    (Tab::Settings, "设置"),
];

/// 队列任务的可重建参数（Apple 排队待账户页接线，本刀不含）。
#[derive(Clone)]
enum JobParams {
    Qobuz { target: QobuzTarget, quality: String },
    Netease { target: String },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ItemStatus {
    Running,
    Done,
    Failed,
}

struct QueueItem {
    params: JobParams,
    label: String,
    source: Source,
    status: ItemStatus,
    bytes_done: u64,
    bytes_total: u64,
    /// 最近一次字节采样（算速度用）。
    sample: Option<(u64, Instant)>,
    speed_bps: f64,
    error: Option<String>,
    out_paths: Vec<String>,
}

/// worker 线程 → UI 的事件。
enum UiEvent {
    SearchDone(Vec<SourceResult>),
    Progress { idx: usize, event: ProgressEvent },
    Done {
        idx: usize,
        files: Vec<String>,
        errors: Vec<String>,
        skipped: usize,
    },
}

/// 全局状态（阶段 7 逐步填充：设置/账户/日志等）。
struct RepriseApp {
    tab: Tab,
    input: Entity<TextInput>,
    /// [Apple, Qobuz, 网易云] 搜索源开关。
    sources: [bool; 3],
    searching: bool,
    results: Vec<SourceResult>,
    queue: Vec<QueueItem>,
    events_rx: Receiver<UiEvent>,
    events_tx: Sender<UiEvent>,
}

impl RepriseApp {
    fn new(cx: &mut Context<Self>) -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            tab: Tab::Download,
            input: cx.new(|cx| TextInput::new(cx)),
            sources: [true, true, true],
            searching: false,
            results: Vec::new(),
            queue: Vec::new(),
            events_rx: rx,
            events_tx: tx,
        }
    }

    fn start_search(&mut self, cx: &mut Context<Self>) {
        let query = self.input.update(cx, |t, _| t.content());
        if query.trim().is_empty() {
            return;
        }
        self.searching = true;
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

    fn queue_hit(&mut self, hit: &SearchHit) {
        let params = match hit.source {
            Source::Qobuz => {
                let Ok(id) = hit.source_id.parse::<i64>() else {
                    return;
                };
                JobParams::Qobuz {
                    target: QobuzTarget::Track(id),
                    quality: "best".to_owned(),
                }
            }
            Source::Netease => JobParams::Netease {
                target: hit.source_id.clone(),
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

    fn apply(&mut self, event: UiEvent) {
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
                let Some(item) = self.queue.get_mut(idx) else {
                    return;
                };
                item.out_paths.extend(files);
                if !errors.is_empty() {
                    item.status = ItemStatus::Failed;
                    item.error = Some(errors.join("; "));
                } else if skipped > 0 && item.out_paths.is_empty() {
                    item.status = ItemStatus::Done;
                    item.error = Some("已跳过（文件存在）".to_owned());
                } else {
                    item.status = ItemStatus::Done;
                }
            }
        }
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
fn spawn_worker(idx: usize, params: JobParams, tx: Sender<UiEvent>) {
    std::thread::spawn(move || {
        let progress: ProgressFn = {
            let tx = tx.clone();
            Arc::new(move |event: ProgressEvent| {
                let _ = tx.send(UiEvent::Progress { idx, event });
            })
        };
        let http: Arc<dyn HttpAll> = Arc::new(UreqClient::new());
        let outcome = match params {
            JobParams::Qobuz { target, quality } => {
                let id = std::env::var("QOBUZ_APP_ID").unwrap_or_default();
                let secret = std::env::var("QOBUZ_APP_SECRET").unwrap_or_default();
                if id.is_empty() || secret.is_empty() {
                    let _ = tx.send(UiEvent::Done {
                        idx,
                        files: Vec::new(),
                        errors: vec!["Qobuz app 凭据缺失（QOBUZ_APP_ID/QOBUZ_APP_SECRET）".to_owned()],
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
                            out_dir: PathBuf::from("downloads"),
                            quality,
                            overwrite: true,
                            embed_cover: true,
                            naming: NamingTemplates {
                                name_template: None,
                                dir_template: None,
                            },
                        },
                    }),
                    Some(progress),
                )
            }
            JobParams::Netease { target } => {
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
                            out_dir: PathBuf::from("downloads"),
                            level: "lossless".to_owned(),
                            quality_priority: None,
                            overwrite: true,
                            embed_cover: true,
                            write_lyrics: true,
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

fn fmt_speed(bps: f64) -> String {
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
        // 排干 worker 事件；有运行中任务则请求下一帧继续轮询。
        let mut drained = false;
        while let Ok(ev) = self.events_rx.try_recv() {
            self.apply(ev);
            drained = true;
        }
        if drained && !self.queue.iter().any(|q| q.status == ItemStatus::Running) {
            // 收尾后再请求一帧，确保终态渲染。
            window.request_animation_frame();
        }
        if self.queue.iter().any(|q| q.status == ItemStatus::Running) {
            window.request_animation_frame();
        }

        let tab_bar = div()
            .flex()
            .flex_col()
            .w(px(160.0))
            .p(px(8.0))
            .gap_2()
            .children(TABS.map(|(t, label)| {
                let active = t == self.tab;
                let mut item = div()
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded_md()
                    .cursor_pointer()
                    .bg(if active { rgb(0x2f2f2f) } else { rgb(0x181818) })
                    .text_color(rgb(if active { 0xffffff } else { 0x9a9a9a }))
                    .child(SharedString::from(label));
                item.interactivity().on_click(cx.listener(move |this, _, _, _| this.tab = t));
                item
            }));

        let content = match self.tab {
            Tab::Download => self.render_download(cx),
            Tab::Queue => self.render_queue(cx),
            Tab::Account => placeholder("账户：三源卡片 + 登录/2FA/二维码 + 测试连接（待建）"),
            Tab::Logs => placeholder("日志：stderr logger 接入（待建）"),
            Tab::Settings => placeholder("设置：主题/语言/并发/输出目录/质量偏好链（待建）"),
        };

        div()
            .size_full()
            .flex()
            .bg(rgb(0x181818))
            .text_color(rgb(0xe0e0e0))
            .child(tab_bar)
            .child(content)
    }
}

fn placeholder(text: &str) -> gpui::Div {
    div()
        .flex_1()
        .p(px(16.0))
        .child(div().text_2xl().child(SharedString::from(text)))
}

impl RepriseApp {
    fn render_download(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let search_btn = {
            let mut btn = div()
                .px(px(12.0))
                .py(px(6.0))
                .rounded_md()
                .cursor_pointer()
                .bg(rgb(0x3a3a3a))
                .text_color(rgb(0xffffff))
                .child("搜索");
            btn.interactivity()
                .on_click(cx.listener(|this, _, _, cx| this.start_search(cx)));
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
                        .bg(if self.sources[i] { rgb(0x2f6f3f) } else { rgb(0x2a2a2a) })
                        .child(*name);
                    chip.interactivity().on_click(cx.listener(move |this, _, _, _| {
                        this.sources[i] = !this.sources[i];
                    }));
                    chip
                }),
        );

        let results = div().flex().flex_col().gap_2().children(self.results.iter().map(|sr| {
            let header = format!(
                "{}（{}）{}",
                sr.source,
                sr.hits.len(),
                sr.error.as_deref().map(|e| format!(" — {e}")).unwrap_or_default()
            );
            let mut col = div().flex().flex_col().gap_1().child(
                div().text_sm().text_color(rgb(0x9a9a9a)).child(header),
            );
            col = col.children(sr.hits.iter().take(10).map(|hit: &SearchHit| {
                let hit = hit.clone();
                let mut row = div()
                    .flex()
                    .flex_row()
                    .justify_between()
                    .px(px(8.0))
                    .py(px(4.0))
                    .rounded_md()
                    .bg(rgb(0x222222))
                    .child(format!("{} — {} · {}", hit.title, hit.artist, hit.album));
                row.interactivity().on_click(cx.listener(move |this, _, _, _| {
                    this.queue_hit(&hit);
                }));
                row
            }));
            col
        }));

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
                    .child(self.input.clone())
                    .child(search_btn),
            )
            .child(chips)
            .child(if self.searching {
                div().text_2xl().child("搜索中…")
            } else {
                results
            })
    }

    fn render_queue(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let rows = div().flex().flex_col().gap_2().children(self.queue.iter().enumerate().map(
            |(_idx, item)| {
                let pct = if item.bytes_total > 0 {
                    (item.bytes_done as f64 / item.bytes_total as f64).min(1.0)
                } else {
                    0.0
                };
                let status_text = match item.status {
                    ItemStatus::Running => format!(
                        "{}{} {}",
                        if item.speed_bps > 0.0 {
                            format!("{} · ", fmt_speed(item.speed_bps))
                        } else {
                            String::new()
                        },
                        format!("{}%", (pct * 100.0) as u32),
                        item.error.clone().unwrap_or_default()
                    ),
                    ItemStatus::Done => format!("完成 → {}", item.out_paths.first().cloned().unwrap_or_default()),
                    ItemStatus::Failed => format!("失败：{}", item.error.clone().unwrap_or_default()),
                };
                let bar_color = match item.status {
                    ItemStatus::Failed => rgb(0x8a2f2f),
                    ItemStatus::Done => rgb(0x2f6f3f),
                    ItemStatus::Running => rgb(0x3f6f8f),
                };
                let mut card = div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p(px(8.0))
                    .rounded_md()
                    .bg(if item.status == ItemStatus::Failed { rgb(0x3a2222) } else { rgb(0x222222) })
                    .child(div().child(format!("{} · {}", item.source, item.label)))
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
                                    .bg(rgb(0x333333))
                                    .child(
                                        div()
                                            .h(px(8.0))
                                            .rounded_full()
                                            .w(px((240.0 * pct) as f32))
                                            .bg(bar_color),
                                    ),
                            )
                            .child(div().text_sm().child(status_text)),
                    );
                if item.status == ItemStatus::Failed {
                    let mut retry = div()
                        .px(px(10.0))
                        .py(px(4.0))
                        .rounded_md()
                        .cursor_pointer()
                        .bg(rgb(0x3a3a3a))
                        .child("重试");
                    let params = item.params.clone();
                    let label = item.label.clone();
                    let source = item.source;
                    retry.interactivity().on_click(cx.listener(move |this, _, _, _| {
                        let idx = this.queue.len();
                        this.queue.push(QueueItem {
                            params: params.clone(),
                            label: label.clone(),
                            source,
                            status: ItemStatus::Running,
                            bytes_done: 0,
                            bytes_total: 0,
                            sample: None,
                            speed_bps: 0.0,
                            error: None,
                            out_paths: Vec::new(),
                        });
                        spawn_worker(idx, params.clone(), this.events_tx.clone());
                    }));
                    card = card.child(retry);
                }
                card
            },
        ));
        div().flex_1().flex().flex_col().gap_2().p(px(16.0)).child(rows)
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