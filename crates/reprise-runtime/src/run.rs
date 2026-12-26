//! Run orchestration: resolve, download, decrypt, and tag a single track or
//! collection.
//!
//! Ports hiro `runtime.py`'s `run` (AGPL-3.0-only). B1 阶段：目标规划（目录/
//! 文件名模板）、`_resolve_catalog`、lease 三件套、质量优先级回退与**顺序**
//! 曲目循环。预取编排（B2）、集合封面/playlist 写出（B3a）与 `run_batch`
//! 顺序版（B3c）已落地；并发（`_run_song_jobs` 的 scoped 线程版）在 B3b 落地。
//!
//! hiro 的 `run_radio`（电台录制）已降级为后续可选项，不在本模块。

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Condvar, Mutex};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use reprise_auth::live::artwork::{
    cover_cache, fetch_artwork_cached, validate_artwork_format, ArtworkOptions, ArtworkSize,
};
use reprise_auth::live::catalog::{
    resolve_catalog_tracks, resolve_storefront_language, storefront_country_code,
    CatalogCollection, CatalogTrack,
};
use reprise_net::dispatch::{
    lease_renew, lease_start, lease_stop, LeaseRequestOptions, LeaseSummary, SYNC_TYPE_LEASE,
};
use reprise_net::error::{Error, Result};
use reprise_net::log::{get_logger, sanitize_url};
use reprise_net::pipeline::{validate_concurrency, StepProgressFn};
use reprise_net::track::quality_candidates;
use reprise_net::urls::{
    format_disc_dir_name, format_dir_name, format_track_filename, parse_link,
    parse_track_selection, select_tracks, template_uses_deferred_fields, template_uses_stream_fields,
    validate_dir_template, validate_disc_dir_template, validate_name_template, validate_quality,
    validate_quality_priority, validate_template_tag, validate_video_quality, DirRenderOptions,
    StoreLink, TagOptions, TrackFormatOptions, DEFAULT_CLEAN_TAG, DEFAULT_EXPLICIT_TAG,
    DEFAULT_NAME_TEMPLATE, DEFAULT_PLAYLIST_NAME_TEMPLATE,
};

use crate::classic_fallback::TargetResolver;
use crate::media_finalize::cover_sidecar_extension;
use crate::media_outputs::MediaOutputs;
use crate::prefetch::{dir_group_key, PrefetchGroupItem};
use crate::run_context::{lock_mutex, sbsync_identity, PrepareRunContextOptions, RunContext, RunSource};
use crate::runtime::Runtime;
use crate::session::{classify_session_failure, expanduser};
use crate::single_track::{ExecuteTrackOptions, PrefetchedTrack, TrackError};

// ---------------------------------------------------------------------------
// 运行选项
// ---------------------------------------------------------------------------

/// 手写计数信号量（无外部依赖）：限制并发 track worker 数量。
struct WorkSemaphore {
    permits: Mutex<usize>,
    cond: Condvar,
}

impl WorkSemaphore {
    fn new(permits: usize) -> Self {
        Self {
            permits: Mutex::new(permits),
            cond: Condvar::new(),
        }
    }
    /// 获取一个许可（无可用许可时阻塞）；返回的 guard drop 时自动归还。
    fn acquire(&self) -> SemaphoreGuard<'_> {
        let mut permits = self.permits.lock().unwrap();
        while *permits == 0 {
            permits = self.cond.wait(permits).unwrap();
        }
        *permits -= 1;
        drop(permits);
        SemaphoreGuard(self)
    }
    fn release(&self) {
        let mut permits = self.permits.lock().unwrap();
        *permits += 1;
        self.cond.notify_one();
    }
}

struct SemaphoreGuard<'a>(&'a WorkSemaphore);

impl Drop for SemaphoreGuard<'_> {
    fn drop(&mut self) {
        self.0.release();
    }
}

/// Apple 集合的逐曲进度事件：`run_collection` 在曲目边界与曲内发射，
/// 上层（orchestrate）映射为 UI 进度事件。
#[derive(Debug, Clone)]
pub enum TrackProgress {
    /// 曲目清单（下载开始前一次性发出）：GUI 预先渲染全部曲目行。
    List { labels: Vec<String> },
    /// 曲目开始：`index` 从 0 起，`total` 为曲目总数，`label` 为曲目名。
    Started {
        index: usize,
        total: usize,
        label: String,
    },
    /// 曲内进度：`done`/`total` 为 segment 数（与 `segment_progress` 同口径）。
    Bytes {
        index: usize,
        done: u64,
        total: u64,
    },
    /// 曲内已写入字节数（用于速度统计）。
    Transferred {
        index: usize,
        bytes: u64,
    },
    /// 曲目结束：`ok` 为成功。
    Finished {
        index: usize,
        ok: bool,
    },
}

/// [`Runtime::run`] 的关键字参数包（hiro `runtime.py` `run` 签名默认值）。
pub struct RunOptions {
    pub url: String,
    /// hiro 默认 `'alac'`。
    pub quality: String,
    pub out: Option<String>,
    pub store_state: Option<String>,
    /// hiro 默认 `'subplayback'`。
    pub source: String,
    pub session_path: Option<String>,
    pub cert_path: Option<String>,
    /// 曲目选择规格（hiro `tracks`，如 `"1,3,5-8"`）。
    pub tracks: Option<String>,
    pub overwrite: bool,
    pub name_template: Option<String>,
    pub playlist_name_template: Option<String>,
    pub dir_template: Option<String>,
    pub playlist_dir_template: Option<String>,
    pub disc_dir_template: Option<String>,
    pub explicit_tag: String,
    pub clean_tag: String,
    pub apple_master_tag: String,
    pub default_dir_layout: Option<bool>,
    pub embed_metadata: bool,
    pub embed_artwork: bool,
    /// hiro `DEFAULT_ARTWORK_SIZE = 5000`。
    pub artwork_size: i64,
    /// hiro `DEFAULT_ARTWORK_FORMAT = 'jpg'`。
    pub artwork_format: String,
    pub fetch_lyrics: bool,
    pub media_user_token: Option<String>,
    /// hiro 默认 `'lrc'`。
    pub lyrics_format: String,
    pub save_sidecars: bool,
    pub media_outputs: MediaOutputs,
    pub alac_repair: bool,
    pub ffmpeg_verify: bool,
    pub faststart: bool,
    /// 下载 segment 并发（hiro `DEFAULT_CONCURRENCY = 4`）。
    pub concurrency: u32,
    /// 曲目级并发（hiro `song_concurrency`；默认 4）。
    pub song_concurrency: u32,
    pub relogin: bool,
    pub email: Option<String>,
    pub password_file: Option<String>,
    /// 静态两步验证码（动态 TOTP 由 CLI 直连 login）。
    pub two_factor: Option<String>,
    pub skip_precheck: bool,
    pub lease: bool,
    /// hiro 默认 `'best'`。
    pub video_quality: String,
    /// 原始质量优先级规格（逗号分隔）；None → 空。
    pub quality_priority: Option<String>,
    pub save_playlist: bool,
    /// hiro 默认 `'none'`。
    pub muxer: String,
    pub progressive: bool,
    pub resume: bool,
    pub fsync: bool,
    pub segment_progress: Option<StepProgressFn>,
    /// 逐曲进度回调：曲目边界 + 曲内 segment 进度；None 表示不上报。
    pub track_progress: Option<Arc<dyn Fn(TrackProgress) + Send + Sync>>,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self {
            url: String::new(),
            quality: "alac".to_owned(),
            out: None,
            store_state: None,
            source: "subplayback".to_owned(),
            session_path: None,
            cert_path: None,
            tracks: None,
            overwrite: false,
            name_template: None,
            playlist_name_template: None,
            dir_template: None,
            playlist_dir_template: None,
            disc_dir_template: None,
            explicit_tag: DEFAULT_EXPLICIT_TAG.to_owned(),
            clean_tag: DEFAULT_CLEAN_TAG.to_owned(),
            apple_master_tag: DEFAULT_EXPLICIT_TAG.to_owned()
                .replace("[E]", "[M]"),
            default_dir_layout: None,
            embed_metadata: true,
            embed_artwork: true,
            artwork_size: 5000,
            artwork_format: "jpg".to_owned(),
            fetch_lyrics: true,
            media_user_token: None,
            lyrics_format: "lrc".to_owned(),
            save_sidecars: true,
            media_outputs: MediaOutputs::default(),
            alac_repair: true,
            ffmpeg_verify: false,
            faststart: true,
            concurrency: 4,
            song_concurrency: 4,
            relogin: false,
            email: None,
            password_file: None,
            two_factor: None,
            skip_precheck: false,
            lease: false,
            video_quality: "best".to_owned(),
            quality_priority: None,
            save_playlist: false,
            muxer: "none".to_owned(),
            progressive: true,
            resume: true,
            fsync: true,
            segment_progress: None,
            track_progress: None,
        }
    }
}

/// 校验后的运行参数（[`Runtime::run`] 内部传递给 collection/single 分支）。
struct ValidatedRun<'a> {
    quality: &'a str,
    video_quality: &'a str,
    concurrency: u32,
    artwork_format: &'a str,
    /// `name_template` 为 None 时的有效模板。
    name_template: &'a str,
    dir_template: Option<&'a str>,
    playlist_dir_template: Option<&'a str>,
    disc_dir_template: Option<&'a str>,
    explicit_tag: &'a str,
    clean_tag: &'a str,
    apple_master_tag: &'a str,
    default_dir_layout: Option<bool>,
    media_outputs: MediaOutputs,
    quality_priority: &'a [String],
}

// ---------------------------------------------------------------------------
// 目标规划（hiro runtime.py 模块级辅助函数）
// ---------------------------------------------------------------------------

/// [`CatalogTrack`] 的模板渲染 JSON 表示。
fn track_value(track: &CatalogTrack) -> Value {
    Value::Object(track.to_dict())
}

/// hiro `_is_collection_link`。
pub fn is_collection_link(link: &StoreLink) -> bool {
    (link.kind == "album" && link.track_id.is_none())
        || matches!(link.kind.as_str(), "playlist" | "artist" | "isrc")
}

/// hiro `_is_directory_output`。
pub fn is_directory_output(out: Option<&str>) -> bool {
    match out {
        None => false,
        Some(raw) => {
            let path = expanduser(raw);
            raw.ends_with('/') || raw.ends_with('\\') || path.is_dir()
        }
    }
}

/// hiro `_resolve_batch_output_dir`：集合/批量下载的输出目录。
pub fn resolve_batch_output_dir(out: Option<&str>) -> Result<PathBuf> {
    let target = plan_batch_output_dir(out)?;
    fs::create_dir_all(&target).map_err(|error| {
        Error::new(format!("create output directory: {error}"))
    })?;
    Ok(target)
}

/// 规划版 [`resolve_batch_output_dir`]：只校验路径，不创建目录（dry-run）。
pub fn plan_batch_output_dir(out: Option<&str>) -> Result<PathBuf> {
    let target = match out {
        None => PathBuf::from("downloads"),
        Some(raw) => expanduser(raw),
    };
    if target.exists() && !target.is_dir() {
        return Err(Error::new(format!(
            "output path for album/playlist/batch download must be a directory: {}",
            target.display()
        )));
    }
    Ok(target)
}

/// hiro `_effective_dir_template`：集合类别的有效目录模板。
pub fn effective_dir_template(
    collection_kind: &str,
    is_default: bool,
    dir_template: Option<&str>,
    playlist_dir_template: Option<&str>,
    playlist_name: Option<&str>,
) -> Option<String> {
    if is_default && matches!(collection_kind, "music-video" | "music-videos") {
        return None;
    }
    if collection_kind == "playlist" {
        if !is_default && dir_template.is_none() && playlist_dir_template.is_none() {
            return None;
        }
        if let Some(template) = playlist_dir_template {
            return Some(template.to_owned());
        }
        if let Some(template) = dir_template {
            if template.contains("{playlist") || !is_default {
                return Some(template.to_owned());
            }
        }
        if let Some(name) = playlist_name {
            if !name.is_empty() {
                return Some(reprise_net::urls::DEFAULT_PLAYLIST_DIR_TEMPLATE.to_owned());
            }
        }
        return None;
    }
    if matches!(collection_kind, "album" | "artist") {
        // 专辑/艺人集合默认总是建 `<输出目录>/<专辑名>/`，不受是否显式指定
        // 输出目录影响（单曲不建子目录，保持平铺）。
        return Some(
            dir_template
                .unwrap_or(reprise_net::urls::DEFAULT_DIR_TEMPLATE)
                .to_owned(),
        );
    }
    if matches!(collection_kind, "song" | "songs" | "isrc") {
        return dir_template.map(str::to_owned);
    }
    None
}

