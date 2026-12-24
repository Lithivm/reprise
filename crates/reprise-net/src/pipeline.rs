use std::collections::{BTreeMap, VecDeque};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use reprise_crypto::media::{
    decrypt_segment, iter_boxes, parse_tenc_entries, strip_protection, TencLookup, Tenc,
};
use reprise_crypto::m3u8::{parse_range, MediaPart, MediaPlaylist};
use reprise_crypto::mp4::TrackMetadata;
use reprise_crypto::pipeline::finalize_m4a_file;

use crate::error::{Error, Result};
use crate::http::HttpGet;
use crate::log::{format_bytes, get_logger};

pub const DEFAULT_CONCURRENCY: usize = 4;
pub const MIN_CONCURRENCY: usize = 1;
pub const MAX_CONCURRENCY: usize = 8;
pub const DEFAULT_SEGMENT_RETRIES: u32 = 2;
pub const DEFAULT_SEGMENT_BACKOFF: Duration = Duration::from_millis(500);
const RETRYABLE_SEGMENT_STATUSES: [u16; 6] = [408, 429, 500, 502, 503, 504];

#[derive(Clone, Debug)]
pub struct RetryPolicy {
    pub retries: u32,
    pub backoff_base: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            retries: DEFAULT_SEGMENT_RETRIES,
            backoff_base: DEFAULT_SEGMENT_BACKOFF,
        }
    }
}

#[derive(Clone, Debug)]
pub struct SegmentKey {
    pub key: Vec<u8>,
    pub iv: Option<Vec<u8>>,
}

pub type StepProgressFn = std::sync::Arc<dyn Fn(u64, u64) + Send + Sync>;

pub struct WriteOptions<'a> {
    pub iv: Option<&'a [u8]>,
    pub keys: Option<&'a [SegmentKey]>,
    pub strip: bool,
    pub overwrite: bool,
    pub keep_part_on_error: bool,
    pub metadata: Option<&'a TrackMetadata>,
    pub faststart: bool,
    pub progressive: bool,
    pub fsync: bool,
    pub total_segments: Option<usize>,
    pub progress: Option<StepProgressFn>,
    /// 已写入字节进度回调（`done` 为当前累计写入字节数，`total` 未知时为 0）。
    pub byte_progress: Option<StepProgressFn>,
}

impl Default for WriteOptions<'_> {
    fn default() -> Self {
        Self {
            iv: None,
            keys: None,
            strip: true,
            overwrite: false,
            keep_part_on_error: false,
            metadata: None,
            faststart: false,
            progressive: false,
            fsync: true,
            total_segments: None,
            progress: None,
            byte_progress: None,
        }
    }
}

pub struct DownloadOptions<'a> {
    pub overwrite: bool,
    pub keep_part_on_error: bool,
    pub metadata: Option<&'a TrackMetadata>,
    pub faststart: bool,
    pub progressive: bool,
    pub concurrency: usize,
    pub retry: RetryPolicy,
    pub fsync: bool,
    pub progress: Option<StepProgressFn>,
    pub byte_progress: Option<StepProgressFn>,
}

impl Default for DownloadOptions<'_> {
    fn default() -> Self {
        Self {
            overwrite: false,
            keep_part_on_error: false,
            metadata: None,
            faststart: false,
            progressive: false,
            concurrency: DEFAULT_CONCURRENCY,
            retry: RetryPolicy::default(),
            fsync: true,
            progress: None,
            byte_progress: None,
        }
    }
}

pub fn part_path_for(path: &Path) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_else(|| "out".into());
    name.push(".part");
    path.with_file_name(name)
}

