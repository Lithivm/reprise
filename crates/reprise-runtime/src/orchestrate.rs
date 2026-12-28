//! 统一下载编排层（GPUI 下载队列前置）。
//!
//! 背景（TODO.md「GPUI 前置准备」）：各源下载入口历史各自为政——Apple
//! `Runtime::run/run_batch`、Qobuz `download_album/single`、网易云
//! `Engine::download_track/collection`——CLI 按源分支；阶段 7 的 GUI
//! 「下载队列与进度」需要单一可复用入口，否则得按源各写一遍编排。
//!
//! 本层是**薄适配层**：不重构任何源内部逻辑，只做三件事
//! 1. 统一任务模型（源 + 目标 + 选项）与进度回调 [`ProgressEvent`]；
//! 2. 统一结果 [`DownloadOutcome`] / 错误 [`OrchestrateError`] 类型；
//! 3. 补源内缺失的逐文件进度（网易云逐曲循环发事件；Qobuz/Apple 只发
//!    任务级事件 + 文件级结果，源内无逐文件钩子，不为进度改源内部）。
//!
//! 会话/登录/客户端构造不在本层职责内：调用方（CLI/GUI）先建好
//! [`Runtime`] / [`QobuzClient`] / [`NeteaseClient`] 再装入任务。
//! 业务流仍留在各源模块。

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use serde_json::{json, Value};

use reprise_net::http::HttpAll;

use crate::run::{RunOptions, TrackProgress};
use crate::runtime::Runtime;
use crate::sources::naming::NamingTemplates;
use crate::sources::netease::ResolveSource;
use crate::sources::netease::client::NeteaseClient;
use crate::sources::netease::engine::{Engine, EngineOptions, TrackError};
use crate::sources::netease::link::ResourceKind;
use crate::sources::netease::models::{CollectionKind, Level};
use crate::sources::qobuz::{format, QobuzClient};
use crate::sources::Source;

// ---------------------------------------------------------------------------
// 进度回调
// ---------------------------------------------------------------------------

/// 统一进度事件。GUI 下载队列按此渲染进度条/日志。
#[derive(Debug, Clone)]
pub enum ProgressEvent {
    /// 预期曲目清单（下载开始前一次性发出）。
    TrackList {
        labels: Vec<String>,
    },
    TrackStarted {
        index: usize,
        /// 曲目总数（GUI 据此渲染逐曲行并计算 album 总进度）。
        total: usize,
        label: String,
    },
    TrackBytes {
        index: usize,
        done: u64,
        total: u64,
    },
    TrackTransferred {
        index: usize,
        bytes: u64,
    },
    TrackFinished {
        index: usize,
        ok: bool,
    },
    /// 任务开始：`total` 为预期文件数（集合目标按曲目展开；单文件目标为 1）。
    /// Qobuz 源内无展开钩子，专辑目标只发任务级事件（total=1），见模块头注。
    Started {
        total: usize,
        label: String,
    },
    /// 当前文件字节级进度（网易云：已下载/总字节）。
    FileBytes {
        done: u64,
        total: u64,
    },
    /// 当前文件内部步骤进度（Apple：已处理/总 HLS segment）。
    FileSteps {
        done: u64,
        total: u64,
    },
    /// 单文件完成。`quality` 为实际落盘音质（各源自定义标签）。
    FileDone {
        label: String,
        path: PathBuf,
        bytes: u64,
        quality: String,
    },
    /// 单文件已存在跳过（非错误）。
    FileSkipped {
        label: String,
        path: PathBuf,
    },
    /// 单文件失败（不中止整个任务，继续后续文件）。
    FileFailed {
        label: String,
        error: String,
    },
    /// 任务结束。
    Finished {
        ok: usize,
        failed: usize,
        skipped: usize,
    },
}

/// 进度回调（线程安全：源内并发下载线程可能回调）。
pub type ProgressFn = Arc<dyn Fn(ProgressEvent) + Send + Sync>;

// ---------------------------------------------------------------------------
// 结果 / 错误
// ---------------------------------------------------------------------------

/// 单文件统一结果。
#[derive(Debug, Clone)]
pub struct DownloadFile {
    pub path: PathBuf,
    /// 本次写入字节数（续传/跳过语义见各源；0 亦合法）。
    pub bytes: u64,
    /// 实际落盘音质标签（Apple: variant；Qobuz: 格式名；网易云: level）。
    pub quality: String,
}