/// hiro `_append_disc_subdir`。
fn append_disc_subdir(
    base: &Path,
    track: &CatalogTrack,
    disc_dir_template: Option<&str>,
) -> Result<PathBuf> {
    let Some(template) = disc_dir_template.filter(|template| !template.is_empty()) else {
        return Ok(base.to_path_buf());
    };
    let disc_sub = format_disc_dir_name(&track_value(track), template)?;
    if disc_sub.is_empty() {
        Ok(base.to_path_buf())
    } else {
        Ok(base.join(disc_sub))
    }
}

/// [`track_output_dir`] 的选项包。
pub struct TrackDirOptions<'a> {
    pub is_default: bool,
    pub dir_template: Option<&'a str>,
    pub playlist_dir_template: Option<&'a str>,
    pub disc_dir_template: Option<&'a str>,
    pub playlist_name: Option<&'a str>,
    pub playlist_artist: Option<&'a str>,
    pub codec: Option<&'a str>,
    pub quality: Option<&'a str>,
    pub explicit_tag: &'a str,
    pub clean_tag: &'a str,
    pub apple_master_tag: &'a str,
}

/// hiro `_track_output_dir`：集合曲目的目录（默认布局或显式模板）。
pub fn track_output_dir(
    base: &Path,
    track: &CatalogTrack,
    collection_kind: &str,
    options: &TrackDirOptions<'_>,
) -> Result<PathBuf> {
    if options.is_default && matches!(collection_kind, "music-video" | "music-videos") {
        return Ok(base.join("music-videos"));
    }
    let Some(template) = effective_dir_template(
        collection_kind,
        options.is_default,
        options.dir_template,
        options.playlist_dir_template,
        options.playlist_name,
    ) else {
        return Ok(base.to_path_buf());
    };
    let tags = TagOptions {
        explicit_tag: options.explicit_tag,
        clean_tag: options.clean_tag,
        apple_master_tag: options.apple_master_tag,
    };
    if collection_kind == "playlist" {
        let render = DirRenderOptions {
            playlist_name: options.playlist_name,
            playlist_artist: options.playlist_artist,
            codec: options.codec,
            quality: options.quality,
            tag: Some(""),
            tags,
        };
        let name = format_dir_name(&track_value(track), &template, &render)?;
        return Ok(if name.is_empty() {
            base.to_path_buf()
        } else {
            base.join(name)
        });
    }
    if matches!(
        collection_kind,
        "album" | "artist" | "song" | "songs" | "isrc"
    ) {
        let render = DirRenderOptions {
            playlist_name: None,
            playlist_artist: None,
            codec: options.codec,
            quality: options.quality,
            tag: None,
            tags,
        };
        let name = format_dir_name(&track_value(track), &template, &render)?;
        let target = if name.is_empty() {
            base.to_path_buf()
        } else {
            base.join(name)
        };
        return append_disc_subdir(&target, track, options.disc_dir_template);
    }
    Ok(base.to_path_buf())
}

/// hiro `_track_filename`：模板文件名或 `{adam_id}{ext}` 兜底。
fn track_filename(
    adam_id: &str,
    kind: &str,
    track: Option<&CatalogTrack>,
    name_template: Option<&str>,
    playlist_index: Option<i64>,
    playlist_name: Option<&str>,
    playlist_artist: Option<&str>,
    codec: Option<&str>,
    quality: Option<&str>,
    explicit_tag: &str,
    clean_tag: &str,
    apple_master_tag: &str,
) -> Result<String> {
    let ext = if matches!(kind, "music-video" | "music-videos") {
        ".mp4"
    } else {
        ".m4a"
    };
    let Some(template) = name_template else {
        return Ok(format!("{adam_id}{ext}"));
    };
    let naming_track = track.cloned().unwrap_or(CatalogTrack {
        adam_id: adam_id.to_owned(),
        kind: kind.to_owned(),
        ..CatalogTrack::default()
    });
    let options = TrackFormatOptions {
        template,
        ext: Some(ext),
        playlist_index,
        playlist_name,
        playlist_artist,
        codec,
        quality,
        tag: None,
        explicit_tag,
        clean_tag,
        apple_master_tag,
    };
    format_track_filename(&track_value(&naming_track), &options)
}

/// [`unique_batch_target`] 的选项包。
pub struct BatchTargetOptions<'a> {
    pub playlist_index: Option<i64>,
    pub playlist_name: Option<&'a str>,
    pub playlist_artist: Option<&'a str>,
    pub codec: Option<&'a str>,
    pub quality: Option<&'a str>,
    pub explicit_tag: &'a str,
    pub clean_tag: &'a str,
    pub apple_master_tag: &'a str,
}

/// hiro `_unique_batch_target`：按目录序保留唯一文件名（重复时附加 adam_id）。
pub fn unique_batch_target(
    out_dir: &Path,
    track: &CatalogTrack,
    name_template: &str,
    used_names: &mut HashSet<String>,
    options: &BatchTargetOptions<'_>,
) -> Result<PathBuf> {
    let mut name = track_filename(
        &track.adam_id,
        &track.kind,
        Some(track),
        Some(name_template),
        options.playlist_index,
        options.playlist_name,
        options.playlist_artist,
        options.codec,
        options.quality,
        options.explicit_tag,
        options.clean_tag,
        options.apple_master_tag,
    )?;
    let dir_key = out_dir.to_string_lossy().replace('\\', "/").to_lowercase();
    let mut key = format!("{dir_key}\0{}", name.to_lowercase());
    if used_names.contains(&key) {
        let (base, suffix) = match name.rfind('.') {
            Some(index) => (
                name[..index].to_owned(),
                format!(".{}", &name[index + 1..]),
            ),
            None => (name.clone(), String::new()),
        };
        name = format!("{base} ({}){suffix}", track.adam_id);
        key = format!("{dir_key}\0{}", name.to_lowercase());
        // 播放列表可能把同一首歌收录两次以上。
        let mut repeat = 2u32;
        while used_names.contains(&key) {
            name = format!("{base} ({}-{}){suffix}", track.adam_id, repeat);
            key = format!("{dir_key}\0{}", name.to_lowercase());
            repeat += 1;
        }
    }
    used_names.insert(key);
    Ok(out_dir.join(name))
}

/// [`resolve_single_output`] 的选项包。
pub struct SingleOutputOptions<'a> {
    pub track: Option<&'a CatalogTrack>,
    pub name_template: Option<&'a str>,
    pub dir_template: Option<&'a str>,
    pub disc_dir_template: Option<&'a str>,
    pub default_dir_layout: Option<bool>,
    pub codec: Option<&'a str>,
    pub quality: Option<&'a str>,
    pub explicit_tag: &'a str,
    pub clean_tag: &'a str,
    pub apple_master_tag: &'a str,
}

/// hiro `_resolve_single_output`：单曲输出路径（文件/目录/默认布局三态）。
pub fn resolve_single_output(
    out: Option<&str>,
    adam_id: &str,
    kind: &str,
    options: &SingleOutputOptions<'_>,
) -> Result<PathBuf> {
    resolve_single_output_impl(out, adam_id, kind, options, true)
}

/// 规划版 [`resolve_single_output`]：不创建输出目录（dry-run）。
pub fn plan_single_output(
    out: Option<&str>,
    adam_id: &str,
    kind: &str,
    options: &SingleOutputOptions<'_>,
) -> Result<PathBuf> {
    resolve_single_output_impl(out, adam_id, kind, options, false)
}

fn resolve_single_output_impl(
    out: Option<&str>,
    adam_id: &str,
    kind: &str,
    options: &SingleOutputOptions<'_>,
    create_dirs: bool,
) -> Result<PathBuf> {
    let is_default = options.default_dir_layout.unwrap_or(out.is_none());
    let apply_single_subdir = |base: PathBuf| -> Result<PathBuf> {
        if matches!(kind, "music-video" | "music-videos") {
            return Ok(if is_default {
                base.join("music-videos")
            } else {
                base
            });
        }
        let has_dir_context = options.track.is_some()
            || options.codec.is_some()
            || options.quality.is_some();
        if let Some(dir_template) = options.dir_template.filter(|template| !template.is_empty()) {
            if has_dir_context {
                let naming_track = options.track.cloned().unwrap_or(CatalogTrack {
                    adam_id: adam_id.to_owned(),
                    kind: kind.to_owned(),
                    ..CatalogTrack::default()
                });
                let render = DirRenderOptions {
                    playlist_name: None,
                    playlist_artist: None,
                    codec: options.codec,
                    quality: options.quality,
                    tag: None,
                    tags: TagOptions {
                        explicit_tag: options.explicit_tag,
                        clean_tag: options.clean_tag,
                        apple_master_tag: options.apple_master_tag,
                    },
                };
                let sub = format_dir_name(&track_value(&naming_track), dir_template, &render)?;
                let mut target_dir = if sub.is_empty() {
                    base
                } else {
                    base.join(sub)
                };
                if let Some(disc_template) =
                    options.disc_dir_template.filter(|template| !template.is_empty())
                {
                    if options.track.is_some() {
                        let disc_sub =
                            format_disc_dir_name(&track_value(&naming_track), disc_template)?;
                        if !disc_sub.is_empty() {
                            target_dir = target_dir.join(disc_sub);
                        }
                    }
                }
                return Ok(target_dir);
            }
        }
        Ok(base)
    };
    let Some(out) = out else {
        let base = apply_single_subdir(PathBuf::from("downloads"))?;
        let name = track_filename(
            adam_id,
            kind,
            options.track,
            options.name_template,
            None,
            None,
            None,
            None,
            None,
            options.explicit_tag,
            options.clean_tag,
            options.apple_master_tag,
        )?;
        return Ok(base.join(name));
    };
    let path = expanduser(out);
    let as_dir = out.ends_with('/')
        || out.ends_with('\\')
        || path.is_dir()
        || (options.default_dir_layout == Some(true) && path.extension().is_none());
    if as_dir {
        let target_dir = apply_single_subdir(path)?;
        if create_dirs {
            fs::create_dir_all(&target_dir)
                .map_err(|error| Error::new(format!("create output dir: {error}")))?;
        }
        let name = track_filename(
            adam_id,
            kind,
            options.track,
            options.name_template,
            None,
            None,
            None,
            None,
            None,
            options.explicit_tag,
            options.clean_tag,
            options.apple_master_tag,
        )?;
        return Ok(target_dir.join(name));
    }
    Ok(path)
}

/// hiro `lossless_mismatch_warning`：无损请求落到有损编码时告警（防伪无损）。
pub fn lossless_mismatch_warning(requested_quality: &str, actual_codec: Option<&str>) -> Option<String> {
    if !matches!(
        requested_quality,
        "alac" | "hi-res" | "lossless-48" | "hi-res-96" | "hi-res-192"
    ) {
        return None;
    }
    let codec = actual_codec.unwrap_or("").to_lowercase();
    if codec.is_empty() || codec.contains("alac") {
        return None;
    }
    const LOSSY: [&str; 7] = ["aac", "mp4a", "ac-3", "ec-3", "atmos", "opus", "mp3"];
    if LOSSY.iter().any(|tag| codec.contains(tag)) {
        return Some(format!(
            "requested {requested_quality} but resolved codec {actual_codec:?} is lossy"
        ));
    }
    None
}

/// [`LeaseSummary`] 的 JSON 表示（hiro `LeaseState.to_summary` 键集）。
fn lease_summary_to_json(summary: &LeaseSummary) -> Value {
    json!({
        "active": summary.active,
        "duration_seconds": summary.duration_seconds,
        "started_at": summary.started_at,
        "renewed_at": summary.renewed_at,
        "expires_at": summary.expires_at,
        "stopped_at": summary.stopped_at,
        "renew_count": summary.renew_count,
        "offline_slot_available": summary.offline_slot_available,
        "has_sub_key_bag": summary.has_sub_key_bag,
        "sub_key_bag_bytes": summary.sub_key_bag_bytes,
        "stop_mode": summary.stop_mode,
    })
}