fn exists_or_symlink(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn refuse_overwrite(target: &Path) -> Error {
    Error::new(format!(
        "output file already exists; refusing to overwrite (remove the existing file, choose another output path, or pass overwrite=True), path={}",
        target.display()
    ))
}

pub(crate) fn check_output_target(target: &Path, overwrite: bool) -> Result<()> {
    if target.is_dir() {
        return Err(Error::new(format!(
            "output path is a directory, path={}",
            target.display()
        )));
    }
    if !overwrite && exists_or_symlink(target) {
        return Err(refuse_overwrite(target));
    }
    Ok(())
}

pub(crate) fn cleanup_part(part: &Path) {
    let _ = fs::remove_file(part);
}

pub(crate) fn commit_part(part: &Path, target: &Path, overwrite: bool) -> Result<()> {
    if overwrite {
        return fs::rename(part, target)
            .map_err(|e| Error::new(format!("replace output: {e}")));
    }
    if exists_or_symlink(target) {
        return Err(refuse_overwrite(target));
    }
    match fs::hard_link(part, target) {
        Ok(()) => {
            cleanup_part(part);
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(refuse_overwrite(target)),
        Err(_) => {
            if exists_or_symlink(target) {
                return Err(refuse_overwrite(target));
            }
            fs::rename(part, target).map_err(|e| Error::new(format!("commit output: {e}")))
        }
    }
}

pub(crate) fn io_error(context: &str, err: std::io::Error) -> Error {
    Error::new(format!("{context}: {err}"))
}

fn require_tenc_entries(init: &[u8]) -> Result<BTreeMap<u32, Tenc>> {
    let entries = parse_tenc_entries(init)?;
    if entries.is_empty() {
        return Err(Error::new("no tenc box under stsd"));
    }
    if !entries.values().any(|entry| entry.is_protected) {
        return Err(Error::new(
            "init segment does not declare protected samples",
        ));
    }
    Ok(entries)
}

/// Shift explicit `tfhd.base_data_offset` values in a segment by `delta` bytes.
pub fn shift_segment_base_offsets(segment: &[u8], delta: i64) -> Result<Vec<u8>> {
    if delta == 0 || segment.is_empty() {
        return Ok(segment.to_vec());
    }
    let mut data: Option<Vec<u8>> = None;
    for moof in iter_boxes(segment, 0, segment.len())? {
        if moof.kind != *b"moof" {
            continue;
        }
        for traf in iter_boxes(segment, moof.payload_start(), moof.end())? {
            if traf.kind != *b"traf" {
                continue;
            }
            for tfhd in iter_boxes(segment, traf.payload_start(), traf.end())? {
                if tfhd.kind != *b"tfhd" {
                    continue;
                }
                let payload = &segment[tfhd.payload_start()..tfhd.end()];
                if payload.len() < 16 {
                    continue;
                }
                let flags = u32::from_be_bytes([0, payload[1], payload[2], payload[3]]);
                if flags & 0x000001 == 0 {
                    continue;
                }
                let old_offset = u64::from_be_bytes(payload[8..16].try_into().unwrap());
                let new_offset = old_offset as i128 + delta as i128;
                if new_offset < 0 || new_offset > u64::MAX as i128 {
                    return Err(Error::new(format!(
                        "shifted tfhd base_data_offset is out of range, old_offset={old_offset}, delta={delta}"
                    )));
                }
                let target = data.get_or_insert_with(|| segment.to_vec());
                let start = tfhd.payload_start() + 8;
                target[start..start + 8].copy_from_slice(&(new_offset as u64).to_be_bytes());
            }
        }
    }
    Ok(data.unwrap_or_else(|| segment.to_vec()))
}

pub fn write_plaintext_stream<I>(
    path: &Path,
    init: &[u8],
    segments: I,
    key: &[u8],
    options: &WriteOptions<'_>,
) -> Result<PathBuf>
where
    I: Iterator<Item = Result<Vec<u8>>>,
{
    let target = path.to_path_buf();
    check_output_target(&target, options.overwrite)?;
    let tencs = require_tenc_entries(init)?;
    if let Some(parent) = target.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| io_error("create output dir", e))?;
        }
    }
    let part = part_path_for(&target);
    let result = (|| -> Result<()> {
        let init_out = if options.strip {
            strip_protection(init)?
        } else {
            init.to_vec()
        };
        let init_delta = init_out.len() as i64 - init.len() as i64;
        // Progress reporting: hiro carries the total through a contextvar
        // (`segment_progress_context`); the Rust port passes it explicitly via
        // `WriteOptions::total_segments`.
        let log = get_logger("media");
        let total = options.total_segments.filter(|total| *total > 0);
        let step = total.map_or(5, |total| ((total + 3) / 4).max(1));
        let mut written_bytes = init_out.len() as u64;
        let mut count = 0usize;
        let mut last_logged = 0usize;
        let mut handle = File::create(&part).map_err(|e| io_error("create part file", e))?;
        handle
            .write_all(&init_out)
            .map_err(|e| io_error("write init segment", e))?;
        handle.flush().map_err(|e| io_error("flush part file", e))?;

        for (index, segment) in segments.enumerate() {
            let segment = segment?;
            let seg_key: &[u8];
            let seg_iv: Option<&[u8]>;
            if let Some(keys) = options.keys {
                let entry = keys
                    .get(index)
                    .ok_or_else(|| Error::new("missing per-segment key"))?;
                seg_key = &entry.key;
                seg_iv = entry.iv.as_deref();
            } else {
                seg_key = key;
                seg_iv = options.iv;
            }
            let mut plain =
                decrypt_segment(&segment, seg_key, TencLookup::ByIndex(&tencs), seg_iv)?;
            if init_delta != 0 {
                plain = shift_segment_base_offsets(&plain, init_delta)?;
            }
            handle
                .write_all(&plain)
                .map_err(|e| io_error("write media segment", e))?;
            handle.flush().map_err(|e| io_error("flush part file", e))?;
            count += 1;
            written_bytes += plain.len() as u64;
            if let Some(progress) = &options.progress {
                progress(count as u64, total.unwrap_or(0) as u64);
            }
            if let Some(progress) = &options.byte_progress {
                progress(written_bytes, 0);
            }
            if let Some(total) = total {
                if count % step == 0 || count == total {
                    let pct = ((count as f64 * 100.0) / total as f64).round() as usize;
                    log.info(&format!(
                        "segments: {count}/{total} ({}%, {})",
                        pct.min(100),
                        format_bytes(written_bytes)
                    ));
                    last_logged = count;
                }
            } else if count % step == 0 {
                log.info(&format!(
                    "segments: {count} downloaded/decrypted ({})",
                    format_bytes(written_bytes)
                ));
                last_logged = count;
            }
        }
        handle.flush().map_err(|e| io_error("flush part file", e))?;
        if options.fsync {
            handle
                .sync_all()
                .map_err(|e| io_error("sync part file", e))?;
        }
        drop(handle);

        let apply_meta = options.metadata.is_some_and(|m| !m.is_empty());
        if options.faststart || options.progressive || apply_meta {
            finalize_m4a_file(
                &part,
                if apply_meta { options.metadata } else { None },
                options.faststart,
                options.progressive,
                options.fsync,
            )?;
        }
        commit_part(&part, &target, options.overwrite)?;
        if count > 0 && count != last_logged {
            if let Some(total) = total {
                let pct = ((count as f64 * 100.0) / total as f64).round() as usize;
                log.info(&format!(
                    "segments: {count}/{total} ({}%, {})",
                    pct.min(100),
                    format_bytes(written_bytes)
                ));
            } else {
                log.info(&format!(
                    "segments: {count} downloaded/decrypted ({})",
                    format_bytes(written_bytes)
                ));
            }
        }
        Ok(())
    })();
    if let Err(e) = result {
        if !options.keep_part_on_error {
            cleanup_part(&part);
        }
        return Err(e);
    }
    Ok(target)
}

