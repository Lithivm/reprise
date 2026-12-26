//! Output finalization helpers: lyrics/cover sidecar writers, ALAC escape-frame
//! repair, and optional ffmpeg decode verification.
//!
//! Ports hiro `runtime.py`'s `_write_track_sidecars` / `_write_lyrics_sidecar` /
//! `_write_cover_sidecar` / `_cover_sidecar_extension` / `_finalize_alac_output`
//! / `_is_alac_quality` / `_ffmpeg_decode_verify` (AGPL-3.0-only).

use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};

use reprise_auth::live::lyrics::{lyrics_sidecar_name, render_lyrics};
use reprise_crypto::alac_repair::{
    format_alac_broken_tag, repair_alac_file, scan_alac_file, AlacBrokenRef, BrokenTagOptions,
    RepairParams,
};
use reprise_crypto::mp4::{MP4_ALAC_BROKEN_KEY, FREE_FORM_MEAN};
use reprise_crypto::m3u8::Variant;
use reprise_crypto::pipeline::write_mp4_freeform_tag;
use reprise_net::log::get_logger;

use crate::run_context::{lock_mutex, RunContext};
use crate::song_meta::MediaMetaInfo;

/// Result of the sidecar-writing pass (hiro `_write_track_sidecars`'s dict).
#[derive(Debug, Clone, Default)]
pub struct SidecarResult {
    pub lyrics_status: String,
    pub lyrics_sidecar: Option<String>,
    pub artwork_embedded: bool,
    pub artwork_sidecar: Option<String>,
}

/// Map a cover image MIME type to a file extension (hiro
/// `_cover_sidecar_extension`).
pub fn cover_sidecar_extension(mime: &str) -> &'static str {
    match mime.to_lowercase().as_str() {
        "image/png" => ".png",
        "image/webp" => ".webp",
        _ => ".jpg",
    }
}

/// Write lyrics/cover sidecars next to `path` and adjust the lyrics status
/// (hiro `_write_track_sidecars`).
pub fn write_track_sidecars(
    path: &Path,
    meta_info: &MediaMetaInfo,
    ctx: &RunContext,
    outputs: crate::media_outputs::MediaOutputs,
    overwrite: bool,
) -> SidecarResult {
    let lyrics = write_lyrics_sidecar(path, meta_info, ctx, outputs, overwrite);
    let cover = write_cover_sidecar(path, meta_info, ctx, outputs, overwrite);
    let mut status = meta_info.lyrics_status.clone();
    if status == "fetched" {
        status = if lyrics.is_some() {
            "sidecar".to_owned()
        } else {
            "sidecar_failed".to_owned()
        };
    } else if lyrics.is_some() && status != "embedded" {
        status = "sidecar".to_owned();
    }
    SidecarResult {
        lyrics_status: status,
        lyrics_sidecar: lyrics,
        artwork_embedded: meta_info.artwork_embedded,
        artwork_sidecar: cover,
    }
}

/// Write a lyrics sidecar (txt/lrc/ttml) next to `path` when requested (hiro
/// `_write_lyrics_sidecar`).
fn write_lyrics_sidecar(
    path: &Path,
    meta_info: &MediaMetaInfo,
    ctx: &RunContext,
    outputs: crate::media_outputs::MediaOutputs,
    overwrite: bool,
) -> Option<String> {
    let log = get_logger("runtime");
    if !outputs.lyrics_sidecar {
        return None;
    }
    if meta_info.lyrics_ttml.is_empty() {
        return None;
    }
    let lyrics_format = if meta_info.lyrics_format.is_empty() {
        "plain"
    } else {
        meta_info.lyrics_format.as_str()
    };
    let name = match lyrics_sidecar_name(&path.to_string_lossy(), lyrics_format) {
        Ok(name) => name,
        Err(error) => {
            log.warning(&format!("lyrics sidecar skipped: {error}"));
            return None;
        }
    };
    let content = match render_lyrics(&meta_info.lyrics_ttml, lyrics_format, true, true) {
        Ok(content) => content,
        Err(error) => {
            log.warning(&format!("lyrics sidecar skipped: {error}"));
            return None;
        }
    };
    if content.is_empty() {
        return None;
    }
    let sidecar = path.with_file_name(name);
    // hiro appends a trailing newline to text sidecars.
    let mut payload = content.into_bytes();
    if !payload.ends_with(b"\n") {
        payload.push(b'\n');
    }
    match write_sidecar_bytes(&sidecar, &payload, overwrite, ctx.fsync) {
        WriteOutcome::Written => {
            log.info(&format!("lyrics sidecar: {}", sidecar.display()));
            Some(sidecar.to_string_lossy().into_owned())
        }
        WriteOutcome::Exists => {
            log.info(&format!(
                "lyrics sidecar exists; keeping existing file ({})",
                sidecar.display()
            ));
            None
        }
        WriteOutcome::Failed(error) => {
            log.warning(&format!(
                "lyrics sidecar write failed ({}): {error}",
                sidecar.display()
            ));
            None
        }
    }
}

