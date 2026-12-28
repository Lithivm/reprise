//! Store media link parsing, template validation, and safe output filename helpers.
//!
//! Port of hiro/urls.py (AGPL-3.0, reimplemented).

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use reprise_crypto::m3u8::{
    is_audio_group_quality, validate_audio_group_name, Variant, QUALITIES,
};
use serde_json::Value;

use crate::classic::{describe_classic_asset, ClassicAsset};
use crate::error::{Error, Result};

pub const STORE_HOST: &str = "music.apple.com";
pub const SUPPORTED_KINDS: [&str; 6] = [
    "album",
    "song",
    "playlist",
    "artist",
    "music-video",
    "station",
];
pub const SUPPORTED_QUALITIES: [&str; 9] = QUALITIES;
pub const DEFAULT_NAME_TEMPLATE: &str = "{disc}-{track:02d} {title}";
pub const DEFAULT_PLAYLIST_NAME_TEMPLATE: &str = "{playlist_index:02d}. {artist} - {title}";
/// 默认专辑目录：`<输出目录>/<专辑名>/`（单曲不建子目录，直接平铺）。
pub const DEFAULT_DIR_TEMPLATE: &str = "{album}";
pub const DEFAULT_PLAYLIST_DIR_TEMPLATE: &str = "playlists/{playlist}";
pub const DEFAULT_DISC_DIR_TEMPLATE: &str = "";
pub const DEFAULT_EXPLICIT_TAG: &str = "[E]";
pub const DEFAULT_CLEAN_TAG: &str = "[C]";
pub const DEFAULT_APPLE_MASTER_TAG: &str = "[M]";

const NAME_TEMPLATE_FIELDS: [&str; 27] = [
    "title",
    "artist",
    "album",
    "album_artist",
    "track",
    "track_total",
    "disc",
    "disc_total",
    "year",
    "release_date",
    "id",
    "adam_id",
    "album_id",
    "artist_id",
    "genre",
    "label",
    "record_label",
    "publisher",
    "copyright",
    "upc",
    "isrc",
    "playlist_index",
    "playlist",
    "playlist_artist",
    "codec",
    "quality",
    "tag",
];

const DIR_TEMPLATE_FIELDS: [&str; 26] = [
    "title",
    "artist",
    "album",
    "album_artist",
    "track",
    "track_total",
    "disc",
    "disc_total",
    "year",
    "release_date",
    "id",
    "adam_id",
    "album_id",
    "artist_id",
    "genre",
    "label",
    "record_label",
    "publisher",
    "copyright",
    "upc",
    "isrc",
    "playlist",
    "playlist_artist",
    "codec",
    "quality",
    "tag",
];

const STREAM_TEMPLATE_FIELDS: [&str; 2] = ["codec", "quality"];
const DEFERRED_TEMPLATE_FIELDS: [&str; 3] = ["codec", "quality", "tag"];
const DISC_DIR_TEMPLATE_FIELDS: [&str; 2] = ["disc", "disc_total"];

pub const SUPPORTED_VIDEO_QUALITIES: [&str; 7] =
    ["best", "1080p", "720p", "480p", "sd", "hdmv", "sdmv"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreLink {
    pub kind: String,
    pub resource_id: String,
    pub storefront: Option<String>,
    pub url: String,
    pub track_id: Option<String>,
}

impl StoreLink {
    pub fn to_json(&self) -> Value {
        serde_json::json!({
            "kind": self.kind,
            "id": self.resource_id,
            "storefront": self.storefront,
            "track_id": self.track_id,
            "url": self.url,
        })
    }
}

fn is_isrc_char(byte: u8, index: usize) -> bool {
    if index < 2 {
        byte.is_ascii_uppercase()
    } else if index < 5 {
        byte.is_ascii_uppercase() || byte.is_ascii_digit()
    } else {
        byte.is_ascii_digit()
    }
}

fn valid_isrc(code: &str) -> bool {
    let bytes = code.as_bytes();
    bytes.len() == 12 && bytes.iter().enumerate().all(|(i, b)| is_isrc_char(*b, i))
}

fn parse_authority_host(authority: &str) -> String {
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let host = if host_port.starts_with('[') {
        host_port.split(']').next().unwrap_or(host_port).trim_start_matches('[')
    } else {
        host_port.split(':').next().unwrap_or(host_port)
    };
    host.to_lowercase()
}

/// Parse a store media URL into a `StoreLink`.
pub fn parse_link(url: &str) -> Result<StoreLink> {
    if url.is_empty() {
        return Err(Error::new("empty link"));
    }
    let raw_input = url.trim();
    if raw_input.to_lowercase().starts_with("isrc:") {
        let code = raw_input[5..].trim().to_uppercase();
        if !valid_isrc(&code) {
            return Err(Error::new(format!("invalid ISRC code (isrc={code})")));
        }
        return Ok(StoreLink {
            kind: "isrc".to_owned(),
            resource_id: code,
            storefront: None,
            url: raw_input.to_owned(),
            track_id: None,
        });
    }
    let trimmed = raw_input;
    let scheme_end = trimmed.find("://").ok_or_else(|| Error::new("link must be http(s)"))?;
    let scheme = &trimmed[..scheme_end];
    if scheme != "http" && scheme != "https" {
        return Err(Error::new(format!("link must be http(s) (scheme={scheme})")));
    }
    let rest = &trimmed[scheme_end + 3..];
    let mut authority_end = rest.len();
    for sep in ['/', '?', '#'] {
        if let Some(index) = rest.find(sep) {
            if index < authority_end {
                authority_end = index;
            }
        }
    }
    let authority = &rest[..authority_end];
    let host = parse_authority_host(authority);
    if !(host == STORE_HOST || host.ends_with(&format!(".{STORE_HOST}"))) {
        return Err(Error::new(format!("unsupported host (host={host})")));
    }
    let after_auth = &rest[authority_end..];
    let before_fragment = after_auth.split('#').next().unwrap_or(after_auth);
    let (path, query) = match before_fragment.find('?') {
        Some(index) => (&before_fragment[..index], &before_fragment[index + 1..]),
        None => (before_fragment, ""),
    };
    let segments: Vec<&str> = path.trim_matches('/').split('/').filter(|part| !part.is_empty()).collect();
    // 标题 slug 是 kind 与 resource_id 之间的可选段（hiro PATH_RE 的 `(?:[^/]+/)?`
    // 允许任意非 / 字符，如百分号编码的中文专辑名）；其余段仍严格校验。
    let (storefront, kind, resource_id, title_index) = match segments.len() {
        4 => (Some(segments[0]), segments[1], segments[3], Some(2)),
        3 => {
            if SUPPORTED_KINDS.contains(&segments[0]) {
                (None, segments[0], segments[2], Some(1))
            } else {
                (Some(segments[0]), segments[1], segments[2], None)
            }
        }
        _ => return Err(Error::new(format!("unrecognised store path (path={path})"))),
    };
    let valid_segment = segments.iter().enumerate().all(|(index, part)| {
        if Some(index) == title_index {
            return !part.is_empty();
        }
        !part.is_empty()
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    });
    if !valid_segment {
        return Err(Error::new(format!("unrecognised store path (path={path})")));
    }
    if !kind.bytes().all(|b| b.is_ascii_lowercase() || b == b'-') || kind != kind.to_lowercase() {
        return Err(Error::new(format!("unrecognised store path (path={path})")));
    }
    if !SUPPORTED_KINDS.contains(&kind) {
        return Err(Error::new(format!("unsupported resource kind (kind={kind})")));
    }
    let storefront_ok = storefront.map_or(true, |sf| {
        (2..=10).contains(&sf.len()) && sf.bytes().all(|b| b.is_ascii_alphabetic() || b == b'-')
    });
    if !storefront_ok {
        return Err(Error::new(format!("unrecognised store path (path={path})")));
    }
    let mut resource = resource_id.to_owned();
    match kind {
        "playlist" => {
            if !resource.starts_with("pl.") {
                resource = format!("pl.{resource}");
            }
        }
        "station" => {
            if resource.bytes().all(|b| b.is_ascii_digit()) {
                resource = format!("ra.{resource}");
            } else if !(resource.starts_with("ra.") && resource.len() > 3) {
                return Err(Error::new(format!(
                    "station id must be ra.<id> or numeric (id={resource})"
                )));
            }
        }
        _ => {
            if resource.is_empty() || !resource.bytes().all(|b| b.is_ascii_digit()) {
                return Err(Error::new(format!("resource id must be numeric (id={resource})")));
            }
        }
    }
    let track_id = query.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        (key == "i").then_some(value.to_owned())
    });
    if let Some(track) = &track_id {
        if track.is_empty() || !track.bytes().all(|b| b.is_ascii_digit()) {
            return Err(Error::new(format!("track id must be numeric (track_id={track})")));
        }
    }
    Ok(StoreLink {
        kind: kind.to_owned(),
        resource_id: resource,
        storefront: storefront.map(str::to_lowercase),
        url: trimmed.to_owned(),
        track_id,
    })
}