fn is_ssl_error_text(message: &str) -> bool {
    let text = message.to_lowercase();
    text.contains("certificate_verify_failed")
        || text.contains("certificate verify failed")
        || text.contains("unable to get local issuer certificate")
        || text.contains("self-signed certificate")
        || text.contains("self signed certificate")
        || text.contains("ssl:")
}

pub fn fetch_range_with_retry(
    http: &dyn HttpGet,
    url: &str,
    headers: &BTreeMap<String, String>,
    byte_range: Option<(u64, u64)>,
    label: &str,
    policy: &RetryPolicy,
) -> Result<Vec<u8>> {
    let mut attempt = 0u32;
    let mut delay = policy.backoff_base;
    loop {
        match http.get(url, headers, byte_range) {
            Ok(response) => {
                if response.status == 200 || response.status == 206 {
                    return Ok(response.body);
                }
                if RETRYABLE_SEGMENT_STATUSES.contains(&response.status)
                    && attempt < policy.retries
                {
                    attempt += 1;
                    if !delay.is_zero() {
                        std::thread::sleep(delay);
                    }
                    delay = delay.saturating_mul(2);
                    continue;
                }
                return Err(Error::new(format!("{label} HTTP {}", response.status)));
            }
            Err(error) => {
                if attempt < policy.retries && !is_ssl_error_text(&error.message) {
                    attempt += 1;
                    if !delay.is_zero() {
                        std::thread::sleep(delay);
                    }
                    delay = delay.saturating_mul(2);
                    continue;
                }
                return Err(Error::new(format!(
                    "{label} request failed: {}",
                    error.message
                )));
            }
        }
    }
}