/// Write a `cover.<ext>` sidecar next to `path` from cached cover bytes (hiro
/// `_write_cover_sidecar`). The overwrite position bookkeeping mirrors hiro's
/// batch-run rules; sequential runs keep the maps empty (position 0).
fn write_cover_sidecar(
    path: &Path,
    meta_info: &MediaMetaInfo,
    ctx: &RunContext,
    outputs: crate::media_outputs::MediaOutputs,
    overwrite: bool,
) -> Option<String> {
    let log = get_logger("runtime");
    if !outputs.artwork_sidecar {
        return None;
    }
    let data = meta_info.artwork_bytes.as_ref()?;
    if data.is_empty() {
        return None;
    }
    let sidecar = path.with_file_name(format!(
        "cover{}",
        cover_sidecar_extension(&meta_info.artwork_mime)
    ));
    // hiro serializes cover writes with a per-context lock; the cover-position
    // maps sit behind `Mutex` (lock_mutex). Only explicit replacement honors
    // the input order.
    if overwrite {
        let position = lock_mutex(&ctx.cover_positions).get(path).copied().unwrap_or(0);
        let written = lock_mutex(&ctx.written_cover_positions).get(&sidecar).copied();
        if let Some(written) = written {
            if written > position {
                return None;
            }
        }
    }
    match write_sidecar_bytes(&sidecar, data, overwrite, ctx.fsync) {
        WriteOutcome::Written => {
            if overwrite {
                let position = lock_mutex(&ctx.cover_positions).get(path).copied().unwrap_or(0);
                lock_mutex(&ctx.written_cover_positions).insert(sidecar.clone(), position);
            }
            log.info(&format!("cover sidecar: {}", sidecar.display()));
            Some(sidecar.to_string_lossy().into_owned())
        }
        WriteOutcome::Exists => {
            log.info(&format!(
                "cover sidecar exists; keeping existing file ({})",
                sidecar.display()
            ));
            None
        }
        WriteOutcome::Failed(error) => {
            log.warning(&format!(
                "cover sidecar write failed ({}): {error}",
                sidecar.display()
            ));
            None
        }
    }
}

enum WriteOutcome {
    Written,
    Exists,
    Failed(String),
}

fn write_sidecar_bytes(
    sidecar: &Path,
    data: &[u8],
    overwrite: bool,
    fsync: bool,
) -> WriteOutcome {
    let mut options = OpenOptions::new();
    options.write(true);
    if overwrite {
        options.create(true).truncate(true);
    } else {
        // Exclusive creation protects existing files even across processes.
        options.create_new(true);
    }
    let mut handle = match options.open(sidecar) {
        Ok(handle) => handle,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            return WriteOutcome::Exists;
        }
        Err(error) => return WriteOutcome::Failed(error.to_string()),
    };
    if let Err(error) = handle.write_all(data).and_then(|_| handle.flush()) {
        return WriteOutcome::Failed(error.to_string());
    }
    if fsync {
        if let Err(error) = handle.sync_all() {
            return WriteOutcome::Failed(error.to_string());
        }
    }
    WriteOutcome::Written
}

/// ALAC repair/verification report (hiro `_finalize_alac_output`'s dict).
#[derive(Debug, Clone, Default)]
pub struct AlacReport {
    pub frames: u32,
    pub escape_frames: u32,
    pub damaged: usize,
    pub repaired: u32,
    pub alac_broken: Option<String>,
    pub ffmpeg_verified: Option<bool>,
}

/// Whether the output is an ALAC rendition (hiro `_is_alac_quality`).
pub fn is_alac_quality(quality: &str, variant: Option<&Variant>) -> bool {
    if let Some(variant) = variant {
        return variant.is_alac();
    }
    let normalized = quality.trim().to_lowercase();
    normalized == "alac"
        || normalized == "hi-res"
        || matches!(normalized.as_str(), "lossless-48" | "hi-res-96" | "hi-res-192")
        || normalized.contains("alac")
}