/// Parse a 1-based track selector like `1,3,5-7` into a set of indices.
pub fn parse_track_selection(spec: &str) -> Result<HashSet<u64>> {
    if spec.trim().is_empty() {
        return Err(Error::new("empty --tracks specification"));
    }
    let mut selected = HashSet::new();
    for raw_part in spec.split(',') {
        let part = raw_part.trim();
        if part.is_empty() {
            return Err(Error::new(format!("invalid --tracks specification (tracks={spec})")));
        }
        if let Some((left, right)) = part.split_once('-') {
            let (start_text, end_text) = (left.trim(), right.trim());
            if right.contains('-')
                || start_text.is_empty()
                || end_text.is_empty()
                || !start_text.bytes().all(|b| b.is_ascii_digit())
                || !end_text.bytes().all(|b| b.is_ascii_digit())
            {
                return Err(Error::new(format!(
                    "invalid --tracks range (part={part}, tracks={spec})"
                )));
            }
            let start: u64 = start_text.parse().map_err(|_| Error::new("invalid --tracks range"))?;
            let end: u64 = end_text.parse().map_err(|_| Error::new("invalid --tracks range"))?;
            if start == 0 || end < start {
                return Err(Error::new(format!(
                    "invalid --tracks range (part={part}, tracks={spec})"
                )));
            }
            for index in start..=end {
                selected.insert(index);
            }
        } else {
            if !part.bytes().all(|b| b.is_ascii_digit()) {
                return Err(Error::new(format!(
                    "invalid --tracks index (part={part}, tracks={spec})"
                )));
            }
            let index: u64 = part.parse().map_err(|_| Error::new("invalid --tracks index"))?;
            if index == 0 {
                return Err(Error::new(format!(
                    "track indices must be >= 1 (part={part}, tracks={spec})"
                )));
            }
            selected.insert(index);
        }
    }
    Ok(selected)
}

/// Filter an ordered sequence of tracks by a 1-based selector string.
pub fn select_tracks<T: Clone>(items: &[T], spec: Option<&str>) -> Result<Vec<T>> {
    let Some(spec) = spec else {
        return Ok(items.to_vec());
    };
    if spec.trim().eq_ignore_ascii_case("all") {
        return Ok(items.to_vec());
    }
    let indices = parse_track_selection(spec)?;
    let selected: Vec<T> = items
        .iter()
        .enumerate()
        .filter(|(index, _)| indices.contains(&((*index + 1) as u64)))
        .map(|(_, item)| item.clone())
        .collect();
    if selected.is_empty() {
        return Err(Error::new(format!(
            "--tracks {spec:?} matched no tracks (available: 1-{})",
            items.len()
        )));
    }
    Ok(selected)
}

/// Read non-empty, non-comment URLs from a batch manifest file.
pub fn read_batch_file(path: impl AsRef<Path>) -> Result<Vec<String>> {
    let target = path.as_ref();
    let metadata = std::fs::metadata(target)
        .map_err(|_| Error::new(format!("batch file not found (path={})", target.display())))?;
    if metadata.is_dir() {
        return Err(Error::new(format!(
            "batch file path is a directory (path={})",
            target.display()
        )));
    }
    let text = std::fs::read_to_string(target)
        .map_err(|error| Error::new(format!("failed to read batch file {}: {error}", target.display())))?;
    let urls: Vec<String> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_owned)
        .collect();
    if urls.is_empty() {
        return Err(Error::new(format!(
            "batch file contains no URLs (path={})",
            target.display()
        )));
    }
    Ok(urls)
}

/// Validate and normalize a `--quality` value (tier alias or audio-* group id).
pub fn validate_quality(quality: &str) -> Result<String> {
    let stripped = quality.trim();
    if stripped.is_empty() {
        return Err(Error::new(format!(
            "invalid --quality {quality:?}; valid choices: {} or an HLS audio group id like 'audio-alac-stereo-192000-24'",
            SUPPORTED_QUALITIES.join(", ")
        )));
    }
    if is_audio_group_quality(stripped) {
        return validate_audio_group_name(stripped).map_err(|error| Error::new(error.to_string()));
    }
    let normalized = stripped.to_lowercase();
    if !SUPPORTED_QUALITIES.contains(&normalized.as_str()) {
        return Err(Error::new(format!(
            "unsupported --quality {quality:?}; valid choices: {} or an HLS audio group id like 'audio-alac-stereo-192000-24'",
            SUPPORTED_QUALITIES.join(", ")
        )));
    }
    Ok(normalized)
}

/// Validate and normalize a `--video-quality` value.
pub fn validate_video_quality(quality: &str) -> Result<String> {
    let trimmed = quality.trim();
    if trimmed.is_empty() {
        return Err(Error::new(format!(
            "invalid --video-quality {quality:?}; valid choices: {}",
            SUPPORTED_VIDEO_QUALITIES.join(", ")
        )));
    }
    let normalized = match trimmed.to_lowercase().as_str() {
        "best" | "highest" | "auto" => "best",
        "1080p" | "1080" | "fhd" => "1080p",
        "720p" | "720" | "hdmv" | "hd" => "720p",
        "480p" | "480" => "480p",
        "sd" | "sdmv" => "sd",
        _ => {
            return Err(Error::new(format!(
                "unsupported --video-quality {quality:?}; valid choices: {}",
                SUPPORTED_VIDEO_QUALITIES.join(", ")
            )));
        }
    };
    Ok(normalized.to_owned())
}