/// 单文件失败。
#[derive(Debug, Clone)]
pub struct FailedFile {
    /// 曲目 id / URL，便于定位。
    pub ident: String,
    pub error: String,
}

/// 统一下载结果。
#[derive(Debug)]
pub struct DownloadOutcome {
    pub source: Source,
    pub target: String,
    pub files: Vec<DownloadFile>,
    pub skipped: Vec<PathBuf>,
    pub failed: Vec<FailedFile>,
    /// 源原生结果 payload（Apple: run/run_batch JSON；Qobuz/网易云: 汇总 JSON）。
    /// CLI/agent 输出契约透传用；GUI 只消费上面的统一字段。
    pub native: Value,
}

/// 统一错误类型。
#[derive(Debug)]
pub enum OrchestrateError {
    /// 目标无法识别/选项非法（id 非数字、音质名非法、空 URL 列表等）。
    InvalidTarget {
        source: Source,
        target: String,
        message: String,
    },
    /// 源执行失败（登录失效、网络、API 错误等；message 为源原始错误）。
    Source { source: Source, message: String },
}

impl fmt::Display for OrchestrateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OrchestrateError::InvalidTarget {
                source,
                target,
                message,
            } => write!(f, "[{source}] invalid target/options ({target}): {message}"),
            OrchestrateError::Source { source, message } => {
                write!(f, "[{source}] download failed: {message}")
            }
        }
    }
}

impl std::error::Error for OrchestrateError {}

// ---------------------------------------------------------------------------
// 任务模型
// ---------------------------------------------------------------------------

/// 统一下载任务（GUI 下载队列的元素）。
pub enum DownloadJob {
    /// Apple Music：`urls` 支持多个（对应 `run_batch`）。
    Apple(AppleJob),
    /// Qobuz。
    Qobuz(QobuzJob),
    /// 网易云音乐。
    Netease(NeteaseJob),
}

impl DownloadJob {
    pub fn source(&self) -> Source {
        match self {
            DownloadJob::Apple(_) => Source::Apple,
            DownloadJob::Qobuz(_) => Source::Qobuz,
            DownloadJob::Netease(_) => Source::Netease,
        }
    }

    /// 进度事件用的目标描述。
    pub fn label(&self) -> String {
        match self {
            DownloadJob::Apple(j) => j.urls.join(", "),
            DownloadJob::Qobuz(j) => match &j.target {
                QobuzTarget::Album(id) => format!("album {id}"),
                QobuzTarget::Track(id) => format!("track {id}"),
            },
            DownloadJob::Netease(j) => j.target.clone(),
        }
    }
}

/// Apple Music 任务：`runtime` 由调用方构造好（含会话/状态目录）。
pub struct AppleJob {
    pub runtime: Runtime,
    pub urls: Vec<String>,
    /// 完整 [`RunOptions`]。单 URL 模式下 `options.url` 以 `urls[0]` 为准。
    pub options: RunOptions,
}

/// Qobuz 目标：专辑 id 或曲目 id（URL 经 [`QobuzTarget::from_url`] 解析）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QobuzTarget {
    Album(String),
    Track(i64),
}

impl QobuzTarget {
    /// 从 Qobuz URL 解析目标（`/<locale>/album/<slug>/<id>` 或 `…/track/…`，
    /// 类型词在倒数第三段）。
    pub fn from_url(url: &str) -> Option<QobuzTarget> {
        let path = url.split_once("://")?.1.splitn(2, '/').nth(1)?;
        let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
        if segs.len() < 3 {
            return None;
        }
        let id = segs[segs.len() - 1].split(['?', '#']).next().unwrap_or("");
        let kind = segs[segs.len() - 3];
        if kind == "album" {
            Some(QobuzTarget::Album(id.to_owned()))
        } else if kind == "track" {
            id.parse().ok().map(QobuzTarget::Track)
        } else {
            None
        }
    }
}

pub struct QobuzJob {
    pub client: QobuzClient,
    pub target: QobuzTarget,
    pub options: QobuzOptions,
}

