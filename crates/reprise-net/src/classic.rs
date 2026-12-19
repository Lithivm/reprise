//! Classic (non-fragmented) MP4/M4V asset selection, verification, and download.
//!
//! Rust port of the asset/chunk/pipeline portions of hiro/classic.py and
//! hiro/media_pipeline.py (AGPL-3.0, reimplemented).

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use reprise_crypto::classic::resolve_sinf_tracks;
use reprise_crypto::mp4::{decrypt_classic_mp4, ClassicDecryptStats, TrackMetadata};
use reprise_crypto::mp4stream::resume_offset;
use reprise_crypto::pipeline::finalize_m4a_file;

use crate::error::{Error, Result};
use crate::http::{HttpGet, HttpStream};
use crate::log::get_logger;
use crate::pipeline::{
    check_output_target, cleanup_part, commit_part, fetch_range_with_retry, io_error, part_path_for,
    RetryPolicy,
};

pub const CLASSIC_DOWNLOAD_CHUNK_BYTES: u64 = 8 * 1024 * 1024;
pub const VIDEO_QUALITIES: [&str; 5] = ["best", "1080p", "720p", "480p", "sd"];

const VIDEO_FLAVOR_ORDER: [(&str, &[&str]); 5] = [
    ("best", &["1080p", "hdmv", "720p", "480p", "sdmv"]),
    ("1080p", &["1080p", "hdmv", "720p", "480p", "sdmv"]),
    ("720p", &["hdmv", "720p", "1080p", "480p", "sdmv"]),
    ("480p", &["480p", "sdmv", "hdmv", "720p", "1080p"]),
    ("sd", &["sdmv", "480p", "hdmv", "720p", "1080p"]),
];