/// Parse a comma/space separated codec fallback chain into a validated sequence.
pub fn validate_quality_priority(spec: &str) -> Result<Vec<String>> {
    let mut result = Vec::new();
    for raw_part in spec.split(|c: char| c == ',' || c.is_whitespace()) {
        let part = raw_part.trim();
        if part.is_empty() {
            continue;
        }
        let quality = validate_quality(part)?;
        if !result.contains(&quality) {
            result.push(quality);
        }
    }
    Ok(result)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Piece {
    Literal(String),
    Field {
        name: String,
        spec: String,
        conv: Option<char>,
    },
}

fn parse_template(template: &str) -> Result<Vec<Piece>> {
    let chars: Vec<char> = template.chars().collect();
    let mut pieces = Vec::new();
    let mut literal = String::new();
    let mut index = 0usize;
    while index < chars.len() {
        let ch = chars[index];
        if ch == '{' {
            if index + 1 < chars.len() && chars[index + 1] == '{' {
                literal.push('{');
                index += 2;
                continue;
            }
            if !literal.is_empty() {
                pieces.push(Piece::Literal(std::mem::take(&mut literal)));
            }
            let Some(close) = chars[index + 1..].iter().position(|c| *c == '}') else {
                return Err(Error::new(format!("invalid template syntax: {template:?}")));
            };
            let close = index + 1 + close;
            let content: String = chars[index + 1..close].iter().collect();
            if content.is_empty() {
                return Err(Error::new(format!("invalid template syntax: {template:?}")));
            }
            let (before_conv, conv) = match content.split_once('!') {
                Some((before, after)) => {
                    let mut conv_chars = after.chars();
                    let conv = conv_chars.next();
                    if conv.is_none() || conv_chars.next().is_some() {
                        return Err(Error::new(format!("invalid template syntax: {template:?}")));
                    }
                    (before.to_owned(), conv)
                }
                None => (content, None),
            };
            let (name, spec) = match before_conv.split_once(':') {
                Some((name, spec)) => (name.to_owned(), spec.to_owned()),
                None => (before_conv, String::new()),
            };
            if name.contains('.') || name.contains('[') {
                return Err(Error::new(format!(
                    "unsupported placeholder {{{name}}} (template={template:?})"
                )));
            }
            pieces.push(Piece::Field { name, spec, conv });
            index = close + 1;
            continue;
        }
        if ch == '}' {
            if index + 1 < chars.len() && chars[index + 1] == '}' {
                literal.push('}');
                index += 2;
                continue;
            }
            return Err(Error::new(format!("invalid template syntax: {template:?}")));
        }
        literal.push(ch);
        index += 1;
    }
    if !literal.is_empty() {
        pieces.push(Piece::Literal(literal));
    }
    Ok(pieces)
}

fn validate_fields(template: &str, allowed: &[&str], option: &str) -> Result<()> {
    let pieces = parse_template(template).map_err(|error| {
        Error::new(format!("invalid {option} syntax: {error} (template={template:?})"))
    })?;
    for piece in pieces {
        if let Piece::Field { name, .. } = piece {
            if name.is_empty() || name.contains('.') || name.contains('[') {
                return Err(Error::new(format!(
                    "unsupported placeholder {{{name}}} in {option}; allowed fields: {}",
                    allowed_sorted(allowed).join(", ")
                )));
            }
            if !allowed.contains(&name.as_str()) {
                return Err(Error::new(format!(
                    "unknown placeholder {{{name}}} in {option}; allowed fields: {}",
                    allowed_sorted(allowed).join(", ")
                )));
            }
        }
    }
    Ok(())
}

fn allowed_sorted<'a>(fields: &'a [&'a str]) -> Vec<&'a str> {
    let mut sorted = fields.to_vec();
    sorted.sort_unstable();
    sorted
}

/// Validate a filename template string and its placeholder fields.
pub fn validate_name_template(template: &str) -> Result<String> {
    if template.trim().is_empty() {
        return Err(Error::new("empty --name-template"));
    }
    if template.contains('/') || template.contains('\\') || template.contains("..") {
        return Err(Error::new(
            "--name-template must be a filename pattern without path separators or \"..\"",
        ));
    }
    validate_fields(template, &NAME_TEMPLATE_FIELDS, "--name-template")?;
    Ok(template.to_owned())
}

/// Validate a directory template (relative path pattern) and its placeholders.
pub fn validate_dir_template(template: &str) -> Result<String> {
    if template.trim().is_empty() {
        return Err(Error::new("empty --dir-template"));
    }
    if template.contains('\\') {
        return Err(Error::new(
            "--dir-template must use \"/\" separators, not backslashes",
        ));
    }
    if template.starts_with('/') {
        return Err(Error::new("--dir-template must be a relative path"));
    }
    if template
        .split('/')
        .any(|segment| segment.trim() == "." || segment.trim() == "..")
    {
        return Err(Error::new(
            "--dir-template must not contain \".\" or \"..\" path segments",
        ));
    }
    validate_fields(template, &DIR_TEMPLATE_FIELDS, "--dir-template")?;
    Ok(template.to_owned())
}

/// Validate an optional single-segment multi-disc folder template (e.g. `CD{disc}`).
pub fn validate_disc_dir_template(template: &str) -> Result<String> {
    let cleaned = template.trim();
    if cleaned.is_empty() {
        return Ok(String::new());
    }
    if cleaned.contains('/') || cleaned.contains('\\') || cleaned.contains("..") {
        return Err(Error::new(
            "--disc-dir-template must be a single folder name without path separators or \"..\"",
        ));
    }
    let pieces = parse_template(cleaned).map_err(|error| {
        Error::new(format!(
            "invalid --disc-dir-template syntax: {error} (template={template:?})"
        ))
    })?;
    let mut has_disc = false;
    for piece in &pieces {
        if let Piece::Field { name, .. } = piece {
            if name.is_empty() || name.contains('.') || name.contains('[') {
                return Err(Error::new(format!(
                    "unsupported placeholder {{{name}}} in --disc-dir-template; allowed fields: {}",
                    DISC_DIR_TEMPLATE_FIELDS.join(", ")
                )));
            }
            if !DISC_DIR_TEMPLATE_FIELDS.contains(&name.as_str()) {
                return Err(Error::new(format!(
                    "unknown placeholder {{{name}}} in --disc-dir-template; allowed fields: {}",
                    DISC_DIR_TEMPLATE_FIELDS.join(", ")
                )));
            }
            if name == "disc" {
                has_disc = true;
            }
        }
    }
    if !has_disc {
        return Err(Error::new(
            "--disc-dir-template must include the {disc} placeholder (e.g. \"CD{disc}\" or \"Disc {disc}\")",
        ));
    }
    Ok(cleaned.to_owned())
}

/// Sanitize a filename stem for safe cross-platform (Windows/POSIX) use.
pub fn sanitize_filename(value: &str, max_length: usize) -> String {
    let mut cleaned = String::with_capacity(value.len());
    for ch in value.chars() {
        if matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || (ch as u32) < 0x20 {
            cleaned.push('_');
        } else {
            cleaned.push(ch);
        }
    }
    let mut collapsed = String::with_capacity(cleaned.len());
    let mut in_space = false;
    for ch in cleaned.chars() {
        if ch.is_whitespace() {
            if !in_space {
                collapsed.push(' ');
                in_space = true;
            }
        } else {
            collapsed.push(ch);
            in_space = false;
        }
    }
    let trimmed = collapsed.trim().trim_end_matches(|c| c == '.' || c == ' ');
    let limited = if trimmed.chars().count() > max_length {
        trimmed
            .chars()
            .take(max_length)
            .collect::<String>()
            .trim_end_matches(|c| c == '.' || c == ' ')
            .to_owned()
    } else {
        trimmed.to_owned()
    };
    let upper = limited.to_uppercase();
    let reserved = matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (upper.len() == 4
            && (upper.starts_with("COM") || upper.starts_with("LPT"))
            && upper.as_bytes()[3].is_ascii_digit()
            && upper.as_bytes()[3] != b'0');
    if reserved {
        format!("{limited}_")
    } else {
        limited
    }
}

/// Return true when a directory or filename template references `{codec}` or `{quality}`.
pub fn template_uses_stream_fields(template: Option<&str>) -> bool {
    let Some(template) = template.filter(|t| !t.is_empty()) else {
        return false;
    };
    parse_template(template)
        .map(|pieces| {
            pieces.iter().any(|piece| {
                matches!(piece, Piece::Field { name, .. } if STREAM_TEMPLATE_FIELDS.contains(&name.as_str()))
            })
        })
        .unwrap_or(false)
}

/// Return true when a template references fields that dispatch/stream resolution can populate.
pub fn template_uses_deferred_fields(template: Option<&str>) -> bool {
    let Some(template) = template.filter(|t| !t.is_empty()) else {
        return false;
    };
    parse_template(template)
        .map(|pieces| {
            pieces.iter().any(|piece| {
                matches!(piece, Piece::Field { name, .. } if DEFERRED_TEMPLATE_FIELDS.contains(&name.as_str()))
            })
        })
        .unwrap_or(false)
}

/// Validate an optional template badge label such as `[E]`, `[C]`, or `[M]`.
pub fn validate_template_tag(value: &str, option: &str) -> Result<String> {
    let cleaned = value.trim();
    if cleaned.is_empty() {
        return Ok(String::new());
    }
    if cleaned.contains('/')
        || cleaned.contains('\\')
        || cleaned.chars().any(|ch| (ch as u32) < 32)
    {
        return Err(Error::new(format!(
            "{option} must not contain path separators or control characters"
        )));
    }
    if cleaned == "." || cleaned == ".." {
        return Err(Error::new(format!("{option} must not be \".\" or \"..\"")));
    }
    Ok(cleaned.to_owned())
}

/// Build the `{tag}` string from Apple Digital Master and Explicit/Clean metadata.
pub fn format_content_tag(
    content_rating: &str,
    is_apple_digital_master: bool,
    explicit_tag: &str,
    clean_tag: &str,
    apple_master_tag: &str,
) -> Result<String> {
    let master_label = validate_template_tag(apple_master_tag, "apple_master_tag")?;
    let explicit_label = validate_template_tag(explicit_tag, "explicit_tag")?;
    let clean_label = validate_template_tag(clean_tag, "clean_tag")?;
    let mut parts = Vec::new();
    if is_apple_digital_master && !master_label.is_empty() {
        parts.push(master_label);
    }
    let rating = content_rating.trim().to_lowercase();
    if matches!(rating.as_str(), "explicit" | "1") && !explicit_label.is_empty() {
        parts.push(explicit_label);
    } else if matches!(rating.as_str(), "clean" | "cleaned" | "2") && !clean_label.is_empty() {
        parts.push(clean_label);
    }
    Ok(parts.join(" "))
}

pub struct TagOptions<'a> {
    pub explicit_tag: &'a str,
    pub clean_tag: &'a str,
    pub apple_master_tag: &'a str,
}

impl Default for TagOptions<'static> {
    fn default() -> Self {
        Self {
            explicit_tag: DEFAULT_EXPLICIT_TAG,
            clean_tag: DEFAULT_CLEAN_TAG,
            apple_master_tag: DEFAULT_APPLE_MASTER_TAG,
        }
    }
}