pub struct QobuzOptions {
    pub out_dir: PathBuf,
    /// 音质名（best/hires/cd/mp3…，源内校验）。
    pub quality: String,
    pub overwrite: bool,
    pub embed_cover: bool,
    pub write_lyrics: bool,
    pub naming: NamingTemplates,
    /// 曲目级并发（集合目标内并发下载；<=1 串行）。
    pub concurrency: u32,
    /// 专辑曲目选择表达式（1 起始，如 1-5,8 或 all；仅专辑生效）。
    pub track_selection: Option<String>,
}

/// 网易云任务：`client`/`http` 由调用方构造好。
pub struct NeteaseJob {
    pub client: NeteaseClient,
    pub http: Arc<dyn HttpAll>,
    /// song/album/playlist id 或分享 URL。
    pub target: String,
    /// 裸 id 时的类型提示（完整 URL 忽略）。
    pub bare_id_kind: ResourceKind,
    pub options: NeteaseOptions,
}

pub struct NeteaseOptions {
    pub out_dir: PathBuf,
    /// 请求音质名（[`Level::parse`] 校验）。
    pub level: String,
    /// 逗号分隔的音质回退优先级规格（逐个 [`Level::parse`]）。
    pub quality_priority: Option<String>,
    pub overwrite: bool,
    pub embed_cover: bool,
    pub write_lyrics: bool,
    /// 允许低于请求音质（网易云引擎语义）。
    pub allow_lower_quality: bool,
    pub name_template: Option<String>,
    pub dir_template: Option<String>,
    /// 曲目级并发（集合目标内并发下载；<=1 串行）。
    pub concurrency: u32,
    /// 取流来源：官方 eapi 或 GD Studio 公共解析 API。
    pub resolve_source: ResolveSource,
    /// 专辑/歌单曲目选择表达式（1 起始，如 1-5,8 或 all）。
    pub track_selection: Option<String>,
}

// ---------------------------------------------------------------------------
// 入口
// ---------------------------------------------------------------------------

/// 执行一个下载任务。进度经 `progress` 回调（None 则静默）。
pub fn download(
    job: DownloadJob,
    progress: Option<ProgressFn>,
) -> Result<DownloadOutcome, OrchestrateError> {
    match job {
        DownloadJob::Apple(j) => apple(j, progress),
        DownloadJob::Qobuz(j) => qobuz(j, progress),
        DownloadJob::Netease(j) => netease(j, progress),
    }
}

fn emit(progress: &Option<ProgressFn>, event: ProgressEvent) {
    if let Some(f) = progress {
        f(event);
    }
}

fn track_progress_mapper(progress: ProgressFn) -> Arc<dyn Fn(TrackProgress) + Send + Sync> {
    Arc::new(move |event: TrackProgress| {
        let mapped = match event {
            TrackProgress::List { labels } => ProgressEvent::TrackList { labels },
            TrackProgress::Started { index, total, label } => {
                ProgressEvent::TrackStarted { index, total, label }
            }
            TrackProgress::Bytes { index, done, total } => {
                ProgressEvent::TrackBytes { index, done, total }
            }
            TrackProgress::Transferred { index, bytes } => {
                ProgressEvent::TrackTransferred { index, bytes }
            }
            TrackProgress::Finished { index, ok } => {
                ProgressEvent::TrackFinished { index, ok }
            }
        };
        progress(mapped);
    })
}

// ---------------------------------------------------------------------------
// Apple 适配
// ---------------------------------------------------------------------------

fn apple(job: AppleJob, progress: Option<ProgressFn>) -> Result<DownloadOutcome, OrchestrateError> {
    let AppleJob {
        runtime,
        urls,
        mut options,
    } = job;
    if urls.is_empty() {
        return Err(OrchestrateError::InvalidTarget {
            source: Source::Apple,
            target: String::new(),
            message: "empty URL list".to_owned(),
        });
    }
    let target = urls.join(", ");
    emit(
        &progress,
        ProgressEvent::Started {
            total: urls.len(),
            label: target.clone(),
        },
    );
    if let Some(progress) = progress.clone() {
        options.segment_progress = Some(Arc::new(move |done, total| {
            emit(
                &Some(progress.clone()),
                ProgressEvent::FileSteps { done, total },
            );
        }));
    }
    // 逐曲进度：runtime 在曲目边界/曲内发射 → 映射为 UI 逐曲事件。
    if let Some(progress) = progress.clone() {
        options.track_progress = Some(track_progress_mapper(progress));
    }

    let native = if urls.len() == 1 {
        options.url = urls[0].clone();
        runtime
            .run(&options)
            .map_err(|e| OrchestrateError::Source {
                source: Source::Apple,
                message: e.to_string(),
            })?
    } else {
        runtime
            .run_batch(&urls, &options)
            .map_err(|e| OrchestrateError::Source {
                source: Source::Apple,
                message: e.to_string(),
            })?
    };

    let (files, failed) = apple_summary(&native);
    emit(
        &progress,
        ProgressEvent::Finished {
            ok: files.len(),
            failed: failed.len(),
            skipped: 0,
        },
    );
    Ok(DownloadOutcome {
        source: Source::Apple,
        target,
        files,
        skipped: Vec::new(),
        failed,
        native,
    })
}

