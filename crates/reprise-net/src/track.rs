//! Higher-level track download orchestration for HLS (master -> variant -> media -> keys).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use reprise_crypto::m3u8::{
    parse_master, parse_media, MasterPlaylist, MediaPlaylist, Variant,
};

use crate::error::{Error, Result};
use crate::http::HttpGet;
use crate::pipeline::{
    download_and_decrypt_segments, fetch_range_with_retry, join_media_url, DownloadOptions,
    RetryPolicy, SegmentKey,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackDownloadResult {
    pub path: PathBuf,
    pub quality: String,
    pub variant_uri: String,
    pub variant_url: String,
    pub variant: Variant,
    pub key_uris: Vec<String>,
}

/// Ordered, de-duplicated quality fallback chain.
pub fn quality_candidates(quality: &str, quality_priority: &[&str]) -> Vec<String> {
    let mut candidates: Vec<String> = Vec::new();
    for candidate in std::iter::once(quality).chain(quality_priority.iter().copied()) {
        if !candidate.is_empty() && !candidates.iter().any(|c| c == candidate) {
            candidates.push(candidate.to_owned());
        }
    }
    if candidates.is_empty() {
        candidates.push(quality.to_owned());
    }
    candidates
}

fn fetch_text(
    http: &dyn HttpGet,
    url: &str,
    headers: &BTreeMap<String, String>,
    label: &str,
    retry: &RetryPolicy,
) -> Result<String> {
    let bytes = fetch_range_with_retry(http, url, headers, None, label, retry)?;
    String::from_utf8(bytes)
        .map_err(|e| Error::new(format!("{label} is not valid UTF-8: {e}")))
}

pub fn fetch_master_playlist(
    http: &dyn HttpGet,
    master_url: &str,
    headers: &BTreeMap<String, String>,
    retry: &RetryPolicy,
) -> Result<MasterPlaylist> {
    let text = fetch_text(http, master_url, headers, "master playlist", retry)?;
    parse_master(&text).map_err(|e| Error::new(e.to_string()))
}

pub fn fetch_media_playlist(
    http: &dyn HttpGet,
    variant_url: &str,
    headers: &BTreeMap<String, String>,
    retry: &RetryPolicy,
) -> Result<MediaPlaylist> {
    let text = fetch_text(http, variant_url, headers, "media playlist", retry)?;
    parse_media(&text).map_err(|e| Error::new(e.to_string()))
}

/// Select the first candidate quality that matches a variant.
pub fn select_variant<'a>(
    master: &'a MasterPlaylist,
    candidates: &[String],
) -> Result<(String, &'a Variant)> {
    let mut last_error: Option<Error> = None;
    for candidate in candidates {
        match master.by_quality(candidate) {
            Ok(Some(variant)) => return Ok((candidate.clone(), variant)),
            Ok(None) => {}
            Err(error) => last_error = Some(Error::new(error.to_string())),
        }
    }
    if let Some(error) = last_error {
        return Err(error);
    }
    Err(Error::new("no variant matches the requested quality"))
}

/// Unique key URIs in first-seen part order; falls back to the playlist-level key.
pub fn collect_key_uris(media: &MediaPlaylist) -> Vec<String> {
    let mut uris: Vec<String> = Vec::new();
    for part in &media.parts {
        if let Some(key) = &part.key {
            if !key.uri.is_empty() && !uris.iter().any(|uri| uri == &key.uri) {
                uris.push(key.uri.clone());
            }
        }
    }
    if uris.is_empty() {
        if let Some(key) = &media.key {
            if !key.uri.is_empty() {
                uris.push(key.uri.clone());
            }
        }
    }
    uris
}

/// Resolve master -> variant -> media playlist, acquire each unique key via `resolve_key`,
/// then download, decrypt, finalize, and commit the track.
pub fn download_hls_track<F>(
    http: &dyn HttpGet,
    master_url: &str,
    out_path: &Path,
    headers: &BTreeMap<String, String>,
    quality: &str,
    quality_priority: &[&str],
    mut resolve_key: F,
    options: &DownloadOptions<'_>,
) -> Result<TrackDownloadResult>
where
    F: FnMut(&str) -> Result<SegmentKey>,
{
    let candidates = quality_candidates(quality, quality_priority);
    let master = fetch_master_playlist(http, master_url, headers, &options.retry)?;
    let (effective_quality, variant) = select_variant(&master, &candidates)?;
    let variant_url = join_media_url(master_url, &variant.uri);
    let media = fetch_media_playlist(http, &variant_url, headers, &options.retry)?;
    let key_uris = collect_key_uris(&media);
    if key_uris.is_empty() {
        return Err(Error::new("media playlist has no key URI"));
    }
    let mut keys_by_uri: BTreeMap<String, SegmentKey> = BTreeMap::new();
    for uri in &key_uris {
        keys_by_uri.insert(uri.clone(), resolve_key(uri)?);
    }
    let primary = keys_by_uri
        .get(key_uris.last().unwrap())
        .ok_or_else(|| Error::new("media playlist has no key URI"))?;
    let path = download_and_decrypt_segments(
        http,
        &media,
        &primary.key,
        primary.iv.as_deref(),
        &variant_url,
        out_path,
        headers,
        Some(&keys_by_uri),
        options,
    )?;
    Ok(TrackDownloadResult {
        path,
        quality: effective_quality,
        variant_uri: variant.uri.clone(),
        variant_url,
        variant: variant.clone(),
        key_uris,
    })
}