#[derive(Debug, Clone)]
enum TemplateValue {
    Int(i64),
    Str(String),
    None,
}

impl TemplateValue {
    fn as_str(&self) -> String {
        match self {
            TemplateValue::Int(value) => value.to_string(),
            TemplateValue::Str(value) => value.clone(),
            TemplateValue::None => String::new(),
        }
    }

    fn is_empty(&self) -> bool {
        match self {
            TemplateValue::Str(value) => value.trim().is_empty(),
            TemplateValue::None => true,
            TemplateValue::Int(_) => false,
        }
    }
}

fn json_get<'a>(value: &'a Value, name: &str) -> Option<&'a Value> {
    value.as_object().and_then(|object| object.get(name))
}

fn json_string(value: Option<&Value>) -> Option<String> {
    match value {
        Some(Value::String(text)) => Some(text.clone()),
        Some(Value::Number(number)) => Some(number.to_string()),
        Some(Value::Bool(flag)) => Some(flag.to_string()),
        _ => None,
    }
}

fn json_truthy(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Bool(flag)) => *flag,
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Number(number)) => number.as_f64().map(|n| n != 0.0).unwrap_or(false),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(map)) => !map.is_empty(),
        _ => false,
    }
}

fn json_template_value(value: Option<&Value>) -> TemplateValue {
    match value {
        Some(Value::Number(number)) => {
            if let Some(int) = number.as_i64() {
                TemplateValue::Int(int)
            } else if let Some(uint) = number.as_u64() {
                TemplateValue::Str(uint.to_string())
            } else {
                TemplateValue::Str(number.to_string())
            }
        }
        Some(Value::String(text)) => TemplateValue::Str(text.clone()),
        Some(Value::Bool(flag)) => TemplateValue::Str(flag.to_string()),
        Some(Value::Null) | None => TemplateValue::None,
        Some(other) => TemplateValue::Str(other.to_string()),
    }
}

fn resolve_track_tag(
    track: &Value,
    use_album: bool,
    tag: Option<&str>,
    options: &TagOptions,
) -> Result<String> {
    if let Some(tag) = tag {
        return Ok(tag.trim().to_owned());
    }
    if let Some(direct) = json_get(track, "tag").and_then(Value::as_str) {
        if !direct.trim().is_empty() {
            return Ok(direct.trim().to_owned());
        }
    }
    let (raw_rating, raw_master) = if use_album {
        let rating = json_get(track, "album_content_rating")
            .filter(|value| !value.is_null())
            .or_else(|| json_get(track, "content_rating"));
        let master = json_get(track, "album_is_apple_digital_master")
            .filter(|value| !value.is_null())
            .or_else(|| json_get(track, "is_apple_digital_master"));
        (json_string(rating).unwrap_or_default(), json_truthy(master))
    } else {
        (
            json_string(json_get(track, "content_rating")).unwrap_or_default(),
            json_truthy(json_get(track, "is_apple_digital_master")),
        )
    };
    format_content_tag(
        &raw_rating,
        raw_master,
        options.explicit_tag,
        options.clean_tag,
        options.apple_master_tag,
    )
}

struct ExtractOptions<'a> {
    playlist_index: Option<i64>,
    playlist_name: Option<&'a str>,
    playlist_artist: Option<&'a str>,
    codec: Option<&'a str>,
    quality: Option<&'a str>,
    tag: Option<&'a str>,
    use_album_tag: bool,
    tags: TagOptions<'a>,
}

impl Default for ExtractOptions<'_> {
    fn default() -> Self {
        Self {
            playlist_index: None,
            playlist_name: None,
            playlist_artist: None,
            codec: None,
            quality: None,
            tag: None,
            use_album_tag: false,
            tags: TagOptions::default(),
        }
    }
}