/// 从 run/run_batch 原生 payload 尽力提取统一文件/失败列表。
/// 缺字段记空/0，不因 payload 形状差异报错（契约细节以 `native` 为准）。
fn apple_summary(native: &Value) -> (Vec<DownloadFile>, Vec<FailedFile>) {
    if native.get("mode").and_then(Value::as_str) == Some("batch") {
        let files = native
            .get("succeeded")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .map(|el| DownloadFile {
                        path: PathBuf::from(el.get("output").and_then(Value::as_str).unwrap_or("")),
                        bytes: el.get("bytes").and_then(Value::as_u64).unwrap_or(0),
                        quality: el
                            .get("variant")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let failed = native
            .get("failed")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .map(|el| FailedFile {
                        ident: el
                            .get("url")
                            .or(el.get("adam_id"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned(),
                        error: el
                            .get("error")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        (files, failed)
    } else {
        // 单曲模式：payload 即单文件结果。
        let path = native.get("output").and_then(Value::as_str).unwrap_or("");
        if path.is_empty() {
            (Vec::new(), Vec::new())
        } else {
            (
                vec![DownloadFile {
                    path: PathBuf::from(path),
                    bytes: native.get("bytes").and_then(Value::as_u64).unwrap_or(0),
                    quality: native
                        .get("variant")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                }],
                Vec::new(),
            )
        }
    }
}

// ---------------------------------------------------------------------------
// Qobuz 适配
// ---------------------------------------------------------------------------

fn qobuz(job: QobuzJob, progress: Option<ProgressFn>) -> Result<DownloadOutcome, OrchestrateError> {
    let QobuzJob {
        client,
        target,
        options,
    } = job;
    let QobuzOptions {
        out_dir,
        quality,
        overwrite,
        embed_cover,
        write_lyrics,
        naming,
        concurrency,
        track_selection,
    } = options;
    let label = match &target {
        QobuzTarget::Album(id) => format!("album {id}"),
        QobuzTarget::Track(id) => format!("track {id}"),
    };
    emit(
        &progress,
        ProgressEvent::Started {
            total: 1,
            label: label.clone(),
        },
    );

    let native = match target {
        QobuzTarget::Album(id) => {
            let report = client
                .download_album(
                    &id,
                    &out_dir,
                    &quality,
                    overwrite,
                    embed_cover,
                    write_lyrics,
                    &naming,
                    concurrency,
                    track_selection.as_deref(),
                    progress
                        .as_ref()
                        .map(|p| track_progress_mapper(p.clone())),
                )
                .map_err(|e| OrchestrateError::Source {
                    source: Source::Qobuz,
                    message: e.to_string(),
                })?;
            for d in &report.downloaded {
                emit(
                    &progress,
                    ProgressEvent::FileDone {
                        label: label.clone(),
                        path: d.path.clone(),
                        bytes: d.bytes,
                        quality: format::name(d.format_id).to_owned(),
                    },
                );
            }
            // native 形状对齐 CLI 既有 JSON 契约（收敛后 CLI 透传 native）。
            json!({
                "album": {
                    "id": report.album.id,
                    "title": report.album.title,
                    "artist": report.album.artist,
                },
                "dir": report.dir.to_string_lossy(),
                "downloaded": report.downloaded.iter().map(|d| json!({
                    "path": d.path.to_string_lossy(),
                    "format_id": d.format_id,
                    "quality": format::name(d.format_id),
                    "bytes": d.bytes,
                    "resumed": d.resumed,
                })).collect::<Vec<_>>(),
                "failed": report.failed.iter().map(|(id, e)| json!({
                    "track_id": id.to_string(),
                    "error": e,
                })).collect::<Vec<_>>(),
            })
        }
        QobuzTarget::Track(id) => {
            let d = client
                .download_single(
                    id,
                    &out_dir,
                    &quality,
                    overwrite,
                    embed_cover,
                    write_lyrics,
                    &naming,
                )
                .map_err(|e| OrchestrateError::Source {
                    source: Source::Qobuz,
                    message: e.to_string(),
                })?;
            emit(
                &progress,
                ProgressEvent::FileDone {
                    label: label.clone(),
                    path: d.path.clone(),
                    bytes: d.bytes,
                    quality: format::name(d.format_id).to_owned(),
                },
            );
            json!({
                "path": d.path.to_string_lossy(),
                "format_id": d.format_id,
                "quality": format::name(d.format_id),
                "bytes": d.bytes,
                "resumed": d.resumed,
            })
        }
    };

    let files = native_files(&native);
    let failed: Vec<FailedFile> = native
        .get("failed")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|el| FailedFile {
                    ident: el
                        .get("track_id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    error: el
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                })
                .collect()
        })
        .unwrap_or_default();
    emit(
        &progress,
        ProgressEvent::Finished {
            ok: files.len(),
            failed: failed.len(),
            skipped: 0,
        },
    );
    Ok(DownloadOutcome {
        source: Source::Qobuz,
        target: label,
        files,
        skipped: Vec::new(),
        failed,
        native,
    })
}

// ---------------------------------------------------------------------------
// 网易云适配
// ---------------------------------------------------------------------------

fn netease(
    job: NeteaseJob,
    progress: Option<ProgressFn>,
) -> Result<DownloadOutcome, OrchestrateError> {
    let NeteaseJob {
        client,
        http,
        target,
        bare_id_kind,
        options,
    } = job;
    let NeteaseOptions {
        out_dir,
        level,
        quality_priority,
        overwrite,
        embed_cover,
        write_lyrics,
        allow_lower_quality,
        name_template,
        dir_template,
        concurrency,
        resolve_source,
        track_selection,
    } = options;

    // 选项先校验（纯计算，不发网络）。
    let level = Level::parse(&level).ok_or_else(|| OrchestrateError::InvalidTarget {
        source: Source::Netease,
        target: target.clone(),
        message: format!("unknown sound quality {level}"),
    })?;
    let mut priority: Vec<Level> = Vec::new();
    if let Some(spec) = quality_priority.as_deref() {
        for part in spec.split(',') {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            match Level::parse(part) {
                Some(lvl) if !priority.contains(&lvl) => priority.push(lvl),
                Some(_) => {}
                None => {
                    return Err(OrchestrateError::InvalidTarget {
                        source: Source::Netease,
                        target: target.clone(),
                        message: format!("unknown sound quality {part}"),
                    })
                }
            }
        }
    }

    let collection =
        client
            .resolve_input(&target, bare_id_kind)
            .map_err(|e| OrchestrateError::Source {
                source: Source::Netease,
                message: e.to_string(),
            })?;
    let tracks = reprise_net::urls::select_tracks(&collection.tracks, track_selection.as_deref())
        .map_err(|e| OrchestrateError::InvalidTarget {
            source: Source::Netease,
            target: target.clone(),
            message: e.to_string(),
        })?;
    emit(
        &progress,
        ProgressEvent::Started {
            total: tracks.len(),
            label: target.clone(),
        },
    );
    emit(
        &progress,
        ProgressEvent::TrackList {
            labels: tracks.iter().map(|track| track.name.clone()).collect(),
        },
    );

    let engine = Engine::new(client, http);
    engine.start_controller();
    // 单曲任务默认平铺；专辑/歌单仍按专辑目录归档。
    let dir_template = if collection.kind == CollectionKind::Song {
        Some(String::new())
    } else {
        dir_template
    };
    let opts = EngineOptions {
        level,
        out_dir,
        overwrite,
        embed_cover,
        write_lyrics,
        allow_lower_quality,
        quality_priority: priority,
        name_template,
        dir_template,
        resolve_source,
    };

    enum TrackOutcome {
        Done { file: DownloadFile, raw: Value },
        Skipped(PathBuf),
        Failed(FailedFile),
    }
    let track_total = tracks.len();
    let run_track = |index, track: &crate::sources::netease::models::Track| -> TrackOutcome {
        let label = track.name.clone();
        emit(
            &progress,
            ProgressEvent::TrackStarted {
                index,
                total: track_total,
                label: label.clone(),
            },
        );
        // 逐曲独立回调 → FileBytes 带「当前曲」语义。
        let bytes_cb: crate::sources::netease::engine::ProgressFn = {
            let progress = progress.clone();
            Arc::new(move |done: u64, total: u64| {
                if let Some(f) = &progress {
                    f(ProgressEvent::TrackBytes { index, done, total });
                    f(ProgressEvent::FileBytes { done, total });
                }
            })
        };
        let result = engine.download_track(track, &opts, bytes_cb);
        emit(
            &progress,
            ProgressEvent::TrackFinished {
                index,
                ok: matches!(&result, Ok(_) | Err(TrackError::Skipped(_))),
            },
        );
        match result {
            Ok(result) => {
                let path = result.path;
                let bytes = result.bytes;
                let quality = result.level;
                let file = DownloadFile {
                    path: path.clone(),
                    bytes,
                    quality: quality.clone(),
                };
                let raw = json!({
                    "id": track.id,
                    "path": path.display().to_string(),
                    "bytes": bytes,
                    "level": quality,
                    "warnings": result.warnings,
                });
                emit(
                    &progress,
                    ProgressEvent::FileDone {
                        label,
                        path,
                        bytes,
                        quality,
                    },
                );
                TrackOutcome::Done { file, raw }
            }
            Err(TrackError::Skipped(path)) => {
                emit(
                    &progress,
                    ProgressEvent::FileSkipped {
                        label,
                        path: path.clone(),
                    },
                );
                TrackOutcome::Skipped(path)
            }
            Err(e) => {
                let error = e.to_string();
                emit(
                    &progress,
                    ProgressEvent::FileFailed {
                        label,
                        error: error.clone(),
                    },
                );
                TrackOutcome::Failed(FailedFile {
                    ident: track.id.to_string(),
                    error,
                })
            }
        }
    };

    // 曲目级并发：<=1 或单曲串行；否则按索引顺序收集、并发执行，输出顺序保持稳定。
    let concurrency = concurrency.max(1) as usize;
    let outcomes: Vec<TrackOutcome> = if concurrency == 1 || tracks.len() <= 1 {
        tracks
            .iter()
            .enumerate()
            .map(|(i, track)| run_track(i, track))
            .collect()
    } else {
        let slots: std::sync::Mutex<Vec<Option<TrackOutcome>>> =
            std::sync::Mutex::new((0..tracks.len()).map(|_| None).collect());
        let next = std::sync::atomic::AtomicUsize::new(0);
        let workers = concurrency.min(tracks.len());
        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if i >= tracks.len() {
                        break;
                    }
                    let out = run_track(i, &tracks[i]);
                    slots.lock().unwrap()[i] = Some(out);
                });
            }
        });
        slots
            .into_inner()
            .unwrap()
            .into_iter()
            .map(|o| o.expect("every track outcome is filled"))
            .collect()
    };

    let mut files = Vec::new();
    let mut skipped = Vec::new();
    let mut failed = Vec::new();
    let mut downloaded_raw: Vec<Value> = Vec::new();
    for outcome in outcomes {
        match outcome {
            TrackOutcome::Done { file, raw } => {
                files.push(file);
                downloaded_raw.push(raw);
            }
            TrackOutcome::Skipped(path) => skipped.push(path),
            TrackOutcome::Failed(f) => failed.push(f),
        }
    }
    engine.stop_controller();
    emit(
        &progress,
        ProgressEvent::Finished {
            ok: files.len(),
            failed: failed.len(),
            skipped: skipped.len(),
        },
    );
    // native 形状对齐 CLI 既有 JSON 契约（收敛后 CLI 透传 native）。
    let native = json!({
        "collection": {
            "kind": format!("{:?}", collection.kind),
            "id": collection.id,
            "name": collection.name,
            "total": tracks.len(),
        },
        "downloaded": downloaded_raw,
        "skipped": skipped.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>(),
        "failed": failed.iter().map(|f| json!({
            "error": f.error,
        })).collect::<Vec<_>>(),
    });
    Ok(DownloadOutcome {
        source: Source::Netease,
        target,
        files,
        skipped,
        failed,
        native,
    })
}