const VIDEO_FLAVOR_META: [(&str, &str, &str); 5] = [
    ("1080p", "1080p", "1920x1080"),
    ("hdmv", "720p", "1280x720"),
    ("720p", "720p", "1280x720"),
    ("480p", "480p", "720x480"),
    ("sdmv", "sd", "640x480"),
];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClassicChunks {
    pub chunk_size: u64,
    pub hashes: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClassicAsset {
    pub flavor: String,
    pub url: String,
    pub file_size: Option<u64>,
    pub file_extension: String,
    pub kind: String,
    pub md5: String,
    pub sinfs: Vec<(i32, Vec<u8>)>,
    pub chunks: Option<ClassicChunks>,
    pub metadata: BTreeMap<String, String>,
    pub artwork_url: String,
}

impl ClassicAsset {
    pub fn is_video(&self) -> bool {
        let extension = self.file_extension.trim_start_matches('.').to_lowercase();
        let kind = self.kind.to_lowercase();
        let flavor = self.flavor.to_lowercase();
        extension == "m4v"
            || kind.contains("video")
            || VIDEO_FLAVOR_META
                .iter()
                .any(|(name, _, _)| *name == flavor)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClassicChunkReport {
    pub ok: bool,
    pub actual_size: usize,
    pub expected_size: Option<u64>,
    pub md5_checked: bool,
    pub chunks_checked: usize,
    pub warnings: Vec<String>,
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassicKey {
    pub key: Vec<u8>,
    pub iv: Vec<u8>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClassicAssetDescription {
    pub flavor: String,
    pub quality_tier: String,
    pub resolution: String,
    pub file_size: Option<u64>,
    pub file_extension: String,
    pub kind: String,
    pub tracks: Vec<String>,
    pub has_chunks: bool,
}

pub fn normalize_video_quality(value: Option<&str>) -> Result<String> {
    let Some(value) = value.map(str::trim).filter(|v| !v.is_empty()) else {
        return Ok("best".to_owned());
    };
    let key = value.to_lowercase();
    let normalized = match key.as_str() {
        "best" | "highest" | "auto" => "best",
        "1080p" | "1080" | "fhd" => "1080p",
        "720p" | "720" | "hdmv" | "hd" => "720p",
        "480p" | "480" => "480p",
        "sd" | "sdmv" => "sd",
        _ => {
            return Err(Error::new(format!(
                "invalid video quality {value:?}; valid choices: {}",
                VIDEO_QUALITIES.join(", ")
            )));
        }
    };
    Ok(normalized.to_owned())
}

/// Select the best matching Classic asset (mirrors `select_classic_asset`).
pub fn select_classic_asset<'a>(
    assets: &'a [ClassicAsset],
    video_quality: Option<&str>,
    prefer_video: bool,
) -> Result<&'a ClassicAsset> {
    if assets.is_empty() {
        return Err(Error::new("dispatch response contains no Classic assets"));
    }
    if prefer_video {
        let videos: Vec<&ClassicAsset> = assets.iter().filter(|a| a.is_video()).collect();
        if !videos.is_empty() {
            let tier = normalize_video_quality(video_quality)?;
            let order = VIDEO_FLAVOR_ORDER
                .iter()
                .find(|(name, _)| *name == tier)
                .map(|(_, order)| *order)
                .unwrap_or(&[]);
            for want in order {
                if let Some(asset) = videos
                    .iter()
                    .find(|a| a.flavor.eq_ignore_ascii_case(want))
                {
                    return Ok(asset);
                }
            }
            return Ok(videos
                .into_iter()
                .max_by_key(|a| a.file_size.unwrap_or(0))
                .unwrap());
        }
    }
    for want in ["hq", "plus", "aac", "lq"] {
        if let Some(asset) = assets
            .iter()
            .find(|a| a.flavor.eq_ignore_ascii_case(want))
        {
            return Ok(asset);
        }
    }
    Ok(assets
        .iter()
        .max_by_key(|a| a.file_size.unwrap_or(0))
        .unwrap())
}

/// Primary choice first, then the remaining assets by descending file size.
pub fn order_classic_assets<'a>(
    assets: &'a [ClassicAsset],
    video_quality: Option<&str>,
    prefer_video: bool,
) -> Result<Vec<&'a ClassicAsset>> {
    if assets.is_empty() {
        return Ok(Vec::new());
    }
    let primary = select_classic_asset(assets, video_quality, prefer_video)?;
    let mut rest: Vec<&ClassicAsset> = assets.iter().filter(|a| !std::ptr::eq(*a, primary)).collect();
    rest.sort_by(|a, b| b.file_size.unwrap_or(0).cmp(&a.file_size.unwrap_or(0)));
    let mut ordered = vec![primary];
    ordered.extend(rest);
    Ok(ordered)
}

pub fn describe_classic_asset(asset: &ClassicAsset) -> ClassicAssetDescription {
    let (tier, resolution) = VIDEO_FLAVOR_META
        .iter()
        .find(|(flavor, _, _)| *flavor == asset.flavor.to_lowercase())
        .map(|(_, tier, resolution)| (*tier, *resolution))
        .unwrap_or((asset.flavor.as_str(), ""));
    ClassicAssetDescription {
        flavor: asset.flavor.clone(),
        quality_tier: if tier.is_empty() {
            "classic".to_owned()
        } else {
            tier.to_owned()
        },
        resolution: resolution.to_owned(),
        file_size: asset.file_size,
        file_extension: if asset.file_extension.is_empty() {
            if asset.is_video() { "m4v" } else { "m4a" }.to_owned()
        } else {
            asset.file_extension.clone()
        },
        kind: asset.kind.clone(),
        tracks: described_track_names(asset),
        has_chunks: asset.chunks.is_some(),
    }
}

fn described_track_names(asset: &ClassicAsset) -> Vec<String> {
    let mut resolved = resolve_sinf_tracks(&asset.sinfs, asset.is_video());
    resolved.sort_by_key(|(_, track, _)| match track.as_str() {
        "video" => 0,
        "audio" => 1,
        "subtitle" => 2,
        _ => 99,
    });
    resolved.into_iter().map(|(_, track, _)| track).collect()
}

fn plist_scalar_string(value: &plist::Value) -> String {
    match value {
        plist::Value::String(text) => text.clone(),
        plist::Value::Integer(number) => number
            .as_signed()
            .map(|n| n.to_string())
            .or_else(|| number.as_unsigned().map(|n| n.to_string()))
            .unwrap_or_default(),
        plist::Value::Real(number) => number.to_string(),
        plist::Value::Boolean(flag) => flag.to_string(),
        _ => String::new(),
    }
}

fn plist_int(value: &plist::Value) -> Option<i64> {
    value
        .as_signed_integer()
        .or_else(|| value.as_unsigned_integer().and_then(|n| i64::try_from(n).ok()))
}

fn plist_string_at(dict: &plist::Dictionary, key: &str) -> String {
    dict.get(key).map(plist_scalar_string).unwrap_or_default()
}

fn parse_classic_chunks(value: &plist::Value) -> Option<ClassicChunks> {
    let dict = value.as_dictionary()?;
    let chunk_size = dict
        .get("chunkSize")
        .and_then(plist_int)
        .filter(|n| *n > 0)
        .unwrap_or(0) as u64;
    let hashes = dict
        .get("hashes")
        .and_then(|v| v.as_array())
        .map(|list| list.iter().map(plist_scalar_string).collect())
        .unwrap_or_default();
    Some(ClassicChunks { chunk_size, hashes })
}

/// Parse a subPlaybackDispatch response body (XML or binary plist).
pub fn parse_dispatch_document(body: &[u8]) -> Result<plist::Value> {
    plist::Value::from_reader(std::io::Cursor::new(body))
        .map_err(|e| Error::new(format!("subPlaybackDispatch returned an unreadable body: {e}")))
}

/// Extract Classic downloadable assets (URL + sinfs) from a subPlaybackDispatch plist.
pub fn extract_classic_assets(document: &plist::Value) -> Vec<ClassicAsset> {
    let mut assets = Vec::new();
    let Some(root) = document.as_dictionary() else {
        return assets;
    };
    let Some(items) = root.get("songList").and_then(|v| v.as_array()) else {
        return assets;
    };
    let Some(first) = items.first().and_then(|v| v.as_dictionary()) else {
        return assets;
    };
    let Some(raw_assets) = first.get("assets").and_then(|v| v.as_array()) else {
        return assets;
    };
    for item in raw_assets {
        let Some(item) = item.as_dictionary() else {
            continue;
        };
        let url = plist_string_at(item, "URL").trim().to_owned();
        if url.is_empty() {
            continue;
        }
        let Some(raw_sinfs) = item.get("sinfs").and_then(|v| v.as_array()) else {
            continue;
        };
        if raw_sinfs.is_empty() {
            continue;
        }
        let mut sinfs: Vec<(i32, Vec<u8>)> = Vec::new();
        for sinf in raw_sinfs {
            let Some(entry) = sinf.as_dictionary() else {
                continue;
            };
            let Some(payload) = entry.get("sinf2").and_then(|v| v.as_data()) else {
                continue;
            };
            if payload.is_empty() {
                continue;
            }
            let id = entry.get("id").and_then(plist_int).unwrap_or(0) as i32;
            sinfs.push((id, payload.to_vec()));
        }
        if sinfs.is_empty() {
            continue;
        }
        let meta = item.get("metadata").and_then(|v| v.as_dictionary());
        let metadata: BTreeMap<String, String> = meta
            .into_iter()
            .flatten()
            .map(|(key, value)| (key.clone(), plist_scalar_string(value)))
            .collect();
        let file_size = item
            .get("file-size")
            .and_then(plist_int)
            .filter(|n| *n > 0)
            .map(|n| n as u64);
        let chunks = item.get("chunks").and_then(parse_classic_chunks);
        assets.push(ClassicAsset {
            flavor: plist_string_at(item, "flavor"),
            url,
            file_size,
            file_extension: meta
                .map(|m| plist_string_at(m, "fileExtension"))
                .unwrap_or_default(),
            kind: meta.map(|m| plist_string_at(m, "kind")).unwrap_or_default(),
            md5: plist_string_at(item, "md5").trim().to_lowercase(),
            sinfs,
            chunks,
            metadata,
            artwork_url: plist_string_at(item, "artworkURL"),
        });
    }
    assets
}

fn md5(data: &[u8]) -> [u8; 16] {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5,
        9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10,
        15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    const K: [u32; 64] = [
        0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613,
        0xfd469501, 0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193,
        0xa679438e, 0x49b40821, 0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d,
        0x02441453, 0xd8a1e681, 0xe7d3fbc8, 0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed,
        0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a, 0xfffa3942, 0x8771f681, 0x6d9d6122,
        0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70, 0x289b7ec6, 0xeaa127fa,
        0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665, 0xf4292244,
        0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
        0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb,
        0xeb86d391,
    ];
    let mut message = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_len.to_le_bytes());
    let mut state = [0x67452301u32, 0xefcdab89, 0x98badcfe, 0x10325476];
    for block in message.chunks_exact(64) {
        let mut words = [0u32; 16];
        for (i, word) in words.iter_mut().enumerate() {
            *word = u32::from_le_bytes(block[i * 4..i * 4 + 4].try_into().unwrap());
        }
        let [mut a, mut b, mut c, mut d] = state;
        for i in 0..64 {
            let (f, g) = match i {
                0..=15 => ((b & c) | (!b & d), i),
                16..=31 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                32..=47 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let temp = d;
            d = c;
            c = b;
            let sum = a
                .wrapping_add(f)
                .wrapping_add(K[i])
                .wrapping_add(words[g]);
            b = b.wrapping_add(sum.rotate_left(S[i]));
            a = temp;
        }
        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
    }
    let mut out = [0u8; 16];
    for (i, word) in state.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_le_bytes());
    }
    out
}