fn extract_template_values(track: &Value, options: &ExtractOptions) -> Result<BTreeMap<String, TemplateValue>> {
    let get = |name: &str| -> Option<&Value> { json_get(track, name) };
    let title = json_string(get("title")).unwrap_or_default().trim().to_owned();
    let artist = json_string(get("artist")).unwrap_or_default().trim().to_owned();
    let album = json_string(get("album")).unwrap_or_default().trim().to_owned();
    let album_artist = json_string(get("album_artist"))
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| artist.clone());
    let genre = json_string(get("genre")).unwrap_or_default().trim().to_owned();
    let release_date = json_string(get("album_release_date"))
        .filter(|text| !text.trim().is_empty())
        .or_else(|| json_string(get("release_date")))
        .unwrap_or_default()
        .trim()
        .to_owned();
    let mut raw_year = json_string(get("year")).unwrap_or_default().trim().to_owned();
    if raw_year.is_empty() && release_date.len() >= 4 && release_date[..4].bytes().all(|b| b.is_ascii_digit()) {
        raw_year = release_date[..4].to_owned();
    }
    let label = json_string(get("record_label"))
        .filter(|text| !text.trim().is_empty())
        .or_else(|| json_string(get("publisher")).filter(|text| !text.trim().is_empty()))
        .or_else(|| json_string(get("label")).filter(|text| !text.trim().is_empty()))
        .unwrap_or_default()
        .trim()
        .to_owned();
    let map = |name: &str| json_string(get(name)).unwrap_or_default().trim().to_owned();
    let playlist = options
        .playlist_name
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
        .or_else(|| {
            json_string(get("playlist"))
                .filter(|text| !text.trim().is_empty())
                .or_else(|| json_string(get("playlistName")))
        })
        .unwrap_or_default()
        .trim()
        .to_owned();
    let playlist_artist = options
        .playlist_artist
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
        .or_else(|| {
            json_string(get("playlist_artist"))
                .filter(|text| !text.trim().is_empty())
                .or_else(|| json_string(get("playlistCuratorName")))
        })
        .unwrap_or_default()
        .trim()
        .to_owned();
    let adam_id = json_string(get("adam_id"))
        .filter(|text| !text.trim().is_empty())
        .or_else(|| json_string(get("id")))
        .unwrap_or_default()
        .trim()
        .to_owned();
    let tag_val = resolve_track_tag(track, options.use_album_tag, options.tag, &options.tags)?;
    let mut values = BTreeMap::new();
    let mut insert = |name: &str, value: TemplateValue| {
        values.insert(name.to_owned(), value);
    };
    insert("title", TemplateValue::Str(title));
    insert("artist", TemplateValue::Str(artist));
    insert("album", TemplateValue::Str(album));
    insert("album_artist", TemplateValue::Str(album_artist));
    insert("track", json_template_value(get("track_number")));
    insert("track_total", json_template_value(get("track_total")));
    insert("disc", json_template_value(get("disc_number")));
    insert("disc_total", json_template_value(get("disc_total")));
    insert("year", TemplateValue::Str(raw_year));
    insert("release_date", TemplateValue::Str(release_date));
    insert("id", TemplateValue::Str(adam_id.clone()));
    insert("adam_id", TemplateValue::Str(adam_id));
    insert("album_id", TemplateValue::Str(map("album_id")));
    insert("artist_id", TemplateValue::Str(map("artist_id")));
    insert("genre", TemplateValue::Str(genre));
    insert("label", TemplateValue::Str(label.clone()));
    insert("record_label", TemplateValue::Str(label.clone()));
    insert("publisher", TemplateValue::Str(label));
    insert("copyright", TemplateValue::Str(map("copyright")));
    insert("upc", TemplateValue::Str(map("upc")));
    insert("isrc", TemplateValue::Str(map("isrc")));
    insert("playlist", TemplateValue::Str(playlist));
    insert("playlist_artist", TemplateValue::Str(playlist_artist));
    insert(
        "playlist_index",
        options
            .playlist_index
            .map(TemplateValue::Int)
            .unwrap_or_else(|| json_template_value(get("playlist_index"))),
    );
    let codec = options
        .codec
        .map(str::to_owned)
        .or_else(|| json_string(get("codec")))
        .unwrap_or_default()
        .trim()
        .to_owned();
    let quality = options
        .quality
        .map(str::to_owned)
        .or_else(|| json_string(get("quality")))
        .unwrap_or_default()
        .trim()
        .to_owned();
    insert("codec", TemplateValue::Str(codec));
    insert("quality", TemplateValue::Str(quality));
    insert("tag", TemplateValue::Str(tag_val));
    Ok(values)
}

fn format_int_spec(value: i64, spec: &str) -> Result<String> {
    let spec = spec.trim();
    if spec.is_empty() {
        return Ok(value.to_string());
    }
    let mut chars = spec.chars().peekable();
    let mut fill = ' ';
    let mut align: Option<char> = None;
    if let Some(first) = chars.peek().copied() {
        if matches!(first, '<' | '>' | '^' | '=') {
            align = Some(first);
            chars.next();
        } else if chars.clone().nth(1).map(|c| matches!(c, '<' | '>' | '^' | '=')).unwrap_or(false) {
            fill = first;
            chars.next();
            align = chars.next();
        }
    }
    let mut sign = "";
    if let Some('+') = chars.peek().copied() {
        sign = "+";
        chars.next();
    } else if let Some('-') = chars.peek().copied() {
        sign = "-";
        chars.next();
    }
    let mut zero_pad = false;
    if let Some('0') = chars.peek().copied() {
        zero_pad = true;
        chars.next();
    }
    let mut width = String::new();
    while let Some(ch) = chars.peek().copied() {
        if ch.is_ascii_digit() {
            width.push(ch);
            chars.next();
        } else {
            break;
        }
    }
    let mut precision: Option<usize> = None;
    if let Some('.') = chars.peek().copied() {
        chars.next();
        let mut digits = String::new();
        while let Some(ch) = chars.peek().copied() {
            if ch.is_ascii_digit() {
                digits.push(ch);
                chars.next();
            } else {
                break;
            }
        }
        precision = digits.parse().ok();
    }
    let type_char = chars.next();
    if chars.next().is_some() {
        return Err(Error::new(format!("invalid format specifier {spec:?}")));
    }
    let _ = precision;
    let magnitude = if value < 0 { -(value as i128) } else { value as i128 };
    let body = match type_char {
        None | Some('d') => magnitude.to_string(),
        Some('x') => format!("{magnitude:x}"),
        Some('X') => format!("{magnitude:X}"),
        Some('o') => format!("{magnitude:o}"),
        Some('b') => format!("{magnitude:b}"),
        Some(other) => {
            return Err(Error::new(format!(
                "invalid format specifier {spec:?}: unsupported type {other}"
            )))
        }
    };
    let sign_text = if value < 0 { "-" } else { sign };
    let width: usize = width.parse().unwrap_or(0);
    let full_len = sign_text.len() + body.len();
    if width <= full_len {
        return Ok(format!("{sign_text}{body}"));
    }
    let pad = width - full_len;
    if zero_pad && align.is_none() {
        return Ok(format!("{sign_text}{}{body}", "0".repeat(pad)));
    }
    let align = align.unwrap_or('>');
    match align {
        '<' => Ok(format!("{sign_text}{body}{}", fill.to_string().repeat(pad))),
        '^' => {
            let left = pad / 2;
            let right = pad - left;
            Ok(format!(
                "{}{sign_text}{body}{}",
                fill.to_string().repeat(left),
                fill.to_string().repeat(right)
            ))
        }
        _ => Ok(format!("{}{sign_text}{body}", fill.to_string().repeat(pad))),
    }
}