// ---------------------------------------------------------------------------
// Runtime 编排
// ---------------------------------------------------------------------------

impl Runtime {
    /// hiro `_resolve_catalog`：解析集合曲目（含 clock offset 保护与
    /// developer token 回填）。
    pub fn resolve_catalog(
        &self,
        ctx: &mut RunContext,
        link: &StoreLink,
    ) -> Result<CatalogCollection> {
        let session_storefront = {
            let core = lock_mutex(&ctx.session_core);
            if core.session.storefront.is_empty() {
                None
            } else {
                Some(core.session.storefront.clone())
            }
        };
        let storefront = link
            .storefront
            .as_deref()
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| {
                storefront_country_code(session_storefront.as_deref(), "us")
            });
        if link.storefront.is_some() {
            let (_language, warning) =
                resolve_storefront_language(link.storefront.as_deref(), "en-US");
            if let Some(warning) = warning {
                get_logger("runtime").warning(&format!("storefront: {warning}"));
            }
        }
        // hiro 在 catalog 请求前后保存/恢复 clock offset（traced http 的
        // clock 跟踪不污染外层）。
        let saved_offset = self.clock.offset();
        let outcome = self.resolve_catalog_inner(ctx, link, &storefront);
        self.clock.set_offset(saved_offset);
        outcome
    }

    fn resolve_catalog_inner(
        &self,
        ctx: &mut RunContext,
        link: &StoreLink,
        storefront: &str,
    ) -> Result<CatalogCollection> {
        // hiro 的 `_get_dev_token` 只走 scrape；reprise 的
        // `resolve_catalog_tracks` 缺省回调即 scrape（经 traced http）。
        let (collection, token) = resolve_catalog_tracks(
            &ctx.traced_http,
            &link.kind,
            &link.resource_id,
            Some(storefront),
            lock_mutex(&ctx.session_core).developer_token.as_deref(),
            None,
        )?;
        if let Some(token) = token {
            lock_mutex(&ctx.session_core).developer_token = Some(token);
        }
        Ok(collection)
    }

    /// hiro `_start_lease`：subplayback 运行时启动订阅播放 lease。
    pub fn start_lease(&self, ctx: &mut RunContext) -> Result<()> {
        if !ctx.lease_enabled {
            return Ok(());
        }
        if ctx.normalized_source != RunSource::Subplayback {
            get_logger("runtime").warning(&format!(
                "lease: skipped (requires source=subplayback, got {})",
                ctx.normalized_source.as_str()
            ));
            return Ok(());
        }
        let log = get_logger("runtime");
        loop {
            let session = lock_mutex(&ctx.session_core).session.clone();
            let identity = sbsync_identity(&ctx.store_profile, &session)?;
            let options = LeaseRequestOptions {
                sync_type: SYNC_TYPE_LEASE,
                guid: None,
                now: Some(self.clock.now()),
            };
            match lease_start(&ctx.traced_http, &identity, &options) {
                Ok(state) => {
                    log.info(&format!(
                        "lease: started (duration={}s, offline_slot={})",
                        state.duration_seconds,
                        state
                            .offline_slot_available
                            .map(|value| value.to_string())
                            .unwrap_or_else(|| "-".to_owned())
                    ));
                    ctx.lease_summary = Some(state.to_summary());
                    ctx.lease_state = Some(state);
                    return Ok(());
                }
                Err(error) => {
                    let message = error.to_string();
                    if let Some(failure_info) =
                        classify_session_failure(None, None, Some(&error))
                    {
                        if self
                            .handle_session_expired(
                                ctx,
                                &failure_info,
                                Some(error),
                                None,
                            )
                            .map_err(|expired| Error::new(expired.to_string()))?
                        {
                            continue;
                        }
                    }
                    return Err(Error::new(message));
                }
            }
        }
    }

    /// hiro `_renew_lease_if_needed`：接近到期时续租。
    pub fn renew_lease_if_needed(
        &self,
        ctx: &mut RunContext,
        adam_id: Option<&str>,
    ) -> Result<()> {
        let Some(state) = ctx.lease_state.clone().filter(|state| state.active) else {
            return Ok(());
        };
        let buffer = ctx.lease_renew_buffer;
        if !state.needs_renew(Some(self.clock.now()), buffer) {
            return Ok(());
        }
        let log = get_logger("runtime");
        loop {
            let session = lock_mutex(&ctx.session_core).session.clone();
            let identity = sbsync_identity(&ctx.store_profile, &session)?;
            let options = LeaseRequestOptions {
                sync_type: SYNC_TYPE_LEASE,
                guid: None,
                now: Some(self.clock.now()),
            };
            match lease_renew(
                &ctx.traced_http,
                &identity,
                Some(state.clone()),
                adam_id,
                &options,
            ) {
                Ok(renewed) => {
                    log.info(&format!(
                        "lease: renewed (#{}, duration={}s)",
                        renewed.renew_count, renewed.duration_seconds
                    ));
                    ctx.lease_summary = Some(renewed.to_summary());
                    ctx.lease_state = Some(renewed);
                    return Ok(());
                }
                Err(error) => {
                    let message = error.to_string();
                    if let Some(failure_info) =
                        classify_session_failure(None, None, Some(&error))
                    {
                        if self
                            .handle_session_expired(
                                ctx,
                                &failure_info,
                                Some(error),
                                None,
                            )
                            .map_err(|expired| Error::new(expired.to_string()))?
                        {
                            continue;
                        }
                    }
                    return Err(Error::new(message));
                }
            }
        }
    }

    /// hiro `_stop_lease`：停止并清理 lease 状态，返回摘要 JSON。
    pub fn stop_lease(&self, ctx: &mut RunContext) -> Result<Option<Value>> {
        let log = get_logger("runtime");
        if let Some(state) = ctx.lease_state.take() {
            let stopped = lease_stop(Some(state), Some(self.clock.now()));
            let summary = stopped.to_summary();
            log.info(&format!(
                "lease: stopped (mode={}, renews={})",
                summary.stop_mode.as_deref().unwrap_or("-"),
                summary.renew_count
            ));
            ctx.lease_summary = Some(summary.clone());
            return Ok(Some(lease_summary_to_json(&summary)));
        }
        Ok(ctx.lease_summary.as_ref().map(lease_summary_to_json))
    }

    /// hiro `_execute_track_with_fallback`：按校验后的质量优先级链回退执行。
    ///
    /// hiro 只在 `PlaylistError.detail` 含 `quality` 时回退；reprise 的错误是
    /// 纯字符串，以 `select_variant` 的确定性消息前缀判定「质量不可用」。
    fn execute_with_fallback(
        &self,
        ctx: &RunContext,
        base: ExecuteTrackOptions<'_>,
        quality_priority: &[String],
    ) -> std::result::Result<Value, TrackError> {
        let log = get_logger("runtime");
        let priority: Vec<&str> = quality_priority.iter().map(String::as_str).collect();
        let candidates = quality_candidates(base.quality, &priority);
        let mut start_index = 0;
        let mut active_prefetched = base.prefetched;
        if let Some(prefetched) = base.prefetched {
            if prefetched.source == ctx.normalized_source.as_str() {
                if let Some(index) = candidates
                    .iter()
                    .position(|candidate| *candidate == prefetched.quality)
                {
                    start_index = index;
                    if index > 0 {
                        log.warning(&format!(
                            "quality {} unavailable; falling back to {}",
                            candidates[0], candidates[index]
                        ));
                    }
                } else {
                    active_prefetched = None;
                }
            } else {
                active_prefetched = None;
            }
        }
        for index in start_index..candidates.len() {
            let candidate = candidates[index].clone();
            let options = ExecuteTrackOptions {
                quality: candidate.as_str(),
                prefetched: if index == start_index {
                    active_prefetched
                } else {
                    None
                },
                ..base.clone()
            };
            match self.execute_single_track(ctx, options) {
                Ok(result) => {
                    let actual_codec = result
                        .get("verification")
                        .and_then(|value| value.get("actual"))
                        .and_then(|value| value.get("codec"))
                        .and_then(Value::as_str);
                    if let Some(warning) =
                        lossless_mismatch_warning(&candidate, actual_codec)
                    {
                        log.warning(&format!("lossless: {warning}"));
                    }
                    return Ok(result);
                }
                Err(TrackError::Net(error)) => {
                    let message = error.to_string();
                    if index + 1 < candidates.len()
                        && message.starts_with("no variant matches the requested quality")
                    {
                        log.warning(&format!(
                            "quality {} unavailable ({}); falling back to {}",
                            candidate,
                            message,
                            candidates[index + 1]
                        ));
                        continue;
                    }
                    return Err(TrackError::Net(error));
                }
                Err(other) => return Err(other),
            }
        }
        Err(TrackError::Net(Error::new(
            "no quality candidate available".to_owned(),
        )))
    }

    /// hiro `runtime.py` `run`：解析、下载、解密并打标单曲或集合。
    pub fn run(&self, options: &RunOptions) -> Result<Value> {
        let link = parse_link(&options.url)?;
        if link.kind == "station" {
            // hiro `run_radio`（电台录制）已降级为后续可选项。
            return Err(Error::new(
                "radio/station playback is not implemented yet (deferred as optional work)",
            ));
        }
        let quality = validate_quality(&options.quality)?;
        let video_quality = validate_video_quality(&options.video_quality)?;
        let concurrency = validate_concurrency(options.concurrency as usize)? as u32;
        let artwork_format = validate_artwork_format(&options.artwork_format)?;
        if let Some(template) = &options.name_template {
            validate_name_template(template)?;
        }
        if let Some(template) = &options.playlist_name_template {
            validate_name_template(template)?;
        }
        if let Some(template) = &options.dir_template {
            validate_dir_template(template)?;
        }
        if let Some(template) = &options.playlist_dir_template {
            validate_dir_template(template)?;
        }
        let disc_dir_template = match options.disc_dir_template.as_deref() {
            Some(raw) => Some(validate_disc_dir_template(raw)?),
            None => None,
        };
        let explicit_tag = validate_template_tag(&options.explicit_tag, "explicit_tag")?;
        let clean_tag = validate_template_tag(&options.clean_tag, "clean_tag")?;
        let apple_master_tag =
            validate_template_tag(&options.apple_master_tag, "apple_master_tag")?;
        let effective_template = options
            .name_template
            .as_deref()
            .unwrap_or(DEFAULT_NAME_TEMPLATE)
            .to_owned();
        let quality_priority = match options.quality_priority.as_deref() {
            Some(spec) => validate_quality_priority(spec)?,
            None => Vec::new(),
        };

        let mut ctx = self.prepare_run_context(&PrepareRunContextOptions {
            store_state: options.store_state.as_deref(),
            source: &options.source,
            session_path: options.session_path.as_deref(),
            cert_path: options.cert_path.as_deref(),
            relogin: options.relogin,
            email: options.email.as_deref(),
            password_file: options.password_file.as_deref(),
            password_provider: None,
            two_factor: options.two_factor.as_deref(),
            skip_precheck: options.skip_precheck,
            lease: options.lease,
        })?;
        ctx.lyrics_format = options.lyrics_format.clone();
        let media_outputs = options
            .media_outputs
            .enabled(options.fetch_lyrics, options.embed_artwork, options.save_sidecars);
        ctx.alac_repair = options.alac_repair;
        ctx.ffmpeg_verify = options.ffmpeg_verify;
        ctx.quality_priority = quality_priority.clone();
        ctx.save_playlist = options.save_playlist;
        ctx.muxer = options.muxer.trim().to_lowercase();
        ctx.progressive = options.progressive;
        ctx.resume = options.resume;
        ctx.fsync = options.fsync;
        ctx.segment_progress = options.segment_progress.clone();
        self.run_subscription_precheck(&mut ctx)
            .map_err(|error| Error::new(error.to_string()))?;
        if let Some(token) = &options.media_user_token {
            let mut core = lock_mutex(&ctx.session_core);
            core.media_user_token = Some(token.clone());
            core.media_user_token_source = Some("explicit".to_owned());
        }

        let validated = ValidatedRun {
            quality: &quality,
            video_quality: &video_quality,
            concurrency,
            artwork_format: &artwork_format,
            name_template: &effective_template,
            dir_template: options.dir_template.as_deref(),
            playlist_dir_template: options.playlist_dir_template.as_deref(),
            disc_dir_template: disc_dir_template.as_deref(),
            explicit_tag: &explicit_tag,
            clean_tag: &clean_tag,
            apple_master_tag: &apple_master_tag,
            default_dir_layout: options.default_dir_layout,
            media_outputs,
            quality_priority: &quality_priority,
        };
        // hiro 在预检后重新 parse_link（precheck 可能刷新会话/storefront）。
        let link = parse_link(&options.url)?;
        if is_collection_link(&link) {
            self.run_collection(&mut ctx, &link, options, &validated)
        } else {
            self.run_single(&mut ctx, &link, options, &validated)
        }
    }

    /// hiro `run` 的集合分支（album/playlist/artist/isrc）。
    fn run_collection(
        &self,
        ctx: &mut RunContext,
        link: &StoreLink,
        options: &RunOptions,
        validated: &ValidatedRun<'_>,
    ) -> Result<Value> {
        let log = get_logger("runtime");
        if let Some(tracks) = options.tracks.as_deref() {
            parse_track_selection(tracks)?;
        }
        let out_dir = resolve_batch_output_dir(options.out.as_deref())?;
        log.info(&format!(
            "link: kind={} id={} quality={} source={} (collection)",
            link.kind,
            link.resource_id,
            validated.quality,
            ctx.normalized_source.as_str(),
        ));
        self.ensure_run_certificate(ctx)?;
        let collection = self.resolve_catalog(ctx, link)?;
        let selected = select_tracks(&collection.tracks, options.tracks.as_deref())?;
        let is_default_layout = validated
            .default_dir_layout
            .unwrap_or(options.out.is_none());
        let is_playlist_collection = collection.kind == "playlist";
        let track_template = if is_playlist_collection && options.name_template.is_none() {
            options
                .playlist_name_template
                .as_deref()
                .unwrap_or(DEFAULT_PLAYLIST_NAME_TEMPLATE)
                .to_owned()
        } else {
            validated.name_template.to_owned()
        };
        let needs_stream_tags = [
            options.dir_template.as_deref(),
            options.playlist_dir_template.as_deref(),
            Some(track_template.as_str()),
        ]
        .iter()
        .any(|template| template_uses_deferred_fields(*template));

        let (mut summary_dir, track_dirs) = if needs_stream_tags {
            (out_dir.clone(), Vec::new())
        } else {
            let dirs = selected
                .iter()
                .map(|track| {
                    track_output_dir(
                        &out_dir,
                        track,
                        &collection.kind,
                        &TrackDirOptions {
                            is_default: is_default_layout,
                            dir_template: validated.dir_template,
                            playlist_dir_template: validated.playlist_dir_template,
                            disc_dir_template: validated.disc_dir_template,
                            playlist_name: if is_playlist_collection {
                                Some(collection.title.as_str())
                            } else {
                                None
                            },
                            playlist_artist: None,
                            codec: None,
                            quality: None,
                            explicit_tag: validated.explicit_tag,
                            clean_tag: validated.clean_tag,
                            apple_master_tag: validated.apple_master_tag,
                        },
                    )
                })
                .collect::<Result<Vec<PathBuf>>>()?;
            let mut unique_dirs: Vec<PathBuf> = Vec::new();
            for dir in &dirs {
                if !unique_dirs.contains(dir) {
                    unique_dirs.push(dir.clone());
                }
            }
            let summary = if unique_dirs.len() == 1 {
                unique_dirs[0].clone()
            } else {
                out_dir.clone()
            };
            (summary, dirs)
        };
        log.info(&format!(
            "catalog: {} {} ({}) -> {}/{} tracks via {}",
            collection.kind,
            collection.resource_id,
            if collection.title.is_empty() { "untitled" } else { &collection.title },
            selected.len(),
            collection.tracks.len(),
            collection.source,
        ));

        // 下载前一次性发出全部曲目名，GUI 据此预置对齐的曲目行。
        if let Some(cb) = options.track_progress.as_ref() {
            let labels = selected
                .iter()
                .map(|track| {
                    if track.title.is_empty() {
                        track.adam_id.clone()
                    } else {
                        track.title.clone()
                    }
                })
                .collect();
            (cb)(TrackProgress::List { labels });
        }

        let mut succeeded: Vec<Value> = Vec::new();
        let mut failed: Vec<Value> = Vec::new();
        // 解析器闭包需要 Fn（dyn Fn），共享可变状态用 Mutex（并发 worker 共享）。
        let used_names = Mutex::new(HashSet::new());
        // hiro：非流标签播放列表在循环前直接写集合封面到首个曲目目录
        // （`_write_collection_cover`）。
        let mut playlist_cover: Option<String> = None;
        if is_playlist_collection && !selected.is_empty() && !needs_stream_tags {
            playlist_cover = write_collection_cover(
                &track_dirs[0],
                &collection,
                ctx,
                validated.media_outputs,
                options.artwork_size,
                validated.artwork_format,
                options.overwrite,
            )
            .map(|path| path.to_string_lossy().into_owned());
        }

        self.start_lease(ctx)?;
        let lease_result = (|| -> Result<()> {
            // 目录组共享标签 + 预取流（hiro `_prefetch_dir_group_tags`）。
            let collection_dir_tmpl = effective_dir_template(
                &collection.kind,
                is_default_layout,
                validated.dir_template,
                validated.playlist_dir_template,
                if is_playlist_collection {
                    Some(collection.title.as_str())
                } else {
                    None
                },
            );
            let collection_needs_dir_stream =
                template_uses_stream_fields(collection_dir_tmpl.as_deref());
            let collection_group_keys: Vec<Option<String>> = selected
                .iter()
                .map(|track| {
                    dir_group_key(
                        Some(track),
                        &collection.kind,
                        None,
                        &collection.resource_id,
                        if is_playlist_collection {
                            Some(collection.title.as_str())
                        } else {
                            None
                        },
                    )
                })
                .collect();
            // 探测/执行共用的曲目链接（hiro 两处同款构造）。
            let probe_links: Vec<StoreLink> = selected
                .iter()
                .map(|track| StoreLink {
                    kind: if matches!(track.kind.as_str(), "music-video" | "music-videos") {
                        "music-video".to_owned()
                    } else {
                        "song".to_owned()
                    },
                    resource_id: track.adam_id.clone(),
                    storefront: Some(collection.storefront.clone()),
                    url: link.url.clone(),
                    track_id: Some(track.adam_id.clone()),
                })
                .collect();
            let mut dir_group_tags: HashMap<String, (String, String)> = HashMap::new();
            let mut prefetched_streams: HashMap<usize, PrefetchedTrack> = HashMap::new();
            if collection_needs_dir_stream && selected.len() > 1 {
                let probe_items: Vec<PrefetchGroupItem<'_>> = selected
                    .iter()
                    .enumerate()
                    .map(|(pos, track)| PrefetchGroupItem {
                        pos,
                        link: &probe_links[pos],
                        adam_id: &track.adam_id,
                        group_key: collection_group_keys[pos].clone(),
                        needs_dir_stream: true,
                    })
                    .collect();
                let (tags, streams) = self.prefetch_dir_group_tags(
                    ctx,
                    &probe_items,
                    validated.quality,
                    validated.quality_priority,
                    validated.video_quality,
                );
                dir_group_tags = tags;
                prefetched_streams = streams;
            }
            // 按目录序保留文件名（在任何下载开始前）。
            let targets: Vec<PathBuf> = if needs_stream_tags {
                vec![out_dir.clone(); selected.len()]
            } else {
                selected
                    .iter()
                    .zip(track_dirs.iter())
                    .enumerate()
                    .map(|(pos, (track, track_dir))| {
                        unique_batch_target(
                            track_dir,
                            track,
                            &track_template,
                            &mut used_names.lock().unwrap(),
                            &BatchTargetOptions {
                                playlist_index: if is_playlist_collection {
                                    Some((pos + 1) as i64)
                                } else {
                                    None
                                },
                                playlist_name: if is_playlist_collection {
                                    Some(collection.title.as_str())
                                } else {
                                    None
                                },
                                playlist_artist: None,
                                codec: None,
                                quality: None,
                                explicit_tag: validated.explicit_tag,
                                clean_tag: validated.clean_tag,
                                apple_master_tag: validated.apple_master_tag,
                            },
                        )
                    })
                    .collect::<Result<Vec<PathBuf>>>()?
            };
            if options.overwrite && !needs_stream_tags {
                *lock_mutex(&ctx.cover_positions) = targets
                    .iter()
                    .enumerate()
                    .map(|(pos, path)| (path.clone(), pos as i64))
                    .collect::<HashMap<_, _>>();
            }

            // B3b：per-track 工作提取为 run_one 闭包（共享状态按引用捕获），
            // 串行循环与 scoped 线程共用（B3b 并发）。
            let run_one = |pos: usize, track: &CatalogTrack, ctx: &RunContext| -> (bool, Value) {
                // 逐曲进度：曲目开始（GUI 据此渲染逐曲行并拿到曲目总数）。
                if let Some(cb) = options.track_progress.as_ref() {
                    (cb)(TrackProgress::Started {
                        index: pos,
                        total: selected.len(),
                        label: if track.title.is_empty() {
                            track.adam_id.clone()
                        } else {
                            track.title.clone()
                        },
                    });
                }
                let resolved_holder = RefCell::new(Vec::new());
                let track_link = &probe_links[pos];
                let mut resolver: Option<Box<TargetResolver<'_>>> = None;
                let target: &Path = if needs_stream_tags {
                    log.info(&format!(
                        "track {}/{}: id={}{}",
                        pos + 1,
                        selected.len(),
                        track.adam_id,
                        if track.title.is_empty() {
                            String::new()
                        } else {
                            format!(" title={:?}", track.title)
                        },
                    ));
                    // 非 move 闭包：共享借用（RefCell 内部可变性保证 Fn）。
                    let closure = |codec_tag: &str,
                                        quality_tag: &str,
                                        resolved_track: Option<&CatalogTrack>| 
                        -> Result<PathBuf> {
                        let naming_track =
                            resolved_track.cloned().unwrap_or_else(|| track.clone());
                        // 目录组预解析的共享 (codec, quality) 优先（hiro
                        // `dir_group_tags.get(group_key, (codec_tag, quality_tag))`）。
                        let (dir_codec, dir_quality) = collection_group_keys[pos]
                            .as_deref()
                            .and_then(|key| dir_group_tags.get(key))
                            .map(|(codec, quality)| (codec.as_str(), quality.as_str()))
                            .unwrap_or((codec_tag, quality_tag));
                        let track_dir = track_output_dir(
                            &out_dir,
                            &naming_track,
                            &collection.kind,
                            &TrackDirOptions {
                                is_default: is_default_layout,
                                dir_template: validated.dir_template,
                                playlist_dir_template: validated.playlist_dir_template,
                                disc_dir_template: validated.disc_dir_template,
                                playlist_name: if is_playlist_collection {
                                    Some(collection.title.as_str())
                                } else {
                                    None
                                },
                                playlist_artist: None,
                                codec: Some(dir_codec),
                                quality: Some(dir_quality),
                                explicit_tag: validated.explicit_tag,
                                clean_tag: validated.clean_tag,
                                apple_master_tag: validated.apple_master_tag,
                            },
                        )?;
                        let resolved = unique_batch_target(
                            &track_dir,
                            &naming_track,
                            &track_template,
                            &mut used_names.lock().unwrap(),
                            &BatchTargetOptions {
                                playlist_index: if is_playlist_collection {
                                    Some((pos + 1) as i64)
                                } else {
                                    None
                                },
                                playlist_name: if is_playlist_collection {
                                    Some(collection.title.as_str())
                                } else {
                                    None
                                },
                                playlist_artist: None,
                                codec: Some(codec_tag),
                                quality: Some(quality_tag),
                                explicit_tag: validated.explicit_tag,
                                clean_tag: validated.clean_tag,
                                apple_master_tag: validated.apple_master_tag,
                            },
                        )?;
                        resolved_holder.borrow_mut().push(resolved.clone());
                        Ok(resolved)
                    };
                    resolver = Some(Box::new(closure));
                    out_dir.as_path()
                } else {
                    log.info(&format!(
                        "track {}/{}: id={}{} -> {}",
                        pos + 1,
                        selected.len(),
                        track.adam_id,
                        if track.title.is_empty() {
                            String::new()
                        } else {
                            format!(" title={:?}", track.title)
                        },
                        targets[pos].display(),
                    ));
                    targets[pos].as_path()
                };
                let cover_position = if options.overwrite && needs_stream_tags {
                    Some(pos as i64)
                } else {
                    None
                };
                let mut base_options = ExecuteTrackOptions {
                    link: &track_link,
                    adam_id: &track.adam_id,
                    target,
                    quality: validated.quality,
                    overwrite: options.overwrite,
                    track_meta: Some(track.clone()),
                    embed_metadata: options.embed_metadata,
                    outputs: Some(validated.media_outputs),
                    artwork_size: options.artwork_size,
                    artwork_format: validated.artwork_format,
                    faststart: options.faststart,
                    concurrency: validated.concurrency,
                    video_quality: Some(validated.video_quality),
                    write_track_cover: !is_playlist_collection,
                    target_resolver: resolver.as_ref().map(|boxed| &**boxed),
                    prefetched: prefetched_streams.get(&pos),
                    cover_position,
                    segment_progress: None,
                    byte_progress: options.track_progress.as_ref().map(|cb| {
                        let cb = cb.clone();
                        Arc::new(move |bytes| {
                            (cb)(TrackProgress::Transferred {
                                index: pos,
                                bytes,
                            });
                        }) as Arc<dyn Fn(u64) + Send + Sync>
                    }),
                };
                // 每曲 segment 进度覆盖：归因到当前曲（index=pos），同时保留原回调
                // （FileSteps 语义，供单曲/总体进度条使用）。
                if let Some(cb) = options.track_progress.as_ref() {
                    let cb = cb.clone();
                    let original = ctx.segment_progress.clone();
                    base_options.segment_progress = Some(Arc::new(move |done, total| {
                        (cb)(TrackProgress::Bytes {
                            index: pos,
                            done,
                            total,
                        });
                        if let Some(orig) = &original {
                            (orig)(done, total);
                        }
                    }));
                }
                let outcome =
                    match self.execute_with_fallback(ctx, base_options, validated.quality_priority)
                    {
                    Ok(result) => (true, track_success_payload(pos + 1, track, &result)),
                    Err(error) => {
                        log.error(&format!(
                            "track {}/{} failed (id={}): {}",
                            pos + 1,
                            selected.len(),
                            track.adam_id,
                            error,
                        ));
                        let output = resolved_holder
                            .borrow()
                            .last()
                            .map(|path| path.to_string_lossy().into_owned())
                            .unwrap_or_else(|| target.to_string_lossy().into_owned());
                        (false, json!({
                            "index": pos + 1,
                            "adam_id": track.adam_id,
                            "title": track.title,
                            "output": output,
                            "error_type": match error {
                                TrackError::Net(_) => "Error",
                                TrackError::Session(_) => "SessionExpired",
                            },
                            "error": error.to_string(),
                        }))
                    }
                };
                // 逐曲进度：曲目结束。
                if let Some(cb) = options.track_progress.as_ref() {
                    (cb)(TrackProgress::Finished {
                        index: pos,
                        ok: outcome.0,
                    });
                }
                outcome
            };
            let song_concurrency = options.song_concurrency.max(1) as usize;
            // hiro `_run_song_jobs` 守卫：lease 启用、song_concurrency<=1 或仅一首 → 串行。
            let concurrent = !options.lease && song_concurrency > 1 && selected.len() > 1;
            // 回退标记：并发 worker 崩溃（panic）时放弃并发结果，整集合改串行重跑。
            let mut ran_serial = false;
            if concurrent {
                let results = Mutex::new(
                    selected.iter().map(|_| None).collect::<Vec<Option<(bool, Value)>>>(),
                );
                let results_ref = &results;
                let run_one_ref = &run_one;
                let ctx_shared: &RunContext = ctx;
                let sem = Arc::new(WorkSemaphore::new(song_concurrency));
                let any_panicked = Arc::new(Mutex::new(false));
                std::thread::scope(|scope| {
                    let mut handles = Vec::new();
                    for (pos, track) in selected.iter().enumerate() {
                        let sem = Arc::clone(&sem);
                        let any_panicked = Arc::clone(&any_panicked);
                        handles.push(scope.spawn(move || {
                            let _permit = sem.acquire();
                            // catch_unwind：单个 worker 崩溃不炸整轮，仅标记「并发失败」→ 触发串行回退。
                            let outcome =
                                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                    run_one_ref(pos, track, ctx_shared)
                                }));
                            match outcome {
                                Ok((ok, payload)) => {
                                    results_ref.lock().unwrap()[pos] = Some((ok, payload));
                                }
                                Err(_) => {
                                    *any_panicked.lock().unwrap() = true;
                                }
                            }
                        }));
                    }
                    for h in handles {
                        if h.join().is_err() {
                            *any_panicked.lock().unwrap() = true;
                        }
                    }
                });
                if *any_panicked.lock().unwrap() {
                    log.error("concurrent download worker crashed; falling back to serial re-run of the whole collection");
                    // 重置文件名去重状态，避免并发半途的 used_names 残留影响串行重跑命名。
                    used_names.lock().unwrap().clear();
                    ran_serial = true;
                } else {
                    for slot in results.into_inner().unwrap() {
                        match slot {
                            Some((true, v)) => succeeded.push(v),
                            Some((false, v)) => failed.push(v),
                            None => {}
                        }
                    }
                }
            }
            if !concurrent || ran_serial {
                // 串行路径：lease 启用、song_concurrency<=1 或仅一首；或并发崩溃后的回退。
                for (pos, track) in selected.iter().enumerate() {
                    self.renew_lease_if_needed(ctx, Some(&track.adam_id))?;
                    let (ok, payload) = run_one(pos, track, ctx);
                    if ok {
                        succeeded.push(payload);
                    } else {
                        failed.push(payload);
                    }
                }
            }
            Ok(())
        })();
        let lease_summary = self.stop_lease(ctx)?;
        lease_result?;

        // hiro：流标签集合从成功曲目输出聚合写入目录，覆盖 summary_dir 并写
        // 集合封面（`_write_collection_cover`）。
        if needs_stream_tags && !succeeded.is_empty() {
            let mut written_dirs: Vec<PathBuf> = Vec::new();
            for item in &succeeded {
                if let Some(output) = item
                    .get("output")
                    .and_then(Value::as_str)
                    .filter(|output| !output.is_empty())
                {
                    if let Some(parent) = Path::new(output).parent() {
                        let parent = parent.to_path_buf();
                        if !written_dirs.contains(&parent) {
                            written_dirs.push(parent);
                        }
                    }
                }
            }
            if written_dirs.len() == 1 {
                summary_dir = written_dirs[0].clone();
            }
            if is_playlist_collection {
                for written_dir in &written_dirs {
                    if let Some(cover) = write_collection_cover(
                        written_dir,
                        &collection,
                        ctx,
                        validated.media_outputs,
                        options.artwork_size,
                        validated.artwork_format,
                        options.overwrite,
                    ) {
                        if playlist_cover.is_none() {
                            playlist_cover = Some(cover.to_string_lossy().into_owned());
                        }
                    }
                }
            }
        }
        // hiro：`_write_batch_playlist`（save_playlist 时导出 playlist.m3u8）。
        let playlist_path = write_batch_playlist(&summary_dir, &succeeded, ctx);

        let mut collection_dict = collection.to_dict();
        collection_dict.insert("selected_tracks".to_owned(), json!(selected.len()));
        if let Some(cover) = &playlist_cover {
            collection_dict.insert("artwork_sidecar".to_owned(), json!(cover));
        }
        let (relogged_in, fps_cert) = {
            let core = lock_mutex(&ctx.session_core);
            (core.relogged_in, core.cert_info.clone())
        };
        Ok(json!({
            "mode": "batch",
            "source": ctx.normalized_source.as_str(),
            "link": link.to_json(),
            "collection": collection_dict,
            "quality": validated.quality,
            "name_template": track_template,
            "output_dir": summary_dir.to_string_lossy(),
            "total": selected.len(),
            "succeeded_count": succeeded.len(),
            "failed_count": failed.len(),
            "succeeded": succeeded,
            "failed": failed,
            "concurrency": validated.concurrency,
            "song_concurrency": options.song_concurrency,
            "relogged_in": relogged_in,
            "precheck": ctx.precheck,
            "lease": lease_summary.unwrap_or(Value::Null),
            "playlist": playlist_path,
            "control_requests": ctx.traced_http.control_requests().iter().map(|request| json!({
                "method": request.method,
                "host": request.host,
                "path": request.path,
                "status": request.status,
            })).collect::<Vec<_>>(),
            "media_request_count": ctx.traced_http.media_request_count(),
            "fps_cert": fps_cert,
        }))
    }

    /// hiro `run` 的单曲分支。
    fn run_single(
        &self,
        ctx: &mut RunContext,
        link: &StoreLink,
        options: &RunOptions,
        validated: &ValidatedRun<'_>,
    ) -> Result<Value> {
        let log = get_logger("runtime");
        let adam_id = link
            .track_id
            .clone()
            .unwrap_or_else(|| link.resource_id.clone());
        if let Some(tracks) = options.tracks.as_deref() {
            parse_track_selection(tracks)?;
            select_tracks(&[adam_id.clone()], Some(tracks))?;
        }
        log.info(&format!(
            "link: kind={} id={} quality={} source={}",
            link.kind,
            adam_id,
            validated.quality,
            ctx.normalized_source.as_str(),
        ));
        let out_is_dir = is_directory_output(options.out.as_deref())
            || (options.default_dir_layout == Some(true)
                && options.out.is_some()
                && expanduser(options.out.as_deref().unwrap_or("")).extension().is_none());
        let use_name_template =
            options.out.is_none() || out_is_dir || options.name_template.is_some();
        let mut single_meta: Option<CatalogTrack> = None;
        if use_name_template || validated.dir_template.is_some() {
            single_meta = self.resolve_song_meta(ctx, link, &adam_id);
        }
        let single_name_template = if use_name_template {
            Some(validated.name_template)
        } else {
            None
        };
        let single_needs_stream_tags = template_uses_deferred_fields(validated.dir_template)
            || template_uses_deferred_fields(single_name_template);

        let mut resolver: Option<Box<TargetResolver<'_>>> = None;
        let target: PathBuf = if single_needs_stream_tags {
            let base = match options.out.as_deref() {
                None => PathBuf::from("downloads"),
                Some(raw) => expanduser(raw),
            };
            // 非 move 闭包：共享借用 single_meta 等（稍后还要 clone）。
            let closure = |codec_tag: &str,
                           quality_tag: &str,
                           resolved_track: Option<&CatalogTrack>| 
                -> Result<PathBuf> {
                resolve_single_output(
                    options.out.as_deref(),
                    &adam_id,
                    &link.kind,
                    &SingleOutputOptions {
                        track: resolved_track.or(single_meta.as_ref()),
                        name_template: single_name_template,
                        dir_template: validated.dir_template,
                        disc_dir_template: validated.disc_dir_template,
                        default_dir_layout: validated.default_dir_layout,
                        codec: Some(codec_tag),
                        quality: Some(quality_tag),
                        explicit_tag: validated.explicit_tag,
                        clean_tag: validated.clean_tag,
                        apple_master_tag: validated.apple_master_tag,
                    },
                )
            };
            resolver = Some(Box::new(closure));
            base
        } else {
            resolve_single_output(
                options.out.as_deref(),
                &adam_id,
                &link.kind,
                &SingleOutputOptions {
                    track: single_meta.as_ref(),
                    name_template: single_name_template,
                    dir_template: validated.dir_template,
                    disc_dir_template: validated.disc_dir_template,
                    default_dir_layout: validated.default_dir_layout,
                    codec: None,
                    quality: None,
                    explicit_tag: validated.explicit_tag,
                    clean_tag: validated.clean_tag,
                    apple_master_tag: validated.apple_master_tag,
                },
            )?
        };

        self.start_lease(ctx)?;
        let outcome = (|| -> Result<Value> {
            let base_options = ExecuteTrackOptions {
                link,
                adam_id: &adam_id,
                target: &target,
                quality: validated.quality,
                overwrite: options.overwrite,
                track_meta: single_meta.clone(),
                embed_metadata: options.embed_metadata,
                outputs: Some(validated.media_outputs),
                artwork_size: options.artwork_size,
                artwork_format: validated.artwork_format,
                faststart: options.faststart,
                concurrency: validated.concurrency,
                video_quality: Some(validated.video_quality),
                write_track_cover: true,
                target_resolver: resolver.as_ref().map(|boxed| &**boxed),
                prefetched: None,
                cover_position: None,
                segment_progress: None,
                byte_progress: options.track_progress.as_ref().map(|cb| {
                    let cb = cb.clone();
                    Arc::new(move |bytes| {
                        (cb)(TrackProgress::Transferred { index: 0, bytes });
                    }) as Arc<dyn Fn(u64) + Send + Sync>
                }),
            };
            self.execute_with_fallback(ctx, base_options, validated.quality_priority)
                .map_err(|error| Error::new(error.to_string()))
        })();
        let lease_summary = self.stop_lease(ctx)?;
        let mut result = outcome?;
        result["lease"] = lease_summary.unwrap_or(Value::Null);
        Ok(result)
    }

    /// hiro `run_batch`：在共享会话/lease 状态下处理多个媒体 URL。
    ///
    /// B3c 顺序版：队列循环顺序执行（hiro `_run_song_jobs` 并发版在 B3b
    /// 落地）；station/radio 链接记为失败（radio 已降级为后续可选项，hiro
    /// 走 `run_radio`）；hiro 的 `prefetch_song_metadata` 批量预取未引入
    /// （`single_track` 在 `track_meta` 缺失时惰性解析，行为等价）。
    pub fn run_batch(&self, urls: &[String], options: &RunOptions) -> Result<Value> {
        let log = get_logger("runtime");
        // 校验：与 `run` 同款（hiro 3720-3741；radio 专属的 duration/
        // track_limit/subtitles 参数随 radio 降级跳过）。
        let quality = validate_quality(&options.quality)?;
        let video_quality = validate_video_quality(&options.video_quality)?;
        let concurrency = validate_concurrency(options.concurrency as usize)? as u32;
        let artwork_format = validate_artwork_format(&options.artwork_format)?;
        if let Some(template) = &options.name_template {
            validate_name_template(template)?;
        }
        if let Some(template) = &options.playlist_name_template {
            validate_name_template(template)?;
        }
        if let Some(template) = &options.dir_template {
            validate_dir_template(template)?;
        }
        if let Some(template) = &options.playlist_dir_template {
            validate_dir_template(template)?;
        }
        let disc_dir_template = match options.disc_dir_template.as_deref() {
            Some(raw) => Some(validate_disc_dir_template(raw)?),
            None => None,
        };
        let explicit_tag = validate_template_tag(&options.explicit_tag, "explicit_tag")?;
        let clean_tag = validate_template_tag(&options.clean_tag, "clean_tag")?;
        let apple_master_tag =
            validate_template_tag(&options.apple_master_tag, "apple_master_tag")?;
        let effective_template = options
            .name_template
            .as_deref()
            .unwrap_or(DEFAULT_NAME_TEMPLATE)
            .to_owned();
        let quality_priority = match options.quality_priority.as_deref() {
            Some(spec) => validate_quality_priority(spec)?,
            None => Vec::new(),
        };
        let url_list: Vec<&str> = urls
            .iter()
            .map(|url| url.trim())
            .filter(|url| !url.is_empty())
            .collect();
        if url_list.is_empty() {
            return Err(Error::new(
                "at least one URL is required for batch run",
            ));
        }
        if let Some(tracks) = options.tracks.as_deref() {
            parse_track_selection(tracks)?;
        }
        let out_dir = resolve_batch_output_dir(options.out.as_deref())?;
        let is_default_layout = options.default_dir_layout.unwrap_or(options.out.is_none());

        // 共享 ctx（hiro `_prepare_run_context` + 字段写入，与 `run` 同款）。
        let mut ctx = self.prepare_run_context(&PrepareRunContextOptions {
            store_state: options.store_state.as_deref(),
            source: &options.source,
            session_path: options.session_path.as_deref(),
            cert_path: options.cert_path.as_deref(),
            relogin: options.relogin,
            email: options.email.as_deref(),
            password_file: options.password_file.as_deref(),
            password_provider: None,
            two_factor: options.two_factor.as_deref(),
            skip_precheck: options.skip_precheck,
            lease: options.lease,
        })?;
        ctx.lyrics_format = options.lyrics_format.clone();
        let media_outputs = options
            .media_outputs
            .enabled(options.fetch_lyrics, options.embed_artwork, options.save_sidecars);
        ctx.alac_repair = options.alac_repair;
        ctx.ffmpeg_verify = options.ffmpeg_verify;
        ctx.quality_priority = quality_priority.clone();
        ctx.save_playlist = options.save_playlist;
        ctx.muxer = options.muxer.trim().to_lowercase();
        ctx.progressive = options.progressive;
        ctx.resume = options.resume;
        ctx.fsync = options.fsync;
        ctx.segment_progress = options.segment_progress.clone();
        if let Some(token) = &options.media_user_token {
            let mut core = lock_mutex(&ctx.session_core);
            core.media_user_token = Some(token.clone());
            core.media_user_token_source = Some("explicit".to_owned());
        }

        // URL 解析：解析失败直接进 failed（hiro 3776-3802）。
        let mut parsed_links: Vec<StoreLink> = Vec::new();
        let mut succeeded: Vec<Value> = Vec::new();
        let mut failed: Vec<Value> = Vec::new();
        for raw_url in &url_list {
            match parse_link(raw_url) {
                Ok(link) => parsed_links.push(link),
                Err(error) => {
                    log.error(&format!(
                        "batch input invalid ({}): {}",
                        sanitize_url(raw_url),
                        error
                    ));
                    failed.push(json!({
                        "url": raw_url,
                        "adam_id": null,
                        "title": "",
                        "error_type": "Error",
                        "error": error.to_string(),
                    }));
                }
            }
        }

        // 全 station 批次：跳过预检/证书（hiro `all_stations`；各 station 的
        // run_radio 自带预检）。reprised：station 一律记失败，预检照跑无碍。
        let all_stations = !parsed_links.is_empty()
            && parsed_links.iter().all(|link| link.kind == "station")
            && failed.is_empty();
        if !all_stations {
            self.run_subscription_precheck(&mut ctx)
                .map_err(|error| Error::new(error.to_string()))?;
            self.ensure_run_certificate(&mut ctx)?;
        }

        let validated = ValidatedRun {
            quality: &quality,
            video_quality: &video_quality,
            concurrency,
            artwork_format: &artwork_format,
            name_template: &effective_template,
            dir_template: options.dir_template.as_deref(),
            playlist_dir_template: options.playlist_dir_template.as_deref(),
            disc_dir_template: disc_dir_template.as_deref(),
            explicit_tag: &explicit_tag,
            clean_tag: &clean_tag,
            apple_master_tag: &apple_master_tag,
            default_dir_layout: options.default_dir_layout,
            media_outputs,
            quality_priority: &quality_priority,
        };
        let batch_needs_stream_tags = [
            options.dir_template.as_deref(),
            options.playlist_dir_template.as_deref(),
            Some(effective_template.as_str()),
            options.playlist_name_template.as_deref(),
        ]
        .iter()
        .any(|template| template_uses_deferred_fields(*template));

        // 分类：station / 集合 / 单曲（hiro 3809-3910）。
        let mut station_links: Vec<StoreLink> = Vec::new();
        let mut collections: Vec<Value> = Vec::new();
        let mut playlist_collections: HashMap<usize, CatalogCollection> = HashMap::new();
        let mut queue: Vec<BatchQueueItem> = Vec::new();
        let mut queue_dirs: Vec<PathBuf> = Vec::new();
        for link in &parsed_links {
            if link.kind == "station" {
                station_links.push(link.clone());
                continue;
            }
            if is_collection_link(link) {
                let collection = match self.resolve_catalog(&mut ctx, link) {
                    Ok(collection) => collection,
                    Err(error) => {
                        log.error(&format!(
                            "catalog resolution failed ({} {}): {}",
                            link.kind, link.resource_id, error
                        ));
                        failed.push(json!({
                            "url": link.url,
                            "adam_id": link.resource_id,
                            "title": "",
                            "error_type": "Error",
                            "error": error.to_string(),
                        }));
                        continue;
                    }
                };
                let selected =
                    match select_tracks(&collection.tracks, options.tracks.as_deref()) {
                        Ok(selected) => selected,
                        Err(error) => {
                            log.error(&format!(
                                "catalog resolution failed ({} {}): {}",
                                link.kind, link.resource_id, error
                            ));
                            failed.push(json!({
                                "url": link.url,
                                "adam_id": link.resource_id,
                                "title": "",
                                "error_type": "Error",
                                "error": error.to_string(),
                            }));
                            continue;
                        }
                    };
                let mut collection_dict = collection.to_dict();
                collection_dict.insert("selected_tracks".to_owned(), json!(selected.len()));
                collections.push(Value::Object(collection_dict));
                let col_idx = collections.len() - 1;
                if collection.kind == "playlist" && !selected.is_empty() {
                    playlist_collections.insert(col_idx, collection.clone());
                }
                log.info(&format!(
                    "catalog: {} {} ({}) -> {}/{} tracks via {}",
                    collection.kind,
                    collection.resource_id,
                    if collection.title.is_empty() { "untitled" } else { &collection.title },
                    selected.len(),
                    collection.tracks.len(),
                    collection.source,
                ));
                for (col_pos, track) in selected.iter().enumerate() {
                    let track_link = StoreLink {
                        kind: if matches!(track.kind.as_str(), "music-video" | "music-videos") {
                            "music-video".to_owned()
                        } else {
                            "song".to_owned()
                        },
                        resource_id: track.adam_id.clone(),
                        storefront: Some(collection.storefront.clone()),
                        url: link.url.clone(),
                        track_id: Some(track.adam_id.clone()),
                    };
                    if !batch_needs_stream_tags {
                        queue_dirs.push(track_output_dir(
                            &out_dir,
                            track,
                            &collection.kind,
                            &TrackDirOptions {
                                is_default: is_default_layout,
                                dir_template: validated.dir_template,
                                playlist_dir_template: validated.playlist_dir_template,
                                disc_dir_template: validated.disc_dir_template,
                                playlist_name: if collection.kind == "playlist" {
                                    Some(collection.title.as_str())
                                } else {
                                    None
                                },
                                playlist_artist: None,
                                codec: None,
                                quality: None,
                                explicit_tag: validated.explicit_tag,
                                clean_tag: validated.clean_tag,
                                apple_master_tag: validated.apple_master_tag,
                            },
                        )?);
                    }
                    queue.push(BatchQueueItem {
                        link: track_link,
                        adam_id: track.adam_id.clone(),
                        track_meta: Some(track.clone()),
                        track_kind: track.kind.clone(),
                        item_kind: collection.kind.clone(),
                        playlist_title: if collection.kind == "playlist" {
                            collection.title.clone()
                        } else {
                            String::new()
                        },
                        playlist_index: if collection.kind == "playlist" {
                            Some((col_pos + 1) as i64)
                        } else {
                            None
                        },
                        collection_index: Some(col_idx),
                    });
                }
                // 非流标签播放列表：队列构造时即写集合封面（hiro 3871-3888）。
                if collection.kind == "playlist"
                    && !selected.is_empty()
                    && !batch_needs_stream_tags
                {
                    let cover_dir = track_output_dir(
                        &out_dir,
                        &selected[0],
                        &collection.kind,
                        &TrackDirOptions {
                            is_default: is_default_layout,
                            dir_template: validated.dir_template,
                            playlist_dir_template: validated.playlist_dir_template,
                            disc_dir_template: validated.disc_dir_template,
                            playlist_name: Some(collection.title.as_str()),
                            playlist_artist: None,
                            codec: None,
                            quality: None,
                            explicit_tag: validated.explicit_tag,
                            clean_tag: validated.clean_tag,
                            apple_master_tag: validated.apple_master_tag,
                        },
                    )?;
                    if let Some(cover) = write_collection_cover(
                        &cover_dir,
                        &collection,
                        &ctx,
                        validated.media_outputs,
                        options.artwork_size,
                        validated.artwork_format,
                        options.overwrite,
                    ) {
                        assign_playlist_cover(
                            &mut collections,
                            col_idx,
                            &cover.to_string_lossy(),
                        );
                    }
                }
            } else {
                // 单曲（hiro 3889-3910）。
                let adam_id = link
                    .track_id
                    .clone()
                    .unwrap_or_else(|| link.resource_id.clone());
                let single_kind =
                    if matches!(link.kind.as_str(), "music-video" | "music-videos") {
                        "music-video"
                    } else {
                        "song"
                    }
                    .to_owned();
                let single_meta = self.resolve_song_meta(&mut ctx, link, &adam_id);
                if !batch_needs_stream_tags {
                    let naming = single_meta.clone().unwrap_or(CatalogTrack {
                        adam_id: adam_id.clone(),
                        kind: single_kind.clone(),
                        ..Default::default()
                    });
                    queue_dirs.push(track_output_dir(
                        &out_dir,
                        &naming,
                        &single_kind,
                        &TrackDirOptions {
                            is_default: is_default_layout,
                            dir_template: validated.dir_template,
                            playlist_dir_template: validated.playlist_dir_template,
                            disc_dir_template: validated.disc_dir_template,
                            playlist_name: None,
                            playlist_artist: None,
                            codec: None,
                            quality: None,
                            explicit_tag: validated.explicit_tag,
                            clean_tag: validated.clean_tag,
                            apple_master_tag: validated.apple_master_tag,
                        },
                    )?);
                }
                queue.push(BatchQueueItem {
                    link: link.clone(),
                    adam_id,
                    track_meta: single_meta,
                    track_kind: link.kind.clone(),
                    item_kind: single_kind,
                    playlist_title: String::new(),
                    playlist_index: None,
                    collection_index: None,
                });
            }
        }

        // hiro：`used_names` 在 lease/try 之前声明（文件名预留跨队列共享）。
        let used_names = RefCell::new(HashSet::new());
        if !queue.is_empty() {
            self.start_lease(&mut ctx)?;
        }
        let loop_result = (|| -> Result<()> {
            // 目录组键 + 探测 + 预取（hiro 3924-3971）。
            let mut batch_group_keys: Vec<Option<String>> = Vec::with_capacity(queue.len());
            for item in &queue {
                let item_playlist = item.item_kind == "playlist";
                let item_playlist_name = if item_playlist && !item.playlist_title.is_empty() {
                    Some(item.playlist_title.as_str())
                } else {
                    None
                };
                batch_group_keys.push(dir_group_key(
                    item.track_meta.as_ref(),
                    &item.item_kind,
                    item.collection_index.map(|index| index as i64),
                    "",
                    item_playlist_name,
                ));
            }
            let mut batch_dir_group_tags: HashMap<String, (String, String)> = HashMap::new();
            let mut batch_prefetched: HashMap<usize, PrefetchedTrack> = HashMap::new();
            if batch_needs_stream_tags && queue.len() > 1 {
                let probe_items: Vec<PrefetchGroupItem<'_>> = queue
                    .iter()
                    .enumerate()
                    .map(|(index, item)| {
                        let item_playlist = item.item_kind == "playlist";
                        let item_playlist_name =
                            if item_playlist && !item.playlist_title.is_empty() {
                                Some(item.playlist_title.as_str())
                            } else {
                                None
                            };
                        let item_dir_tmpl = effective_dir_template(
                            &item.item_kind,
                            is_default_layout,
                            validated.dir_template,
                            validated.playlist_dir_template,
                            item_playlist_name,
                        );
                        PrefetchGroupItem {
                            pos: index,
                            link: &item.link,
                            adam_id: &item.adam_id,
                            group_key: batch_group_keys[index].clone(),
                            needs_dir_stream:
                                template_uses_stream_fields(item_dir_tmpl.as_deref()),
                        }
                    })
                    .collect();
                let (tags, streams) = self.prefetch_dir_group_tags(
                    &mut ctx,
                    &probe_items,
                    validated.quality,
                    validated.quality_priority,
                    validated.video_quality,
                );
                batch_dir_group_tags = tags;
                batch_prefetched = streams;
            }

            // 文件名预留（hiro 3973-3993）：重复名在 dispatch 前分配。
            let mut targets: Vec<PathBuf> = Vec::with_capacity(queue.len());
            if batch_needs_stream_tags {
                targets = vec![out_dir.clone(); queue.len()];
            } else {
                for (index, item) in queue.iter().enumerate() {
                    let naming_track = batch_naming_track(
                        item.track_meta.as_ref(),
                        &item.adam_id,
                        &item.track_kind,
                    );
                    let item_playlist = item.item_kind == "playlist";
                    let item_template = if item_playlist && options.name_template.is_none() {
                        options
                            .playlist_name_template
                            .as_deref()
                            .unwrap_or(DEFAULT_PLAYLIST_NAME_TEMPLATE)
                    } else {
                        validated.name_template
                    };
                    targets.push(unique_batch_target(
                        &queue_dirs[index],
                        &naming_track,
                        item_template,
                        &mut used_names.borrow_mut(),
                        &BatchTargetOptions {
                            playlist_index: item.playlist_index,
                            playlist_name: if item_playlist && !item.playlist_title.is_empty() {
                                Some(item.playlist_title.as_str())
                            } else {
                                None
                            },
                            playlist_artist: None,
                            codec: None,
                            quality: None,
                            explicit_tag: validated.explicit_tag,
                            clean_tag: validated.clean_tag,
                            apple_master_tag: validated.apple_master_tag,
                        },
                    )?);
                }
            }
            if options.overwrite && !batch_needs_stream_tags {
                *lock_mutex(&ctx.cover_positions) = targets
                    .iter()
                    .enumerate()
                    .map(|(pos, path)| (path.clone(), pos as i64))
                    .collect::<HashMap<_, _>>();
            }

            // 顺序队列循环（hiro `_run_song_jobs` 顺序路径 + `_run_queue_item`）。
            for (index, item) in queue.iter().enumerate() {
                self.renew_lease_if_needed(&mut ctx, Some(&item.adam_id))?;
                let pos = index + 1;
                let title = item
                    .track_meta
                    .as_ref()
                    .map(|track| track.title.clone())
                    .unwrap_or_default();
                let item_playlist = item.item_kind == "playlist";
                // 解析器闭包在 if/else 块外仍被使用（base_options.target_resolver），
                // 模板相关局部量必须先于块声明。
                let item_template = if item_playlist && options.name_template.is_none() {
                    options
                        .playlist_name_template
                        .as_deref()
                        .unwrap_or(DEFAULT_PLAYLIST_NAME_TEMPLATE)
                } else {
                    validated.name_template
                };
                let item_playlist_name = if item_playlist && !item.playlist_title.is_empty() {
                    Some(item.playlist_title.as_str())
                } else {
                    None
                };
                let item_playlist_index = item.playlist_index;
                let resolved_holder = RefCell::new(Vec::new());
                let mut resolver: Option<Box<TargetResolver<'_>>> = None;
                let target_path: &Path = if batch_needs_stream_tags {
                    log.info(&format!(
                        "track {}/{}: id={}{}",
                        pos,
                        queue.len(),
                        item.adam_id,
                        if title.is_empty() {
                            String::new()
                        } else {
                            format!(" title={title:?}")
                        },
                    ));
                    // 非 move 闭包：共享借用（RefCell 内部可变性保证 Fn）。
                    let closure = |codec_tag: &str,
                                    quality_tag: &str,
                                    resolved_track: Option<&CatalogTrack>| 
                        -> Result<PathBuf> {
                        let naming_track = batch_naming_track(
                            resolved_track.or(item.track_meta.as_ref()),
                            &item.adam_id,
                            &item.track_kind,
                        );
                        let (dir_codec, dir_quality) = batch_group_keys[index]
                            .as_deref()
                            .and_then(|key| batch_dir_group_tags.get(key))
                            .map(|(codec, quality)| (codec.as_str(), quality.as_str()))
                            .unwrap_or((codec_tag, quality_tag));
                        let track_dir = track_output_dir(
                            &out_dir,
                            &naming_track,
                            &item.item_kind,
                            &TrackDirOptions {
                                is_default: is_default_layout,
                                dir_template: validated.dir_template,
                                playlist_dir_template: validated.playlist_dir_template,
                                disc_dir_template: validated.disc_dir_template,
                                playlist_name: item_playlist_name,
                                playlist_artist: None,
                                codec: Some(dir_codec),
                                quality: Some(dir_quality),
                                explicit_tag: validated.explicit_tag,
                                clean_tag: validated.clean_tag,
                                apple_master_tag: validated.apple_master_tag,
                            },
                        )?;
                        let resolved = unique_batch_target(
                            &track_dir,
                            &naming_track,
                            item_template,
                            &mut used_names.borrow_mut(),
                            &BatchTargetOptions {
                                playlist_index: item_playlist_index,
                                playlist_name: item_playlist_name,
                                playlist_artist: None,
                                codec: Some(codec_tag),
                                quality: Some(quality_tag),
                                explicit_tag: validated.explicit_tag,
                                clean_tag: validated.clean_tag,
                                apple_master_tag: validated.apple_master_tag,
                            },
                        )?;
                        resolved_holder.borrow_mut().push(resolved.clone());
                        Ok(resolved)
                    };
                    resolver = Some(Box::new(closure));
                    out_dir.as_path()
                } else {
                    log.info(&format!(
                        "track {}/{}: id={}{} -> {}",
                        pos,
                        queue.len(),
                        item.adam_id,
                        if title.is_empty() {
                            String::new()
                        } else {
                            format!(" title={title:?}")
                        },
                        targets[index].display(),
                    ));
                    targets[index].as_path()
                };
                let cover_position = if options.overwrite && batch_needs_stream_tags {
                    Some(index as i64)
                } else {
                    None
                };
                let base_options = ExecuteTrackOptions {
                    link: &item.link,
                    adam_id: &item.adam_id,
                    target: target_path,
                    quality: validated.quality,
                    overwrite: options.overwrite,
                    track_meta: item.track_meta.clone(),
                    embed_metadata: options.embed_metadata,
                    outputs: Some(validated.media_outputs),
                    artwork_size: options.artwork_size,
                    artwork_format: validated.artwork_format,
                    faststart: options.faststart,
                    concurrency: validated.concurrency,
                    video_quality: Some(validated.video_quality),
                    write_track_cover: !item_playlist,
                    target_resolver: resolver.as_ref().map(|boxed| &**boxed),
                    prefetched: batch_prefetched.get(&index),
                    cover_position,
                    segment_progress: None,
                    byte_progress: None,
                };
                match self.execute_with_fallback(&mut ctx, base_options, validated.quality_priority) {
                    Ok(result) => succeeded.push(batch_success_payload(
                        pos,
                        &item.link.url,
                        &item.adam_id,
                        &title,
                        &result,
                    )),
                    Err(error) => {
                        log.error(&format!(
                            "track {}/{} failed (id={}): {}",
                            pos,
                            queue.len(),
                            item.adam_id,
                            error,
                        ));
                        let output = resolved_holder
                            .borrow()
                            .last()
                            .map(|path| path.to_string_lossy().into_owned())
                            .unwrap_or_else(|| target_path.to_string_lossy().into_owned());
                        failed.push(json!({
                            "index": pos,
                            "url": item.link.url,
                            "adam_id": item.adam_id,
                            "title": title,
                            "output": output,
                            "error_type": match error {
                                TrackError::Net(_) => "Error",
                                TrackError::Session(_) => "SessionExpired",
                            },
                            "error": error.to_string(),
                        }));
                    }
                }
            }

            // 流标签批次：逐播放列表集合写封面（hiro 4104-4124）。
            if batch_needs_stream_tags && !playlist_collections.is_empty() {
                let mut col_indices: Vec<usize> = playlist_collections.keys().copied().collect();
                col_indices.sort_unstable();
                for col_idx in col_indices {
                    let Some(col_obj) = playlist_collections.get(&col_idx) else {
                        continue;
                    };
                    let mut col_dirs: Vec<PathBuf> = Vec::new();
                    for item in &succeeded {
                        let output = item
                            .get("output")
                            .and_then(Value::as_str)
                            .filter(|output| !output.is_empty());
                        let index = item.get("index").and_then(Value::as_i64);
                        let (Some(output), Some(index)) = (output, index) else {
                            continue;
                        };
                        if index < 1 || index as usize > queue.len() {
                            continue;
                        }
                        // hiro：`queue_collection_indices[index - 1] == col_idx`。
                        if queue[(index - 1) as usize].collection_index != Some(col_idx) {
                            continue;
                        }
                        if let Some(parent) = Path::new(output).parent() {
                            let parent = parent.to_path_buf();
                            if !col_dirs.contains(&parent) {
                                col_dirs.push(parent);
                            }
                        }
                    }
                    let mut playlist_cover: Option<String> = None;
                    for col_dir in &col_dirs {
                        if let Some(cover) = write_collection_cover(
                            col_dir,
                            col_obj,
                            &ctx,
                            validated.media_outputs,
                            options.artwork_size,
                            validated.artwork_format,
                            options.overwrite,
                        ) {
                            if playlist_cover.is_none() {
                                playlist_cover = Some(cover.to_string_lossy().into_owned());
                            }
                        }
                    }
                    if let Some(cover) = &playlist_cover {
                        assign_playlist_cover(&mut collections, col_idx, cover);
                    }
                }
            }
            Ok(())
        })();
        let lease_summary = self.stop_lease(&mut ctx)?;
        loop_result?;

        // station/radio：radio 已降级为后续可选项 → 记失败（hiro 走 run_radio）。
        for station_link in &station_links {
            log.error(&format!(
                "station failed (id={}): radio/station playback is not implemented yet",
                station_link.resource_id
            ));
            failed.push(json!({
                "url": station_link.url,
                "adam_id": station_link.resource_id,
                "title": "",
                "error_type": "NotImplemented",
                "error": "radio/station playback is not implemented yet (deferred as optional work)",
            }));
        }

        let total_items = succeeded.len() + failed.len();
        let playlist_path = write_batch_playlist(&out_dir, &succeeded, &ctx);
        log.info(&format!(
            "batch done: {}/{} succeeded, {} failed (dir={})",
            succeeded.len(),
            total_items,
            failed.len(),
            out_dir.display(),
        ));
        let (relogged_in, fps_cert) = {
            let core = lock_mutex(&ctx.session_core);
            (core.relogged_in, core.cert_info.clone())
        };
        Ok(json!({
            "mode": "batch",
            "source": ctx.normalized_source.as_str(),
            "inputs": url_list,
            "collections": collections,
            "quality": validated.quality,
            "name_template": validated.name_template,
            "output_dir": out_dir.to_string_lossy(),
            "total": total_items,
            "succeeded_count": succeeded.len(),
            "failed_count": failed.len(),
            "succeeded": succeeded,
            "failed": failed,
            "concurrency": validated.concurrency,
            "song_concurrency": options.song_concurrency,
            "relogged_in": relogged_in,
            "precheck": ctx.precheck,
            "lease": lease_summary.unwrap_or(Value::Null),
            "playlist": playlist_path,
            "control_requests": ctx.traced_http.control_requests().iter().map(|request| json!({
                "method": request.method,
                "host": request.host,
                "path": request.path,
                "status": request.status,
            })).collect::<Vec<_>>(),
            "media_request_count": ctx.traced_http.media_request_count(),
            "fps_cert": fps_cert,
        }))
    }
}