pub fn validate_concurrency(value: usize) -> Result<usize> {
    if !(MIN_CONCURRENCY..=MAX_CONCURRENCY).contains(&value) {
        return Err(Error::new(format!(
            "concurrency must be between {MIN_CONCURRENCY} and {MAX_CONCURRENCY}"
        )));
    }
    Ok(value)
}

fn split_url(url: &str) -> Option<(&str, &str, &str)> {
    let scheme_end = url.find("://")?;
    let scheme = &url[..scheme_end];
    let rest = &url[scheme_end + 3..];
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let after_authority = &rest[authority_end..];
    let path_end = after_authority.find(['?', '#']).unwrap_or(after_authority.len());
    let path = match &after_authority[..path_end] {
        "" => "/",
        value => value,
    };
    Some((scheme, authority, path))
}

fn normalize_url_path(path: &str) -> String {
    let leading = path.starts_with('/');
    let trailing = path.ends_with('/') || path.ends_with("/.") || path.ends_with("/..");
    let mut segments: Vec<&str> = Vec::new();
    for segment in path.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                segments.pop();
            }
            value => segments.push(value),
        }
    }
    let mut result = String::new();
    if leading {
        result.push('/');
    }
    result.push_str(&segments.join("/"));
    if trailing && !result.ends_with('/') {
        result.push('/');
    }
    result
}

/// Resolve a media URI against the playlist base URL (absolute/root-relative/relative),
/// matching `urljoin` semantics for common paths.
pub fn join_media_url(base_url: &str, uri: &str) -> String {
    if uri.starts_with("http://") || uri.starts_with("https://") {
        return uri.to_string();
    }
    if uri.is_empty() {
        return base_url.to_string();
    }
    let Some((scheme, authority, base_path)) = split_url(base_url) else {
        return format!("{base_url}{uri}");
    };
    if let Some(rest) = uri.strip_prefix("//") {
        return format!("{scheme}://{rest}");
    }
    let split = uri.find(['?', '#']).unwrap_or(uri.len());
    let uri_path = &uri[..split];
    let suffix = &uri[split..];
    let path = if uri_path.is_empty() {
        base_path.to_string()
    } else if uri_path.starts_with('/') {
        normalize_url_path(uri_path)
    } else {
        let directory = base_path
            .rfind('/')
            .map(|i| &base_path[..=i])
            .unwrap_or("/");
        normalize_url_path(&format!("{directory}{uri_path}"))
    };
    format!("{scheme}://{authority}{path}{suffix}")
}

struct SegmentStream<'a> {
    http: &'a dyn HttpGet,
    parts: &'a [MediaPart],
    headers: &'a BTreeMap<String, String>,
    base_url: &'a str,
    retry: &'a RetryPolicy,
    next_index: usize,
    window: usize,
    pending: VecDeque<Result<Vec<u8>>>,
}

impl Iterator for SegmentStream<'_> {
    type Item = Result<Vec<u8>>;

    fn next(&mut self) -> Option<Self::Item> {
        if let Some(item) = self.pending.pop_front() {
            return Some(item);
        }
        let total = self.parts.len();
        if self.next_index >= total {
            return None;
        }
        let end = (self.next_index + self.window).min(total);
        let base = self.next_index;
        let batch = &self.parts[base..end];
        let fetch = |offset: usize, part: &MediaPart| -> Result<Vec<u8>> {
            let url = join_media_url(self.base_url, &part.uri);
            let byte_range = part
                .ranged()
                .then(|| (part.offset as u64, part.length as u64));
            fetch_range_with_retry(
                self.http,
                &url,
                self.headers,
                byte_range,
                &format!("segment {}", base + offset),
                self.retry,
            )
        };
        let results: Vec<Result<Vec<u8>>> = if self.window == 1 {
            batch
                .iter()
                .enumerate()
                .map(|(offset, part)| fetch(offset, part))
                .collect()
        } else {
            let http = self.http;
            let headers = self.headers;
            let base_url = self.base_url;
            let retry = self.retry;
            std::thread::scope(|scope| {
                let handles: Vec<_> = batch
                    .iter()
                    .enumerate()
                    .map(|(offset, part)| {
                        scope.spawn(move || -> Result<Vec<u8>> {
                            let url = join_media_url(base_url, &part.uri);
                            let byte_range = part
                                .ranged()
                                .then(|| (part.offset as u64, part.length as u64));
                            fetch_range_with_retry(
                                http,
                                &url,
                                headers,
                                byte_range,
                                &format!("segment {}", base + offset),
                                retry,
                            )
                        })
                    })
                    .collect();
                handles
                    .into_iter()
                    .map(|handle| {
                        handle
                            .join()
                            .unwrap_or_else(|_| Err(Error::new("segment worker panicked")))
                    })
                    .collect()
            })
        };
        self.next_index = end;
        self.pending.extend(results);
        self.pending.pop_front()
    }
}