/// Scan, repair, and tag damaged ALAC escape frames in a freshly written track
/// (hiro `_finalize_alac_output`).
pub fn finalize_alac_output(
    path: &Path,
    quality: &str,
    ctx: &RunContext,
    variant: Option<&Variant>,
    embed_metadata: bool,
) -> Option<AlacReport> {
    let log = get_logger("runtime");
    let enabled = ctx.alac_repair;
    let verify_with_ffmpeg = ctx.ffmpeg_verify;
    let mut report: Option<AlacReport> = None;
    if enabled && is_alac_quality(quality, variant) {
        let scan = match scan_alac_file(path) {
            Ok(scan) => Some(scan),
            Err(error) => {
                log.debug(&format!(
                    "alac scan skipped ({}): {error}",
                    path.display()
                ));
                None
            }
        };
        if let Some(scan) = scan {
            let damaged = scan.damaged_frames.len();
            let mut repaired = 0u32;
            let mut alac_broken_tag = String::new();
            if damaged > 0 {
                log.warning(&format!(
                    "alac: {damaged} damaged frame(s) in {}; repairing",
                    path.display()
                ));
                let mut repair_report: Option<reprise_crypto::alac_repair::RepairReport> = None;
                match repair_alac_file(path, None, &RepairParams::default()) {
                    Ok(report) => {
                        repaired = report.repaired_count;
                        log.info(&format!("alac: repaired {repaired}/{damaged} frame(s)"));
                        repair_report = Some(report);
                    }
                    Err(error) => {
                        log.warning(&format!(
                            "alac repair failed ({}): {error}",
                            path.display()
                        ));
                    }
                }
                let checked_at_unix = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs() as i64)
                    .ok();
                let broken_ref = match &repair_report {
                    Some(report) => AlacBrokenRef::Repair(report),
                    None => AlacBrokenRef::Scan(&scan),
                };
                alac_broken_tag = format_alac_broken_tag(
                    Some(broken_ref),
                    &BrokenTagOptions {
                        checked_at_unix,
                        by: "reprise",
                        ..BrokenTagOptions::default()
                    },
                );
                if !alac_broken_tag.is_empty() && embed_metadata {
                    if let Err(error) = write_alac_broken_tag(path, &alac_broken_tag, ctx.fsync) {
                        log.warning(&format!(
                            "alac tag write failed ({}): {error}",
                            path.display()
                        ));
                    }
                }
            }
            let mut entry = AlacReport {
                frames: scan.total_frames,
                escape_frames: scan.escape_frames,
                damaged,
                repaired,
                alac_broken: None,
                ffmpeg_verified: None,
            };
            if !alac_broken_tag.is_empty() {
                entry.alac_broken = Some(alac_broken_tag);
            }
            report = Some(entry);
        }
    }
    if verify_with_ffmpeg {
        let entry = report.get_or_insert_with(AlacReport::default);
        entry.ffmpeg_verified = ffmpeg_decode_verify(path);
    }
    report
}

/// Write the `----:com.apple.iTunes:AlacBroken` freeform tag into the file
/// (hiro `write_alac_broken_tag`).
fn write_alac_broken_tag(path: &Path, tag: &str, fsync: bool) -> Result<(), String> {
    write_mp4_freeform_tag(path, MP4_ALAC_BROKEN_KEY, tag, FREE_FORM_MEAN, fsync)
        .map_err(|error| error.to_string())
}

/// Locate the `ffmpeg` executable on PATH (hiro `shutil.which`).
fn find_ffmpeg() -> Option<PathBuf> {
    let names: &[&str] = if cfg!(windows) {
        &["ffmpeg.exe", "ffmpeg"]
    } else {
        &["ffmpeg"]
    };
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        for name in names {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Decode the first audio track once with ffmpeg to prove the file is playable
/// (hiro `_ffmpeg_decode_verify`). `None` when ffmpeg is unavailable or cannot
/// be executed, so callers can distinguish "not checked" from a real failure.
pub fn ffmpeg_decode_verify(path: &Path) -> Option<bool> {
    let log = get_logger("runtime");
    let Some(ffmpeg) = find_ffmpeg() else {
        log.info("ffmpeg verify: skipped (ffmpeg not found)");
        return None;
    };
    let output = std::process::Command::new(ffmpeg)
        .args([
            "-v",
            "error",
            "-i",
            &path.to_string_lossy(),
            "-map",
            "0:a:0",
            "-f",
            "null",
            "-",
        ])
        .output();
    let output = match output {
        Ok(output) => output,
        Err(error) => {
            log.warning(&format!("ffmpeg verify: failed to run ffmpeg: {error}"));
            return None;
        }
    };
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let first = stderr.lines().next().unwrap_or("unknown");
        log.warning(&format!("ffmpeg verify: decode errors: {first}"));
        return Some(false);
    }
    log.info(&format!(
        "ffmpeg verify: decoded cleanly ({})",
        path.display()
    ));
    Some(true)
}