/// 批量队列单项（hiro `queue` 元组 + 并行数组合并为结构体）。
struct BatchQueueItem {
    link: StoreLink,
    adam_id: String,
    track_meta: Option<CatalogTrack>,
    /// hiro queue 第 4 元：集合项 = track.kind，单曲 = link.kind（命名用）。
    track_kind: String,
    /// hiro `queue_kinds`：集合项 = collection.kind，单曲 = single_kind
    /// （目录/分组用）。
    item_kind: String,
    /// hiro `queue_playlists`（'' = 非播放列表）。
    playlist_title: String,
    /// hiro `queue_playlist_indices`。
    playlist_index: Option<i64>,
    /// hiro `queue_collection_indices`。
    collection_index: Option<usize>,
}

/// hiro `_batch_naming_track`：dispatch-only 元数据即使对 music-video 链接
/// 也默认按 songs 处理。
pub fn batch_naming_track(track: Option<&CatalogTrack>, adam_id: &str, kind: &str) -> CatalogTrack {
    let Some(track) = track else {
        return CatalogTrack {
            adam_id: adam_id.to_owned(),
            kind: kind.to_owned(),
            ..Default::default()
        };
    };
    if matches!(kind, "music-video" | "music-videos") && track.kind != kind {
        let mut renamed = track.clone();
        renamed.kind = kind.to_owned();
        return renamed;
    }
    track.clone()
}