fn format_string_spec(value: &str, spec: &str) -> Result<String> {
    let spec = spec.trim();
    if spec.is_empty() {
        return Ok(value.to_owned());
    }
    let mut precision: Option<usize> = None;
    let mut width_text = String::new();
    let mut chars = spec.chars().peekable();
    while let Some(ch) = chars.peek().copied() {
        if ch == '.' {
            chars.next();
            let mut digits = String::new();
            while let Some(d) = chars.peek().copied() {
                if d.is_ascii_digit() {
                    digits.push(d);
                    chars.next();
                } else {
                    break;
                }
            }
            precision = digits.parse().ok();
        } else if ch == 's' {
            chars.next();
        } else if ch.is_ascii_digit() {
            width_text.push(ch);
            chars.next();
        } else {
            return Err(Error::new(format!("invalid format specifier {spec:?}")));
        }
    }
    let mut out = value.to_owned();
    if let Some(limit) = precision {
        out = out.chars().take(limit).collect();
    }
    let width: usize = width_text.parse().unwrap_or(0);
    let len = out.chars().count();
    if width > len {
        out.push_str(&" ".repeat(width - len));
    }
    Ok(out)
}

fn format_template_value(value: &TemplateValue, spec: &str, contains_numeric_type: bool) -> Result<String> {
    let value = match value {
        TemplateValue::None => {
            if contains_numeric_type {
                TemplateValue::Int(0)
            } else {
                TemplateValue::Str(String::new())
            }
        }
        other => other.clone(),
    };
    match value {
        TemplateValue::Int(number) => format_int_spec(number, spec),
        TemplateValue::Str(text) => format_string_spec(&text, spec),
        TemplateValue::None => Ok(String::new()),
    }
}

fn render_template(
    template: &str,
    values: &BTreeMap<String, TemplateValue>,
    directory: bool,
    option: &str,
) -> Result<String> {
    let pieces = parse_template(template).map_err(|error| {
        Error::new(format!(
            "invalid format specifier in {option}: {error} (template={template:?})"
        ))
    })?;
    let mut out = String::new();
    let mut trim_next = false;
    for piece in pieces {
        match piece {
            Piece::Literal(mut literal) => {
                if trim_next {
                    literal = trim_leading_dash(literal);
                    trim_next = false;
                }
                out.push_str(&literal);
            }
            Piece::Field { name, spec, conv } => {
                let raw = values.get(&name).cloned().unwrap_or(TemplateValue::None);
                let converted = match conv {
                    Some('s') => TemplateValue::Str(raw.as_str()),
                    Some('r') => match &raw {
                        TemplateValue::Str(text) => TemplateValue::Str(format!("{text:?}")),
                        other => TemplateValue::Str(other.as_str()),
                    },
                    Some('a') => match &raw {
                        TemplateValue::Str(text) => {
                            TemplateValue::Str(text.chars().map(|c| if c.is_ascii() { c.to_string() } else { format!("\\x{:02x}", c as u32) }).collect())
                        }
                        other => TemplateValue::Str(other.as_str()),
                    },
                    Some(other) => {
                        return Err(Error::new(format!(
                            "invalid conversion {other} in template {template:?}"
                        )));
                    }
                    None => raw,
                };
                let contains_numeric_type = spec.chars().any(|ch| matches!(ch, 'd' | 'x' | 'X' | 'o' | 'b'));
                if converted.is_empty() {
                    if (name == "tag" || !directory) && spec.is_empty() && conv.is_none() {
                        // handled below via separator trimming
                    }
                }
                let mut value = format_template_value(&converted, &spec, contains_numeric_type).map_err(|error| {
                    Error::new(format!(
                        "invalid format specifier {{{name}:{spec}}} in {option}: {error}"
                    ))
                })?;
                if directory {
                    value = sanitize_filename(&value, 180);
                }
                let empty = value.trim().is_empty();
                out.push_str(&value);
                if empty && (name == "tag" || !directory) {
                    let (trimmed, removed) = remove_trailing_dash(&out);
                    out = trimmed;
                    trim_next = !removed;
                }
            }
        }
    }
    Ok(out)
}

fn trim_leading_dash(literal: String) -> String {
    let trimmed_start = literal.trim_start();
    if let Some(rest) = trimmed_start.strip_prefix('-') {
        if rest.starts_with(char::is_whitespace) {
            return format!(" {}", rest.trim_start());
        }
        if rest.starts_with('/') || rest.is_empty() {
            return format!(" {rest}");
        }
    }
    literal
}

fn remove_trailing_dash(text: &str) -> (String, bool) {
    let trimmed = text.trim_end();
    if let Some(before) = trimmed.strip_suffix('-') {
        let before_trimmed = before.trim_end();
        if before_trimmed.is_empty() || before_trimmed.ends_with('/') || before != before_trimmed {
            let mut out = before_trimmed.to_owned();
            if !out.is_empty() {
                out.push(' ');
            }
            return (out, true);
        }
    }
    (text.to_owned(), false)
}

/// Render a multi-disc subfolder name when `template` is set and `disc_total > 1`.
pub fn format_disc_dir_name(track: &Value, template: &str) -> Result<String> {
    let tmpl = validate_disc_dir_template(template)?;
    if tmpl.is_empty() {
        return Ok(String::new());
    }
    let as_int = |name: &str| -> i64 {
        match json_get(track, name) {
            Some(Value::Number(number)) => number.as_i64().unwrap_or(0),
            Some(Value::String(text)) => text.trim().parse().unwrap_or(0),
            _ => 0,
        }
    };
    let disc_total = as_int("disc_total");
    let disc_num = as_int("disc_number");
    if disc_total <= 1 || disc_num <= 0 {
        return Ok(String::new());
    }
    let mut values = BTreeMap::new();
    values.insert("disc".to_owned(), TemplateValue::Int(disc_num));
    values.insert("disc_total".to_owned(), TemplateValue::Int(disc_total));
    let rendered = render_template(&tmpl, &values, false, "--disc-dir-template")?;
    Ok(sanitize_filename(&rendered, 180))
}

pub struct DirRenderOptions<'a> {
    pub playlist_name: Option<&'a str>,
    pub playlist_artist: Option<&'a str>,
    pub codec: Option<&'a str>,
    pub quality: Option<&'a str>,
    pub tag: Option<&'a str>,
    pub tags: TagOptions<'a>,
}

impl Default for DirRenderOptions<'_> {
    fn default() -> Self {
        Self {
            playlist_name: None,
            playlist_artist: None,
            codec: None,
            quality: None,
            tag: None,
            tags: TagOptions::default(),
        }
    }
}

