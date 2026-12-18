//! Cover artwork URL formatting, download, and the in-process cover cache.
//!
//! Port of hiro/live.py artwork helpers (AGPL-3.0, reimplemented).

use std::collections::BTreeMap;
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use reprise_net::http::{HttpGet, HttpResponse};

use crate::live::catalog::{DEFAULT_ARTWORK_FORMAT, DEFAULT_ARTWORK_SIZE};
use crate::{Error, Result};

pub const ARTWORK_FORMATS: [&str; 2] = ["jpg", "png"];
const MAX_ARTWORK_TOKEN: &str = "10000x0w-999";
const ARTWORK_ORIGINAL_BASE: &str = "https://a5.mzstatic.com/us/r1000/0";

/// Cover artwork bytes paired with the normalized MIME type.
pub type Artwork = (Vec<u8>, String);

/// Requested artwork rendition size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArtworkSize {
    Pixels(i64),
    Max,
}

impl Default for ArtworkSize {
    fn default() -> Self {
        ArtworkSize::Pixels(DEFAULT_ARTWORK_SIZE)
    }
}

/// Options for formatting and downloading artwork renditions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtworkOptions {
    pub size: ArtworkSize,
    pub max_width: i64,
    pub max_height: i64,
    pub variant: String,
    pub artwork_format: String,
}

impl Default for ArtworkOptions {
    fn default() -> Self {
        Self {
            size: ArtworkSize::default(),
            max_width: 0,
            max_height: 0,
            variant: String::new(),
            artwork_format: DEFAULT_ARTWORK_FORMAT.to_owned(),
        }
    }
}

/// Normalize and validate an artwork image format (`jpg`, `jpeg`, or `png`).
pub fn validate_artwork_format(value: &str) -> Result<String> {
    match value.trim().to_lowercase().as_str() {
        "jpg" | "jpeg" => Ok("jpg".to_owned()),
        "png" => Ok("png".to_owned()),
        _ => Err(Error::new(
            "artwork format must be 'jpg' or 'png' (alias: 'jpeg')",
        )),
    }
}

fn split_url_suffix(url: &str) -> (&str, &str) {
    let mut cut = url.len();
    for separator in ['?', '#'] {
        if let Some(index) = url.find(separator) {
            if index < cut {
                cut = index;
            }
        }
    }
    (&url[..cut], &url[cut..])
}

fn replace_final_image_ext(url: &str, ext: &str) -> String {
    let (base, suffix) = split_url_suffix(url);
    let Some(index) = base.rfind('/') else {
        return url.to_owned();
    };
    let head = &base[..index];
    let tail = &base[index + 1..];
    if tail.is_empty() {
        return url.to_owned();
    }
    let lower = tail.to_lowercase();
    for candidate in [".jpeg", ".jpg", ".png", ".webp"] {
        if lower.ends_with(candidate) {
            let stem = &tail[..tail.len() - candidate.len()];
            return format!("{head}/{stem}.{ext}{suffix}");
        }
    }
    url.to_owned()
}

/// Find `/{digits}x{digits}{tail}$` at the end of `base`, returning `(slash_index, tail)`.
fn lookup_artwork_dim(base: &str) -> Option<(usize, &str)> {
    let slash = base.rfind('/')?;
    let rest = &base[slash + 1..];
    let bytes = rest.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() && bytes[index].is_ascii_digit() {
        index += 1;
    }
    if index == 0 || index >= bytes.len() || bytes[index] != b'x' {
        return None;
    }
    index += 1;
    let digits_start = index;
    while index < bytes.len() && bytes[index].is_ascii_digit() {
        index += 1;
    }
    if index == digits_start || index >= bytes.len() {
        return None;
    }
    let tail = &rest[index..];
    if tail
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
    {
        Some((slash, tail))
    } else {
        None
    }
}

fn max_artwork_url(url: &str, ext: &str) -> String {
    if let Some(index) = url.find("{w}x{h}") {
        let bytes = url.as_bytes();
        let mut end = index + "{w}x{h}".len();
        while end < bytes.len() && !matches!(bytes[end], b'/' | b'?' | b'#') {
            end += 1;
        }
        let mut out = String::with_capacity(url.len());
        out.push_str(&url[..index]);
        out.push_str(MAX_ARTWORK_TOKEN);
        out.push('.');
        out.push_str(ext);
        out.push_str(&url[end..]);
        return out;
    }
    let (base, suffix) = split_url_suffix(url);
    if let Some((slash, _tail)) = lookup_artwork_dim(base) {
        return format!(
            "{}/{MAX_ARTWORK_TOKEN}.{ext}{suffix}",
            &base[..slash]
        );
    }
    url.to_owned()
}