/// 从汇总 native 提取文件列表（Qobuz 用：单曲为平铺对象，专辑为 downloaded 数组）。
fn native_files(native: &Value) -> Vec<DownloadFile> {
    let one = |el: &Value| DownloadFile {
        path: PathBuf::from(el.get("path").and_then(Value::as_str).unwrap_or("")),
        bytes: el.get("bytes").and_then(Value::as_u64).unwrap_or(0),
        quality: el
            .get("quality")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
    };
    match native.get("downloaded") {
        Some(Value::Array(arr)) => arr.iter().map(one).collect(),
        Some(obj) => vec![one(obj)],
        // 单曲模式平铺 payload：顶层即文件对象。
        None if native.get("path").is_some() => vec![one(native)],
        None => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reprise_net::http::{HttpGet, HttpPost, HttpStream};

    #[test]
    fn qobuz_target_from_url_parses_album_and_track() {
        assert!(matches!(
            QobuzTarget::from_url("https://www.qobuz.com/us-en/album/x/1234567890"),
            Some(QobuzTarget::Album(id)) if id == "1234567890"
        ));
        // 末段非数字 → None。
        assert!(matches!(
            QobuzTarget::from_url("https://open.qobuz.com/track/y?ref=abc"),
            None
        ));
        assert!(matches!(
            QobuzTarget::from_url("https://www.qobuz.com/us-en/track/y/42"),
            Some(QobuzTarget::Track(42))
        ));
        assert_eq!(QobuzTarget::from_url("https://example.com/x"), None);
        assert_eq!(QobuzTarget::from_url("not a url"), None);
    }

    #[test]
    fn apple_empty_urls_is_invalid_target() {
        let runtime = Runtime::create(
            &std::env::temp_dir()
                .join("reprise-orchestrate-test")
                .to_string_lossy()
                .to_owned(),
        )
        .unwrap();
        let err = download(
            DownloadJob::Apple(AppleJob {
                runtime,
                urls: Vec::new(),
                options: RunOptions::default(),
            }),
            None,
        )
        .unwrap_err();
        assert!(matches!(err, OrchestrateError::InvalidTarget { .. }));
    }

    #[test]
    fn netease_invalid_level_is_invalid_target_before_network() {
        // dummy http：本路径不应触网，触网即 panic 暴露问题。
        struct Dummy;
        impl HttpGet for Dummy {
            fn get(
                &self,
                _url: &str,
                _headers: &std::collections::BTreeMap<String, String>,
                _range: Option<(u64, u64)>,
            ) -> std::result::Result<reprise_net::http::HttpResponse, reprise_net::http::HttpError>
            {
                unreachable!("invalid level: must not reach network")
            }
        }
        impl HttpPost for Dummy {
            fn post(
                &self,
                _url: &str,
                _headers: &std::collections::BTreeMap<String, String>,
                _body: &[u8],
            ) -> std::result::Result<reprise_net::http::HttpResponse, reprise_net::http::HttpError>
            {
                unreachable!("invalid level: must not reach network")
            }
        }
        impl HttpStream for Dummy {
            fn stream_from(
                &self,
                _url: &str,
                _headers: &std::collections::BTreeMap<String, String>,
                _start: u64,
                _writer: &mut dyn std::io::Write,
            ) -> std::result::Result<u64, reprise_net::http::HttpError> {
                unreachable!("invalid level: must not reach network")
            }
        }
        let client = NeteaseClient::new(Arc::new(Dummy), Default::default(), Default::default());
        let err = download(
            DownloadJob::Netease(NeteaseJob {
                client,
                http: Arc::new(Dummy),
                target: "123".to_owned(),
                bare_id_kind: ResourceKind::Song,
                options: NeteaseOptions {
                    out_dir: PathBuf::from("downloads"),
                    level: "no-such-level".to_owned(),
                    quality_priority: None,
                    overwrite: false,
                    embed_cover: true,
                    write_lyrics: true,
                    allow_lower_quality: false,
                    name_template: None,
                    dir_template: None,
                    concurrency: 1,
                    resolve_source: ResolveSource::Official,
                    track_selection: None,
                },
            }),
            None,
        )
        .unwrap_err();
        assert!(matches!(err, OrchestrateError::InvalidTarget { .. }));
    }
}