/// Render a sanitized relative directory path from metadata and a `--dir-template`.
pub fn format_dir_name(track: &Value, template: &str, options: &DirRenderOptions) -> Result<String> {
    let tmpl = validate_dir_template(template)?;
    let extract = ExtractOptions {
        playlist_index: None,
        playlist_name: options.playlist_name,
        playlist_artist: options.playlist_artist,
        codec: options.codec,
        quality: options.quality,
        tag: options.tag,
        use_album_tag: true,
        tags: TagOptions {
            explicit_tag: options.tags.explicit_tag,
            clean_tag: options.tags.clean_tag,
            apple_master_tag: options.tags.apple_master_tag,
        },
    };
    let mut values = extract_template_values(track, &extract)?;
    let playlist_fallback = values
        .get("playlist")
        .map(TemplateValue::as_str)
        .filter(|text| !text.is_empty())
        .or_else(|| values.get("album").map(TemplateValue::as_str))
        .unwrap_or_default();
    values.insert("playlist".to_owned(), TemplateValue::Str(playlist_fallback));
    let rendered = render_template(&tmpl, &values, true, "--dir-template")?;
    let segments: Vec<String> = rendered
        .split('/')
        .map(|part| sanitize_filename(part, 180))
        .filter(|part| !part.is_empty())
        .collect();
    Ok(segments.join("/"))
}

pub struct TrackFormatOptions<'a> {
    pub template: &'a str,
    pub ext: Option<&'a str>,
    pub playlist_index: Option<i64>,
    pub playlist_name: Option<&'a str>,
    pub playlist_artist: Option<&'a str>,
    pub codec: Option<&'a str>,
    pub quality: Option<&'a str>,
    pub tag: Option<&'a str>,
    pub explicit_tag: &'a str,
    pub clean_tag: &'a str,
    pub apple_master_tag: &'a str,
}

impl Default for TrackFormatOptions<'static> {
    fn default() -> Self {
        Self {
            template: DEFAULT_NAME_TEMPLATE,
            ext: None,
            playlist_index: None,
            playlist_name: None,
            playlist_artist: None,
            codec: None,
            quality: None,
            tag: None,
            explicit_tag: DEFAULT_EXPLICIT_TAG,
            clean_tag: DEFAULT_CLEAN_TAG,
            apple_master_tag: DEFAULT_APPLE_MASTER_TAG,
        }
    }
}

fn as_positive_int(value: Option<&TemplateValue>) -> Option<i64> {
    match value {
        Some(TemplateValue::Int(number)) if *number > 0 => Some(*number),
        Some(TemplateValue::Str(text)) => text.trim().parse::<i64>().ok().filter(|n| *n > 0),
        _ => None,
    }
}

/// Render a safe track filename from metadata and a `--name-template`.
pub fn format_track_filename(track: &Value, options: &TrackFormatOptions) -> Result<String> {
    let tmpl = validate_name_template(options.template)?;
    let extract = ExtractOptions {
        playlist_index: options.playlist_index,
        playlist_name: options.playlist_name,
        playlist_artist: options.playlist_artist,
        codec: options.codec,
        quality: options.quality,
        tag: options.tag,
        use_album_tag: false,
        tags: TagOptions {
            explicit_tag: options.explicit_tag,
            clean_tag: options.clean_tag,
            apple_master_tag: options.apple_master_tag,
        },
    };
    let mut values = extract_template_values(track, &extract)?;
    let adam_id = values.get("adam_id").map(TemplateValue::as_str).unwrap_or_default();
    let kind = json_string(json_get(track, "kind")).unwrap_or_else(|| "songs".to_owned());
    let ext = match options.ext {
        None => {
            if kind == "music-video" || kind == "music-videos" {
                ".mp4".to_owned()
            } else {
                ".m4a".to_owned()
            }
        }
        Some(text) => {
            if text.is_empty() || text.starts_with('.') {
                text.to_owned()
            } else {
                format!(".{text}")
            }
        }
    };
    let playlist_index_int = as_positive_int(values.get("playlist_index"));
    values.insert(
        "playlist_index".to_owned(),
        playlist_index_int
            .map(TemplateValue::Int)
            .unwrap_or(TemplateValue::None),
    );
    let title = values.get("title").map(TemplateValue::as_str).unwrap_or_default();
    let rendered = if tmpl == DEFAULT_NAME_TEMPLATE {
        match as_positive_int(values.get("track")) {
            None => title,
            Some(track_index) => {
                let disc_index = as_positive_int(values.get("disc")).unwrap_or(1);
                format!("{disc_index}-{track_index:02} {title}")
            }
        }
    } else {
        let effective = if tmpl == DEFAULT_PLAYLIST_NAME_TEMPLATE && playlist_index_int.is_none() {
            "{artist} - {title}"
        } else {
            tmpl.as_str()
        };
        render_template(effective, &values, false, "--name-template")?
    };
    let mut stem = sanitize_filename(&rendered, 180);
    if stem.is_empty() {
        stem = sanitize_filename(&adam_id, 180);
        if stem.is_empty() {
            stem = "track".to_owned();
        }
    }
    Ok(format!("{stem}{ext}"))
}

fn format_sample_rate_khz(sample_rate: u32) -> String {
    if sample_rate % 1000 == 0 {
        format!("{}kHz", sample_rate / 1000)
    } else {
        let value = format!("{:.1}", sample_rate as f64 / 1000.0);
        format!("{}kHz", value.trim_end_matches('0').trim_end_matches('.'))
    }
}

fn variant_bitrate_kbps(variant: &Variant) -> i64 {
    let audio = variant.audio.to_lowercase();
    let average_bandwidth = variant.average_bandwidth as i64;
    let bandwidth = variant.bandwidth as i64;
    let source = if average_bandwidth > 0 { average_bandwidth } else { bandwidth };
    let bw_kbps = if source > 0 {
        (source as f64 / 1000.0).round() as i64
    } else {
        0
    };
    let tokens: Vec<&str> = audio.split('-').filter(|token| !token.is_empty()).collect();
    for token in tokens.into_iter().rev() {
        if !token.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(number) = token.parse::<i64>() else {
            continue;
        };
        if (32..=1536).contains(&number) {
            return number;
        }
        if variant.is_atmos() && (2000..3000).contains(&number) {
            let candidate = number % 1000;
            if (128..=999).contains(&candidate)
                && (bw_kbps <= 0
                    || (candidate - bw_kbps).abs() <= std::cmp::max(32, (candidate as f64 * 0.15) as i64))
            {
                return candidate;
            }
        }
    }
    bw_kbps
}

fn variant_codec_label(variant: &Variant) -> String {
    if variant.is_video() {
        if variant.is_hevc() {
            return "HEVC".to_owned();
        }
        if variant.is_avc() {
            return "AVC".to_owned();
        }
    }
    if variant.is_alac() {
        return "ALAC".to_owned();
    }
    if variant.is_atmos() {
        return "Atmos".to_owned();
    }
    if variant.is_ac3() {
        return "AC-3".to_owned();
    }
    let codecs = variant.codecs.to_lowercase();
    let lowered_audio = variant.audio.to_lowercase();
    let audio_tokens: HashSet<&str> = lowered_audio.split('-').collect();
    if variant.is_aac() {
        let is_he = codecs.contains("mp4a.40.5")
            || codecs.contains("mp4a.40.29")
            || ["he", "he2", "heaac"].iter().any(|token| audio_tokens.contains(token));
        let base = if is_he { "HE-AAC" } else { "AAC" };
        if variant.is_binaural() {
            return format!("{base}-Binaural");
        }
        if variant.is_downmix() {
            return format!("{base}-Downmix");
        }
        return base.to_owned();
    }
    variant
        .codecs
        .split(',')
        .next()
        .unwrap_or("")
        .trim()
        .to_uppercase()
}