#[allow(clippy::too_many_arguments)]
pub fn download_and_decrypt_segments(
    http: &dyn HttpGet,
    media: &MediaPlaylist,
    key: &[u8],
    iv: Option<&[u8]>,
    base_url: &str,
    out_path: &Path,
    headers: &BTreeMap<String, String>,
    keys_by_uri: Option<&BTreeMap<String, SegmentKey>>,
    options: &DownloadOptions<'_>,
) -> Result<PathBuf> {
    let workers = validate_concurrency(options.concurrency)?;
    let target = out_path.to_path_buf();
    check_output_target(&target, options.overwrite)?;

    let mut init_bytes = Vec::new();
    if !media.map_uri.is_empty() {
        let map_range = if media.map_range.is_empty() {
            None
        } else {
            parse_range(&media.map_range)
        }
        .and_then(|(offset, length)| {
            (offset >= 0 && length > 0).then(|| (offset as u64, length as u64))
        });
        let url = join_media_url(base_url, &media.map_uri);
        init_bytes = fetch_range_with_retry(
            http,
            &url,
            headers,
            map_range,
            "init segment",
            &options.retry,
        )?;
    }

    let parts: Vec<MediaPart> = if media.parts.is_empty() {
        media
            .segments
            .iter()
            .map(|uri| MediaPart {
                uri: uri.clone(),
                key: None,
                offset: 0,
                length: 0,
            })
            .collect()
    } else {
        media.parts.clone()
    };

    let segment_keys: Option<Vec<SegmentKey>> = keys_by_uri.map(|map| {
        parts
            .iter()
            .map(|part| {
                let uri = part.key.as_ref().map(|k| k.uri.as_str()).unwrap_or("");
                map.get(uri).cloned().unwrap_or_else(|| SegmentKey {
                    key: key.to_vec(),
                    iv: iv.map(|v| v.to_vec()),
                })
            })
            .collect()
    });

    let stream = SegmentStream {
        http,
        parts: &parts,
        headers,
        base_url,
        retry: &options.retry,
        next_index: 0,
        window: workers,
        pending: VecDeque::new(),
    };
    write_plaintext_stream(
        &target,
        &init_bytes,
        stream,
        key,
        &WriteOptions {
            iv,
            keys: segment_keys.as_deref(),
            strip: true,
            overwrite: options.overwrite,
            keep_part_on_error: options.keep_part_on_error,
            metadata: options.metadata,
            faststart: options.faststart,
            progressive: options.progressive,
            fsync: options.fsync,
            total_segments: Some(parts.len()),
            progress: options.progress.clone(),
            byte_progress: options.byte_progress.clone(),
        },
    )
}

/// Muxer backend selected by the CLI/config `muxer` value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MuxerBackend {
    /// Pure-Rust fragmented muxer (`reprise-crypto::mux`).
    Python,
    /// Legacy ffmpeg stream-copy muxer.
    Ffmpeg,
    /// Prefer [`MuxerBackend::Python`], fall back to [`MuxerBackend::Ffmpeg`] on failure.
    Auto,
}

impl MuxerBackend {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Python => "python",
            Self::Ffmpeg => "ffmpeg",
            Self::Auto => "auto",
        }
    }
}

/// Map a CLI/config muxer value to an internal backend (hiro `resolve_muxer`).
///
/// `none`/`python` select the pure-Rust muxer, `ffmpeg` the legacy stream-copy
/// backend, `auto` prefers the pure-Rust muxer and falls back to ffmpeg on
/// failure. Unknown values are rejected.
pub fn resolve_muxer(value: &str) -> Result<MuxerBackend> {
    match value.trim().to_lowercase().as_str() {
        "" | "none" | "python" | "py" => Ok(MuxerBackend::Python),
        "ffmpeg" => Ok(MuxerBackend::Ffmpeg),
        "auto" => Ok(MuxerBackend::Auto),
        _ => Err(Error::new(format!("unsupported muxer: {value}"))),
    }
}