/// run_batch 的 `'ok'` 载荷（hiro `_run_queue_item` 的 `'ok'`，比单集合
/// 载荷多 `url`）。
pub fn batch_success_payload(
    pos: usize,
    url: &str,
    adam_id: &str,
    title: &str,
    result: &Value,
) -> Value {
    json!({
        "index": pos,
        "url": url,
        "adam_id": adam_id,
        "title": title,
        "output": result.get("output"),
        "bytes": result.get("bytes"),
        "variant": result.get("variant"),
        "key_uri": result.get("key_uri"),
        "metadata_applied": result.get("metadata_applied"),
        "artwork_embedded": result.get("artwork_embedded"),
        "artwork_sidecar": result.get("artwork_sidecar"),
        "lyrics_sidecar": result.get("lyrics_sidecar"),
        "lyrics_status": result.get("lyrics_status"),
        "faststart": result.get("faststart"),
    })
}

/// hiro：播放列表封面写出后，从更早的集合里移除同一封面（去重），并记到
/// 当前集合上。
pub fn assign_playlist_cover(collections: &mut [Value], col_idx: usize, cover: &str) {
    for previous in collections.iter_mut().take(col_idx) {
        if previous
            .get("artwork_sidecar")
            .and_then(Value::as_str)
            == Some(cover)
        {
            if let Some(map) = previous.as_object_mut() {
                map.remove("artwork_sidecar");
            }
        }
    }
    if let Some(map) = collections.get_mut(col_idx).and_then(Value::as_object_mut) {
        map.insert("artwork_sidecar".to_owned(), json!(cover));
    }
}