fn original_artwork_url(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_owned();
    };
    if scheme != "http" && scheme != "https" {
        return url.to_owned();
    }
    let Some(dot) = rest.find('.') else {
        return url.to_owned();
    };
    let host_prefix = &rest[..dot];
    let Some(host_middle) = host_prefix
        .strip_prefix("is")
        .and_then(|value| value.strip_suffix("-ssl"))
    else {
        return url.to_owned();
    };
    if host_middle.is_empty() || !host_middle.bytes().all(|byte| byte.is_ascii_digit()) {
        return url.to_owned();
    }
    let Some(tail) = rest[dot..].strip_prefix(".mzstatic.com/image/thumb") else {
        return url.to_owned();
    };
    let rewritten = format!("{ARTWORK_ORIGINAL_BASE}{tail}");
    match rewritten.rfind('/') {
        Some(index) => rewritten[..index].to_owned(),
        None => rewritten,
    }
}

fn resolve_target_size(size: ArtworkSize) -> i64 {
    match size {
        ArtworkSize::Pixels(value) => {
            let value = if value == 0 { DEFAULT_ARTWORK_SIZE } else { value };
            value.max(1)
        }
        ArtworkSize::Max => DEFAULT_ARTWORK_SIZE,
    }
}

/// Expand an artwork URL template (`{w}`/`{h}`/`{f}`) or lookup dimension suffix.
pub fn format_artwork_url(template: &str, options: &ArtworkOptions) -> Result<String> {
    let ext = validate_artwork_format(&options.artwork_format)?;
    let url = template.trim();
    if url.is_empty() {
        return Ok(String::new());
    }
    let mut mode = options.variant.trim().to_lowercase();
    let max_size = matches!(options.size, ArtworkSize::Max);
    if max_size {
        mode = "max".to_owned();
    }
    if mode == "original" {
        return Ok(original_artwork_url(url));
    }
    if mode == "max" {
        return Ok(max_artwork_url(url, &ext));
    }
    let target = resolve_target_size(options.size);
    let width = if options.max_width > 0 {
        target.min(options.max_width)
    } else {
        target
    };
    let height = if options.max_height > 0 {
        target.min(options.max_height)
    } else {
        target
    };
    if url.contains("{w}") || url.contains("{h}") || url.contains("{f}") {
        let has_format_placeholder = url.contains("{f}");
        let expanded = url
            .replace("{w}", &width.to_string())
            .replace("{h}", &height.to_string())
            .replace("{f}", &ext);
        if has_format_placeholder {
            return Ok(expanded);
        }
        return Ok(replace_final_image_ext(&expanded, &ext));
    }
    let (base, suffix) = split_url_suffix(url);
    if let Some((slash, tail)) = lookup_artwork_dim(base) {
        let resized = format!("{}/{}x{}{tail}{suffix}", &base[..slash], width, height);
        return Ok(replace_final_image_ext(&resized, &ext));
    }
    Ok(url.to_owned())
}

fn response_header<'a>(response: &'a HttpResponse, name: &str) -> &'a str {
    response
        .headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
        .unwrap_or("")
}

fn fetch_concrete_artwork<H: HttpGet>(http: &H, concrete: &str) -> Option<Artwork> {
    let mut headers = BTreeMap::new();
    headers.insert("Accept".to_owned(), "image/*".to_owned());
    let response = http.get(concrete, &headers, None).ok()?;
    if response.status != 200 || response.body.is_empty() {
        return None;
    }
    let mime = response_header(&response, "content-type").to_owned();
    let image_type = reprise_crypto::mp4::detect_image_type(&response.body, &mime)?;
    let normalized = if image_type == 14 {
        "image/png"
    } else {
        "image/jpeg"
    };
    Some((response.body, normalized.to_owned()))
}

fn fallback_artwork_url(artwork_url: &str, options: &ArtworkOptions) -> Result<String> {
    let fallback_size = match options.size {
        ArtworkSize::Pixels(value) => value,
        ArtworkSize::Max => DEFAULT_ARTWORK_SIZE,
    };
    let fallback = ArtworkOptions {
        size: ArtworkSize::Pixels(fallback_size),
        variant: String::new(),
        ..options.clone()
    };
    format_artwork_url(artwork_url, &fallback)
}

fn fetch_artwork_variant<H: HttpGet>(
    http: &H,
    artwork_url: &str,
    options: &ArtworkOptions,
) -> Result<Option<Artwork>> {
    let concrete = format_artwork_url(artwork_url, options)?;
    if concrete.is_empty() {
        return Ok(None);
    }
    if let Some(fetched) = fetch_concrete_artwork(http, &concrete) {
        return Ok(Some(fetched));
    }
    let fallback = fallback_artwork_url(artwork_url, options)?;
    if !fallback.is_empty() && fallback != concrete {
        return Ok(fetch_concrete_artwork(http, &fallback));
    }
    Ok(None)
}

/// Download cover artwork bytes and MIME type; returns `None` on invalid/failed response.
pub fn fetch_artwork<H: HttpGet>(
    http: &H,
    artwork_url: &str,
    options: &ArtworkOptions,
) -> Result<Option<Artwork>> {
    fetch_artwork_variant(http, artwork_url, options)
}