/// Legacy ffmpeg stream-copy mux into the given part path (hiro `_mux_av_tracks_ffmpeg`).
fn mux_av_tracks_ffmpeg(
    video_path: &Path,
    audio_path: &Path,
    part: &Path,
    faststart: bool,
    ffmpeg_bin: &str,
) -> Result<()> {
    let mut command = Command::new(ffmpeg_bin);
    command
        .arg("-y")
        .arg("-v")
        .arg("error")
        .arg("-i")
        .arg(video_path)
        .arg("-i")
        .arg(audio_path)
        .arg("-map")
        .arg("0:v:0")
        .arg("-map")
        .arg("1:a:0")
        .arg("-c")
        .arg("copy");
    if faststart {
        command.arg("-movflags").arg("+faststart");
    }
    command.arg("-f").arg("mp4").arg(part);
    let output = command.output().map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            Error::new(format!(
                "ffmpeg is required to mux dual-track HLS media: binary={ffmpeg_bin}"
            ))
        } else {
            Error::new(format!(
                "ffmpeg is required to mux dual-track HLS media: {error}"
            ))
        }
    })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stderr: String = stderr.trim().chars().take(400).collect();
        return Err(Error::new(format!(
            "ffmpeg failed while muxing video and audio tracks: returncode={:?}, stderr={stderr}",
            output.status.code()
        )));
    }
    Ok(())
}

fn mux_av_tracks_python(video_path: &Path, audio_path: &Path, part: &Path) -> Result<()> {
    reprise_crypto::mux::mux_av_fmp4_files(video_path, audio_path, part, 1, 2, None)?;
    Ok(())
}

#[derive(Clone, Debug)]
pub struct MuxTracksOptions<'a> {
    pub overwrite: bool,
    pub faststart: bool,
    pub muxer: &'a str,
    pub ffmpeg_bin: &'a str,
}

impl Default for MuxTracksOptions<'_> {
    fn default() -> Self {
        Self {
            overwrite: false,
            faststart: true,
            muxer: "python",
            ffmpeg_bin: "ffmpeg",
        }
    }
}

/// Remux separate decrypted video and audio MP4 tracks into one container
/// (hiro `mux_av_tracks`).
pub fn mux_av_tracks(
    video_path: &Path,
    audio_path: &Path,
    out_path: &Path,
    options: &MuxTracksOptions<'_>,
) -> Result<PathBuf> {
    let target = out_path.to_path_buf();
    check_output_target(&target, options.overwrite)?;
    if let Some(parent) = target.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| io_error("create output dir", e))?;
        }
    }
    let part = part_path_for(&target);
    let result = (|| -> Result<()> {
        let backend = resolve_muxer(options.muxer)?;
        match backend {
            MuxerBackend::Python => mux_av_tracks_python(video_path, audio_path, &part)?,
            MuxerBackend::Ffmpeg => {
                mux_av_tracks_ffmpeg(
                    video_path,
                    audio_path,
                    &part,
                    options.faststart,
                    options.ffmpeg_bin,
                )?
            }
            MuxerBackend::Auto => {
                if let Err(error) = mux_av_tracks_python(video_path, audio_path, &part) {
                    get_logger("media").warning(&format!(
                        "pure-Python muxer failed ({error}); retrying with ffmpeg"
                    ));
                    cleanup_part(&part);
                    mux_av_tracks_ffmpeg(
                        video_path,
                        audio_path,
                        &part,
                        options.faststart,
                        options.ffmpeg_bin,
                    )?;
                }
            }
        }
        commit_part(&part, &target, options.overwrite)
    })();
    if let Err(error) = result {
        cleanup_part(&part);
        return Err(error);
    }
    Ok(target)
}