/// hiro `_write_collection_cover`：用集合自身 artwork 写单个 `cover.<ext>`
/// sidecar 到集合目录。播放列表封面按集合目录写一次；集合没有自身 artwork
/// 时不写封面（无逐曲回退）。所有取图/写盘失败降级为 `None` + 日志
/// （hiro 捕获全部异常）。
pub fn write_collection_cover(
    collection_dir: &Path,
    collection: &CatalogCollection,
    ctx: &RunContext,
    outputs: MediaOutputs,
    artwork_size: i64,
    artwork_format: &str,
    overwrite: bool,
) -> Option<PathBuf> {
    let log = get_logger("runtime");
    if !outputs.artwork_sidecar {
        return None;
    }
    let artwork_url = collection.artwork_url.trim();
    if artwork_url.is_empty() {
        return None;
    }
    let options = ArtworkOptions {
        size: ArtworkSize::Pixels(artwork_size),
        max_width: collection.artwork_width,
        max_height: collection.artwork_height,
        artwork_format: artwork_format.to_owned(),
        ..ArtworkOptions::default()
    };
    let cached =
        match fetch_artwork_cached(cover_cache(), &ctx.traced_http, artwork_url, &options) {
            Ok(value) => value,
            Err(error) => {
                log.warning(&format!("collection artwork fetch failed: {error}"));
                return None;
            }
        };
    let Some((data, mime)) = cached else {
        return None;
    };
    let sidecar = collection_dir.join(format!("cover{}", cover_sidecar_extension(&mime)));
    if let Err(error) = fs::create_dir_all(collection_dir) {
        log.warning(&format!(
            "collection cover sidecar write failed ({}): {error}",
            sidecar.display()
        ));
        return None;
    }
    // hiro：overwrite 用 'wb'，否则 'xb'（已存在则保留旧文件）。
    let mut file = match fs::OpenOptions::new()
        .write(true)
        .create_new(!overwrite)
        .truncate(overwrite)
        .open(&sidecar)
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            log.info(&format!(
                "collection cover sidecar exists; keeping existing file ({})",
                sidecar.display()
            ));
            return None;
        }
        Err(error) => {
            log.warning(&format!(
                "collection cover sidecar write failed ({}): {error}",
                sidecar.display()
            ));
            return None;
        }
    };
    let write_result = file
        .write_all(&data)
        .and_then(|()| file.flush())
        .and_then(|()| {
            if ctx.fsync {
                file.sync_all()
            } else {
                Ok(())
            }
        });
    if let Err(error) = write_result {
        log.warning(&format!(
            "collection cover sidecar write failed ({}): {error}",
            sidecar.display()
        ));
        return None;
    }
    log.info(&format!("playlist cover sidecar: {}", sidecar.display()));
    Some(sidecar)
}