fn md5_hex(data: &[u8]) -> String {
    let digest = md5(data);
    let mut text = String::with_capacity(32);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut text, "{byte:02x}");
    }
    text
}

/// Verify Classic ciphertext against declared size, MD5, and chunk MD5 hashes.
pub fn verify_classic_chunks(
    data: &[u8],
    chunks_info: Option<&ClassicChunks>,
    expected_md5: &str,
    expected_size: Option<u64>,
) -> ClassicChunkReport {
    let actual_size = data.len();
    let mut warnings = Vec::new();
    let mut errors = Vec::new();
    if let Some(expected) = expected_size {
        if actual_size as u64 != expected {
            errors.push(format!(
                "file size mismatch: expected {expected} bytes, got {actual_size}"
            ));
        }
    }
    let mut md5_checked = false;
    let expected_md5_clean = expected_md5.trim().to_lowercase();
    if !expected_md5_clean.is_empty() {
        let actual = md5_hex(data);
        md5_checked = true;
        if actual != expected_md5_clean {
            errors.push(format!(
                "MD5 mismatch: expected {expected_md5_clean}, got {actual}"
            ));
        }
    }
    let mut chunks_checked = 0usize;
    if let Some(chunks) = chunks_info {
        if chunks.chunk_size > 0 && !chunks.hashes.is_empty() {
            for (idx, expected_hash) in chunks.hashes.iter().enumerate() {
                let start = idx as u64 * chunks.chunk_size;
                if start >= data.len() as u64 {
                    errors.push(format!("missing chunk {idx} at offset {start}"));
                    break;
                }
                let end = (start + chunks.chunk_size).min(data.len() as u64) as usize;
                let actual = md5_hex(&data[start as usize..end]);
                if actual != expected_hash.trim().to_lowercase() {
                    errors.push(format!(
                        "chunk {idx} MD5 mismatch: expected {expected_hash}, got {actual}"
                    ));
                    break;
                }
                chunks_checked += 1;
            }
        } else {
            warnings.push("chunks metadata incomplete; skipped chunk hash check".to_owned());
        }
    }
    ClassicChunkReport {
        ok: errors.is_empty(),
        actual_size,
        expected_size,
        md5_checked,
        chunks_checked,
        warnings,
        errors,
    }
}