static DUAL_HLS_TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// RAII temp directory removed on drop (hiro `tempfile.TemporaryDirectory`).
struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn unique_temp_dir(parent: &Path, prefix: &str) -> Result<TempDirGuard> {
    for _ in 0..100 {
        let dir = parent.join(format!(
            "{prefix}_{}_{}",
            std::process::id(),
            DUAL_HLS_TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        match fs::create_dir(&dir) {
            Ok(()) => return Ok(TempDirGuard(dir)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(io_error("create temp dir", error)),
        }
    }
    Err(Error::new("could not create temp directory after 100 attempts"))
}

fn segment_count(media: &MediaPlaylist) -> usize {
    if media.parts.is_empty() {
        media.segments.len()
    } else {
        media.parts.len()
    }
}

#[derive(Clone, Debug)]
pub struct DualHlsOptions<'a> {
    pub video_iv: Option<&'a [u8]>,
    pub audio_iv: Option<&'a [u8]>,
    pub video_keys_by_uri: Option<&'a BTreeMap<String, SegmentKey>>,
    pub audio_keys_by_uri: Option<&'a BTreeMap<String, SegmentKey>>,
    pub headers: &'a BTreeMap<String, String>,
    pub overwrite: bool,
    pub faststart: bool,
    pub concurrency: usize,
    pub retry: RetryPolicy,
    pub ffmpeg_bin: &'a str,
    pub muxer: &'a str,
}

impl Default for DualHlsOptions<'_> {
    fn default() -> Self {
        static EMPTY: std::sync::LazyLock<BTreeMap<String, String>> =
            std::sync::LazyLock::new(BTreeMap::new);
        Self {
            video_iv: None,
            audio_iv: None,
            video_keys_by_uri: None,
            audio_keys_by_uri: None,
            headers: &EMPTY,
            overwrite: false,
            faststart: true,
            concurrency: DEFAULT_CONCURRENCY,
            retry: RetryPolicy::default(),
            ffmpeg_bin: "ffmpeg",
            muxer: "python",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DualHlsInfo {
    pub video_segments: usize,
    pub audio_segments: usize,
    pub video_bytes: u64,
    pub audio_bytes: u64,
    pub total_bytes: u64,
    pub faststart: bool,
    pub muxer: String,
}

/// Download and decrypt separate HLS video and audio tracks with cbcs, then mux
/// into one MP4 (hiro `download_and_decrypt_dual_hls`).
#[allow(clippy::too_many_arguments)]
pub fn download_and_decrypt_dual_hls(
    http: &dyn HttpGet,
    video_media: &MediaPlaylist,
    video_base_url: &str,
    video_key: &[u8],
    audio_media: &MediaPlaylist,
    audio_base_url: &str,
    audio_key: &[u8],
    out_path: &Path,
    options: &DualHlsOptions<'_>,
) -> Result<(PathBuf, DualHlsInfo)> {
    let target = out_path.to_path_buf();
    check_output_target(&target, options.overwrite)?;
    let parent = target
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(std::env::temp_dir);
    fs::create_dir_all(&parent).map_err(|e| io_error("create output dir", e))?;
    let tmp = unique_temp_dir(&parent, "reprise_dual_hls")?;
    let video_tmp = tmp.0.join("video.mp4");
    let audio_tmp = tmp.0.join("audio.m4a");
    let result = (|| -> Result<(PathBuf, DualHlsInfo)> {
        let download = DownloadOptions {
            overwrite: true,
            faststart: false,
            concurrency: options.concurrency,
            retry: options.retry.clone(),
            ..DownloadOptions::default()
        };
        download_and_decrypt_segments(
            http,
            video_media,
            video_key,
            options.video_iv,
            video_base_url,
            &video_tmp,
            options.headers,
            options.video_keys_by_uri,
            &download,
        )?;
        download_and_decrypt_segments(
            http,
            audio_media,
            audio_key,
            options.audio_iv,
            audio_base_url,
            &audio_tmp,
            options.headers,
            options.audio_keys_by_uri,
            &download,
        )?;
        mux_av_tracks(
            &video_tmp,
            &audio_tmp,
            &target,
            &MuxTracksOptions {
                overwrite: options.overwrite,
                faststart: options.faststart,
                muxer: options.muxer,
                ffmpeg_bin: options.ffmpeg_bin,
            },
        )?;
        let video_bytes = fs::metadata(&video_tmp)
            .map_err(|e| io_error("stat video temp", e))?
            .len();
        let audio_bytes = fs::metadata(&audio_tmp)
            .map_err(|e| io_error("stat audio temp", e))?
            .len();
        let total_bytes = fs::metadata(&target)
            .map_err(|e| io_error("stat output file", e))?
            .len();
        Ok((
            target.clone(),
            DualHlsInfo {
                video_segments: segment_count(video_media),
                audio_segments: segment_count(audio_media),
                video_bytes,
                audio_bytes,
                total_bytes,
                faststart: options.faststart,
                muxer: resolve_muxer(options.muxer)?.as_str().to_owned(),
            },
        ))
    })();
    result
}