fn variant_quality_label(variant: &Variant) -> String {
    if variant.is_video() {
        let height = variant.height();
        if height > 0 {
            return format!("{height}p");
        }
        let bw = if variant.average_bandwidth > 0 {
            variant.average_bandwidth
        } else {
            variant.bandwidth
        };
        if bw > 0 {
            return format!("{}kbps", (bw as f64 / 1000.0).round() as i64);
        }
        return String::new();
    }
    if variant.is_alac() {
        let bit_depth = variant.bit_depth();
        let sample_rate = variant.sample_rate();
        if bit_depth > 0 && sample_rate > 0 {
            return format!("{bit_depth}-bit {}", format_sample_rate_khz(sample_rate));
        }
        if sample_rate > 0 {
            return format_sample_rate_khz(sample_rate);
        }
    }
    let kbps = variant_bitrate_kbps(variant);
    if kbps > 0 {
        return format!("{kbps}kbps");
    }
    String::new()
}

fn classic_audio_kbps(asset: &ClassicAsset) -> i64 {
    if let Some(raw) = asset.metadata.get("bitRate") {
        if let Ok(bit_rate) = raw.trim().parse::<i64>() {
            if bit_rate > 0 {
                return if bit_rate >= 1000 {
                    (bit_rate as f64 / 1000.0).round() as i64
                } else {
                    bit_rate
                };
            }
        }
    }
    let flavor = asset.flavor.trim();
    let mut numbers: Vec<&str> = Vec::new();
    let mut start = None;
    for (index, ch) in flavor.char_indices() {
        if ch.is_ascii_digit() {
            if start.is_none() {
                start = Some(index);
            }
        } else if let Some(begin) = start.take() {
            numbers.push(&flavor[begin..index]);
        }
    }
    if let Some(begin) = start {
        numbers.push(&flavor[begin..]);
    }
    for raw in numbers.into_iter().rev() {
        if let Ok(number) = raw.parse::<i64>() {
            if (32..=1536).contains(&number) {
                return number;
            }
        }
    }
    0
}

fn classic_codec_quality_labels(asset: &ClassicAsset) -> (String, String) {
    let desc = describe_classic_asset(asset);
    if asset.is_video() {
        let tier = if desc.quality_tier.is_empty() {
            asset.flavor.trim().to_owned()
        } else {
            desc.quality_tier.clone()
        };
        return ("AVC".to_owned(), tier);
    }
    let kbps = classic_audio_kbps(asset);
    let quality = if kbps > 0 {
        format!("{kbps}kbps")
    } else {
        asset.flavor.trim().to_owned()
    };
    ("AAC".to_owned(), quality)
}

/// Derive human-readable `(codec, quality)` template tags from a selected stream.
pub fn stream_template_tags(
    variant: Option<&Variant>,
    classic_asset: Option<&ClassicAsset>,
) -> (String, String) {
    if let Some(asset) = classic_asset {
        return classic_codec_quality_labels(asset);
    }
    if let Some(variant) = variant {
        return (variant_codec_label(variant), variant_quality_label(variant));
    }
    (String::new(), String::new())
}

fn classic_video_height(asset: &ClassicAsset) -> i64 {
    let desc = describe_classic_asset(asset);
    let resolution = desc.resolution.to_lowercase();
    if let Some((_, height)) = resolution.split_once('x') {
        if let Ok(value) = height.trim().parse::<i64>() {
            if value > 0 {
                return value;
            }
        }
    }
    let tier = if !desc.quality_tier.is_empty() {
        desc.quality_tier.to_lowercase()
    } else {
        asset.flavor.trim().to_lowercase()
    };
    match tier.as_str() {
        "2160p" | "4k" => 2160,
        "1080p" | "hdmv" => 1080,
        "720p" => 720,
        "480p" | "sd" | "sdmv" => 480,
        other => {
            let digits: String = other
                .chars()
                .take_while(|ch| ch.is_ascii_digit())
                .collect();
            if other.ends_with('p') && (3..=4).contains(&digits.len()) {
                digits.parse().unwrap_or(0)
            } else {
                0
            }
        }
    }
}

/// Return a comparable rank tuple for picking a shared folder's `(codec, quality)`.
pub fn stream_template_rank(
    variant: Option<&Variant>,
    classic_asset: Option<&ClassicAsset>,
    candidate_index: i64,
) -> Vec<i64> {
    let priority_score = -candidate_index;
    if let Some(asset) = classic_asset {
        if asset.is_video() {
            let height = classic_video_height(asset);
            let size = asset.file_size.unwrap_or(0) as i64;
            return vec![0, priority_score, 1, height, 0, size];
        }
        return vec![1, priority_score, 2, 0, 0, classic_audio_kbps(asset)];
    }
    if let Some(variant) = variant {
        if variant.is_video() {
            let codec_tier = if variant.is_hevc() { 2 } else { 1 };
            let height = variant.height() as i64;
            let width = variant.width() as i64;
            let bw = if variant.average_bandwidth > 0 {
                variant.average_bandwidth
            } else {
                variant.bandwidth
            } as i64;
            return vec![0, priority_score, codec_tier, height, width, bw];
        }
        let codec_tier = if variant.is_alac() {
            5
        } else if variant.is_atmos() {
            4
        } else if variant.is_ac3() {
            3
        } else if variant.is_aac() {
            let label = variant_codec_label(variant);
            if label.starts_with("HE-AAC") {
                1
            } else {
                2
            }
        } else {
            0
        };
        let sample_rate = variant.sample_rate() as i64;
        let bit_depth = variant.bit_depth() as i64;
        let kbps = variant_bitrate_kbps(variant);
        return vec![1, priority_score, codec_tier, sample_rate, bit_depth, kbps];
    }
    vec![-1, priority_score, 0, 0, 0, 0]
}

/// Select the highest-ranked `(codec, quality)` pair for a shared collection folder.
pub fn select_collection_stream_tags<I>(candidates: I) -> (String, String)
where
    I: IntoIterator<Item = (Vec<i64>, String, String)>,
{
    let mut best_rank: Option<Vec<i64>> = None;
    let mut best_tags = (String::new(), String::new());
    for (rank, codec_tag, quality_tag) in candidates {
        if codec_tag.is_empty() && quality_tag.is_empty() {
            continue;
        }
        if best_rank.as_ref().map_or(true, |current| rank > *current) {
            best_rank = Some(rank);
            best_tags = (codec_tag, quality_tag);
        }
    }
    best_tags
}

/// Convenience constructor for `DirRenderOptions` with defaults.
pub fn dir_render_options<'a>() -> DirRenderOptions<'a> {
    DirRenderOptions::default()
}

/// Convenience constructor for `TagOptions`-driven `DirRenderOptions`.
pub fn dir_render_options_with<'a>(
    playlist_name: Option<&'a str>,
    playlist_artist: Option<&'a str>,
    codec: Option<&'a str>,
    quality: Option<&'a str>,
    tag: Option<&'a str>,
) -> DirRenderOptions<'a> {
    DirRenderOptions {
        playlist_name,
        playlist_artist,
        codec,
        quality,
        tag,
        tags: TagOptions::default(),
    }
}