pub struct ClassicDownloadOptions<'a> {
    pub headers: &'a BTreeMap<String, String>,
    pub overwrite: bool,
    pub keep_part_on_error: bool,
    pub metadata: Option<&'a TrackMetadata>,
    pub faststart: bool,
    pub progressive: bool,
    pub verify_chunks: bool,
    pub patch_boxes: bool,
    pub retry: RetryPolicy,
    pub fsync: bool,
    /// Resume a previous partial download from the last complete box boundary.
    pub resume: bool,
    /// Streaming client used when [`ClassicDownloadOptions::resume`] is set.
    pub streamer: Option<&'a dyn HttpStream>,
}

impl Default for ClassicDownloadOptions<'_> {
    fn default() -> Self {
        static EMPTY: std::sync::LazyLock<BTreeMap<String, String>> =
            std::sync::LazyLock::new(BTreeMap::new);
        Self {
            headers: &EMPTY,
            overwrite: false,
            keep_part_on_error: false,
            metadata: None,
            faststart: true,
            progressive: false,
            verify_chunks: true,
            patch_boxes: true,
            retry: RetryPolicy::default(),
            fsync: true,
            resume: false,
            streamer: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassicDownloadResult {
    pub path: PathBuf,
    pub stats: ClassicDecryptStats,
    pub chunk_verification: Option<ClassicChunkReport>,
    pub faststart: bool,
    pub progressive: bool,
    pub metadata_applied: bool,
}

fn download_classic_bytes(
    http: &dyn HttpGet,
    url: &str,
    headers: &BTreeMap<String, String>,
    expected_size: Option<u64>,
    retry: &RetryPolicy,
) -> Result<Vec<u8>> {
    if let Some(expected) = expected_size.filter(|size| *size > CLASSIC_DOWNLOAD_CHUNK_BYTES) {
        let first = fetch_range_with_retry(
            http,
            url,
            headers,
            Some((0, CLASSIC_DOWNLOAD_CHUNK_BYTES)),
            "classic chunk 1",
            retry,
        )?;
        if first.len() as u64 >= expected {
            return Ok(first);
        }
        let mut buffer = first;
        let mut offset = buffer.len() as u64;
        let mut chunk_index = 2u64;
        while offset < expected {
            let length = CLASSIC_DOWNLOAD_CHUNK_BYTES.min(expected - offset);
            let chunk = fetch_range_with_retry(
                http,
                url,
                headers,
                Some((offset, length)),
                &format!("classic chunk {chunk_index}"),
                retry,
            )?;
            if chunk.is_empty() {
                break;
            }
            offset += chunk.len() as u64;
            buffer.extend_from_slice(&chunk);
            chunk_index += 1;
        }
        return Ok(buffer);
    }
    fetch_range_with_retry(http, url, headers, None, "classic asset", retry)
}

/// Stream a Classic asset into `part` resuming at the last complete box
/// boundary (hiro `_download_classic_bytes_resumable`).
///
/// When a previous attempt left a partial file, [`resume_offset`] yields a
/// box-boundary restart point that never lands mid-box; any trailing
/// incomplete box is truncated before the resumed range is appended. Any
/// transport, size or box-completeness failure raises so the caller can fall
/// back to a fresh, non-resumed download.
fn download_classic_bytes_resumable(
    streamer: &dyn HttpStream,
    url: &str,
    headers: &BTreeMap<String, String>,
    part: &Path,
    expected_size: Option<u64>,
    fsync: bool,
) -> Result<Vec<u8>> {
    let mut start = 0u64;
    if part.exists() {
        start = resume_offset(part).unwrap_or(0);
        let current = fs::metadata(part).map_err(|e| io_error("stat part file", e))?.len();
        if start < current {
            let handle = OpenOptions::new()
                .write(true)
                .open(part)
                .map_err(|e| io_error("open part file for truncate", e))?;
            handle
                .set_len(start)
                .map_err(|e| io_error("truncate part file", e))?;
        } else if start > current {
            start = 0;
        }
    }
    let mut handle = OpenOptions::new()
        .create(true)
        .write(true)
        .append(start > 0)
        .truncate(start == 0)
        .open(part)
        .map_err(|e| io_error("open part file for resume", e))?;
    streamer
        .stream_from(url, headers, start, &mut handle)
        .map_err(|e| Error::new(format!("classic resume stream failed: {}", e.message)))?;
    handle.flush().map_err(|e| io_error("flush part file", e))?;
    if fsync {
        handle.sync_all().map_err(|e| io_error("sync part file", e))?;
    }
    drop(handle);
    let total = fs::metadata(part).map_err(|e| io_error("stat part file", e))?.len();
    if let Some(expected) = expected_size {
        if total != expected {
            return Err(Error::new(format!(
                "resumed classic download size mismatch: expected={expected}, actual={total}"
            )));
        }
    }
    if resume_offset(part).map_err(|e| Error::new(e.to_string()))? != total {
        return Err(Error::new(
            "resumed classic download left a truncated trailing box",
        ));
    }
    fs::read(part).map_err(|e| io_error("read part file", e))
}

/// Download, verify, decrypt, finalize, and atomically commit a Classic asset.
pub fn download_and_decrypt_classic(
    http: &dyn HttpGet,
    asset: &ClassicAsset,
    keys_by_track: &BTreeMap<String, ClassicKey>,
    out_path: &Path,
    options: &ClassicDownloadOptions<'_>,
) -> Result<ClassicDownloadResult> {
    let target = out_path.to_path_buf();
    check_output_target(&target, options.overwrite)?;
    if let Some(parent) = target.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| io_error("create output dir", e))?;
        }
    }
    let part = part_path_for(&target);
    let result = (|| -> Result<ClassicDownloadResult> {
        let mut raw = None;
        if options.resume {
            if let Some(streamer) = options.streamer {
                match download_classic_bytes_resumable(
                    streamer,
                    &asset.url,
                    options.headers,
                    &part,
                    asset.file_size,
                    options.fsync,
                ) {
                    Ok(bytes) => raw = Some(bytes),
                    Err(error) => {
                        get_logger("media").warning(&format!(
                            "classic resume failed ({error}); re-downloading from scratch"
                        ));
                        cleanup_part(&part);
                    }
                }
            }
        }
        let raw = match raw {
            Some(bytes) => bytes,
            None => download_classic_bytes(
                http,
                &asset.url,
                options.headers,
                asset.file_size,
                &options.retry,
            )?,
        };
        let chunk_report = if options.verify_chunks {
            let report = verify_classic_chunks(
                &raw,
                asset.chunks.as_ref(),
                &asset.md5,
                asset.file_size,
            );
            if !report.ok {
                return Err(Error::new(format!(
                    "classic asset integrity check failed: {}",
                    report.errors.join("; ")
                )));
            }
            Some(report)
        } else {
            None
        };
        let keys: Vec<(&str, &[u8], &[u8])> = keys_by_track
            .iter()
            .map(|(name, material)| (name.as_str(), material.key.as_slice(), material.iv.as_slice()))
            .collect();
        let (plaintext, mut stats) = decrypt_classic_mp4(&raw, &keys, options.patch_boxes)?;
        let mut handle = File::create(&part).map_err(|e| io_error("create part file", e))?;
        handle
            .write_all(&plaintext)
            .map_err(|e| io_error("write part file", e))?;
        handle.flush().map_err(|e| io_error("flush part file", e))?;
        if options.fsync {
            handle
                .sync_all()
                .map_err(|e| io_error("sync part file", e))?;
        }
        drop(handle);
        let apply_metadata = options.metadata.is_some_and(|meta| !meta.is_empty());
        if apply_metadata || options.faststart || options.progressive {
            finalize_m4a_file(
                &part,
                if apply_metadata { options.metadata } else { None },
                options.faststart,
                options.progressive,
                options.fsync,
            )?;
        }
        commit_part(&part, &target, options.overwrite)?;
        stats.total_bytes = fs::metadata(&target)
            .map_err(|e| io_error("stat output file", e))?
            .len() as usize;
        Ok(ClassicDownloadResult {
            path: target.clone(),
            stats,
            chunk_verification: chunk_report,
            faststart: options.faststart,
            progressive: options.progressive,
            metadata_applied: apply_metadata,
        })
    })();
    if let Err(error) = result {
        if !options.keep_part_on_error {
            cleanup_part(&part);
        }
        return Err(error);
    }
    result
}