struct Pending {
    done: Mutex<bool>,
    condvar: Condvar,
}

impl Pending {
    fn new() -> Self {
        Self {
            done: Mutex::new(false),
            condvar: Condvar::new(),
        }
    }

    fn wait(&self) {
        let mut done = self.done.lock().unwrap();
        while !*done {
            done = self.condvar.wait(done).unwrap();
        }
    }

    fn finish(&self) {
        let mut done = self.done.lock().unwrap();
        *done = true;
        self.condvar.notify_all();
    }
}

struct CacheState {
    entries: Vec<(String, Option<Artwork>)>,
    pending: BTreeMap<String, Arc<Pending>>,
    hits: u64,
    misses: u64,
}

/// Counters reported by [`CoverCache::stats`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoverCacheStats {
    pub hits: u64,
    pub misses: u64,
    pub entries: usize,
}

/// Thread-safe in-process cache that de-duplicates cover artwork downloads.
pub struct CoverCache {
    state: Mutex<CacheState>,
    max_entries: usize,
}

impl CoverCache {
    pub fn new(max_entries: usize) -> Self {
        Self {
            state: Mutex::new(CacheState {
                entries: Vec::new(),
                pending: BTreeMap::new(),
                hits: 0,
                misses: 0,
            }),
            max_entries: max_entries.max(1),
        }
    }

    pub fn len(&self) -> usize {
        self.state.lock().unwrap().entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Drop every cached entry (in-flight requests are unaffected).
    pub fn clear(&self) {
        self.state.lock().unwrap().entries.clear();
    }

    pub fn stats(&self) -> CoverCacheStats {
        let state = self.state.lock().unwrap();
        CoverCacheStats {
            hits: state.hits,
            misses: state.misses,
            entries: state.entries.len(),
        }
    }

    fn store(state: &mut CacheState, key: String, value: Option<Artwork>, max_entries: usize) {
        if let Some(index) = state.entries.iter().position(|(entry, _)| *entry == key) {
            state.entries.remove(index);
        }
        state.entries.push((key, value));
        while state.entries.len() > max_entries {
            state.entries.remove(0);
        }
    }

    /// Return artwork bytes for `artwork_url`, fetching at most once.
    pub fn get<H: HttpGet>(
        &self,
        http: &H,
        artwork_url: &str,
        options: &ArtworkOptions,
    ) -> Result<Option<Artwork>> {
        let ext = validate_artwork_format(&options.artwork_format)?;
        let url_key = format_artwork_url(artwork_url, options)?;
        if url_key.is_empty() {
            return Ok(None);
        }
        let key = if options.variant.trim().to_lowercase() == "original" {
            format!("{url_key}|{ext}")
        } else {
            url_key
        };
        loop {
            let mut wait_on: Option<Arc<Pending>> = None;
            {
                let mut state = self.state.lock().unwrap();
                if let Some(index) = state.entries.iter().position(|(entry, _)| *entry == key) {
                    let entry = state.entries.remove(index);
                    let value = entry.1.clone();
                    state.entries.push(entry);
                    state.hits += 1;
                    return Ok(value);
                }
                if let Some(pending) = state.pending.get(&key) {
                    wait_on = Some(pending.clone());
                } else {
                    state.pending.insert(key.clone(), Arc::new(Pending::new()));
                }
            }
            if let Some(pending) = wait_on {
                pending.wait();
                continue;
            }
            let fetched = match fetch_artwork_variant(http, artwork_url, options) {
                Ok(value) => value,
                Err(error) => {
                    let mut state = self.state.lock().unwrap();
                    if let Some(pending) = state.pending.remove(&key) {
                        pending.finish();
                    }
                    return Err(error);
                }
            };
            let mut state = self.state.lock().unwrap();
            if let Some(pending) = state.pending.remove(&key) {
                if fetched.is_none() {
                    state.misses += 1;
                }
                Self::store(&mut state, key, fetched.clone(), self.max_entries);
                pending.finish();
            }
            return Ok(fetched);
        }
    }
}

impl Default for CoverCache {
    fn default() -> Self {
        Self::new(64)
    }
}

/// Shared process-wide cover cache (mirrors hiro's module-level `COVER_CACHE`).
pub fn cover_cache() -> &'static CoverCache {
    static CACHE: OnceLock<CoverCache> = OnceLock::new();
    CACHE.get_or_init(CoverCache::default)
}

/// Fetch artwork through a shared [`CoverCache`] (one request per album cover).
pub fn fetch_artwork_cached<H: HttpGet>(
    cache: &CoverCache,
    http: &H,
    artwork_url: &str,
    options: &ArtworkOptions,
) -> Result<Option<Artwork>> {
    cache.get(http, artwork_url, options)
}