/// hiro `_write_batch_playlist`：`save_playlist` 时把已下载曲目列表写成
/// `playlist.m3u8`（相对 out_dir 的路径；解析失败只保留文件名）。
pub fn write_batch_playlist(
    out_dir: &Path,
    succeeded: &[Value],
    ctx: &RunContext,
) -> Option<PathBuf> {
    let log = get_logger("runtime");
    if !ctx.save_playlist {
        return None;
    }
    let mut entries: Vec<(String, String)> = Vec::new();
    for item in succeeded {
        let output = match item.get("output").and_then(Value::as_str) {
            Some(output) if !output.is_empty() => output,
            _ => continue,
        };
        let output_path = Path::new(output);
        // hiro：`output_path.resolve().relative_to(out_dir.resolve())`，
        // ValueError 时回退为文件名。
        let cwd = std::env::current_dir().unwrap_or_default();
        let abs_output = if output_path.is_absolute() {
            output_path.to_path_buf()
        } else {
            cwd.join(output_path)
        };
        let abs_out = if out_dir.is_absolute() {
            out_dir.to_path_buf()
        } else {
            cwd.join(out_dir)
        };
        let rel = abs_output
            .strip_prefix(&abs_out)
            .map(|rel| rel.to_path_buf())
            .unwrap_or_else(|_| {
                Path::new(
                    output_path
                        .file_name()
                        .unwrap_or_else(|| output_path.as_os_str()),
                )
                .to_path_buf()
            });
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        // hiro：`item.get('title') or Path(output).stem`。
        let title = item
            .get("title")
            .and_then(Value::as_str)
            .filter(|title| !title.is_empty())
            .map(|title| title.to_owned())
            .unwrap_or_else(|| {
                output_path
                    .file_stem()
                    .map(|stem| stem.to_string_lossy().into_owned())
                    .unwrap_or_default()
            });
        entries.push((title, rel_str));
    }
    if entries.is_empty() {
        return None;
    }
    let playlist = out_dir.join("playlist.m3u8");
    let mut lines = vec!["#EXTM3U".to_owned()];
    for (title, rel) in &entries {
        lines.push(format!("#EXTINF:-1,{title}"));
        lines.push(rel.clone());
    }
    if let Err(error) = fs::write(&playlist, lines.join("\n") + "\n") {
        log.warning(&format!(
            "playlist export failed ({}): {error}",
            playlist.display()
        ));
        return None;
    }
    log.info(&format!(
        "playlist export: {} ({} track(s))",
        playlist.display(),
        entries.len()
    ));
    Some(playlist)
}

/// hiro 的曲目成功摘要（`_run_collection_item` 的 `'ok'` 载荷）。
fn track_success_payload(pos: usize, track: &CatalogTrack, result: &Value) -> Value {
    json!({
        "index": pos,
        "adam_id": track.adam_id,
        "title": track.title,
        "output": result.get("output"),
        "bytes": result.get("bytes"),
        "variant": result.get("variant"),
        "key_uri": result.get("key_uri"),
        "metadata_applied": result.get("metadata_applied"),
        "artwork_embedded": result.get("artwork_embedded"),
        "artwork_sidecar": result.get("artwork_sidecar"),
        "lyrics_sidecar": result.get("lyrics_sidecar"),
        "lyrics_status": result.get("lyrics_status"),
        "faststart": result.get("faststart"),
    })
}