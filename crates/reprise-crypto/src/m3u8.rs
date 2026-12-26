//! HLS master and media playlist parsing and variant selection.
//!
//! Rust port of hiro/m3u8.py (AGPL-3.0, reimplemented).

use crate::error::{Error, Result};

pub const QUALITIES: [&str; 9] = [
    "alac",
    "hi-res",
    "lossless-48",
    "hi-res-96",
    "hi-res-192",
    "atmos",
    "ac3",
    "aac",
    "auto",
];
pub const VIDEO_QUALITIES: [&str; 7] = ["best", "4k", "2160p", "1080p", "720p", "480p", "sd"];

const AUDIO_GROUP_PREFIX: &str = "audio-";
const AUDIO_GROUP_EXAMPLES: [&str; 4] = [
    "audio-alac-stereo-192000-24",
    "audio-HE-stereo-64",
    "audio-atmos-256",
    "audio-stereo-256",
];
const AUDIO_KEYWORD_TOKENS: [&str; 24] = [
    "alac", "aac", "he", "he2", "heaac", "atmos", "ac3", "ec3", "eac3", "mp3", "opus", "flac",
    "lpcm", "pcm", "dolby", "mono", "stereo", "binaural", "downmix", "2ch", "6ch", "8ch", "5.1",
    "7.1",
];
const AUDIO_DEPTH_TOKENS: [f64; 4] = [16.0, 20.0, 24.0, 32.0];
const AUDIO_KHZ_RATES: [f64; 8] = [32.0, 44.0, 44.1, 48.0, 88.0, 96.0, 176.0, 192.0];

/// Parse an `audio-alac-*` HLS group into `(sample_rate, bit_depth)`.
pub fn parse_alac_audio_group(audio_group: &str) -> Option<(u32, u8)> {
    let lower = audio_group.to_ascii_lowercase();
    let rest = lower.strip_prefix("audio-alac-")?;
    let rest = rest.strip_prefix("stereo-").unwrap_or(rest);
    let (number, depth) = rest.rsplit_once('-')?;
    let depth = match depth {
        "16" => 16u8,
        "20" => 20,
        "24" => 24,
        "32" => 32,
        _ => return None,
    };
    if number.is_empty() || number.ends_with('.') {
        return None;
    }
    let mut parts = number.split('.');
    let int_part = parts.next()?;
    if int_part.is_empty() || !int_part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if let Some(frac) = parts.next() {
        if frac.is_empty() || !frac.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
    }
    if parts.next().is_some() {
        return None;
    }
    let mut value: f64 = number.parse().ok()?;
    if value == 44.0 {
        value = 44.1;
    }
    let sample_rate = if value < 1000.0 {
        (value * 1000.0).round() as i64
    } else {
        value as i64
    };
    if !(8000..=384000).contains(&sample_rate) {
        return None;
    }
    Some((sample_rate as u32, depth))
}

/// Return true when `value` is an `audio-*` HLS GROUP-ID rather than a tier alias.
pub fn is_audio_group_quality(value: &str) -> bool {
    value.trim().to_lowercase().starts_with(AUDIO_GROUP_PREFIX)
}

fn as_audio_number(token: &str) -> Option<f64> {
    token.parse::<f64>().ok()
}

fn has_later_depth_token(tokens: &[&str], start: usize) -> bool {
    tokens[start..].iter().any(|token| {
        as_audio_number(token)
            .map(|n| AUDIO_DEPTH_TOKENS.contains(&n))
            .unwrap_or(false)
    })
}

/// Validate an HLS `audio-*` GROUP-ID, returning it trimmed.
pub fn validate_audio_group_name(group: &str) -> Result<String> {
    let name = group.trim();
    if name.is_empty() {
        return Err(Error::new(format!(
            "empty audio group name; examples: {AUDIO_GROUP_EXAMPLES:?}"
        )));
    }
    let low = name.to_lowercase();
    if !low.starts_with(AUDIO_GROUP_PREFIX) {
        return Err(Error::new(format!(
            "audio group name must start with \"audio-\": {name}; examples: {AUDIO_GROUP_EXAMPLES:?}"
        )));
    }
    if low.starts_with("audio-alac") {
        if parse_alac_audio_group(name).is_none() {
            return Err(Error::new(format!(
                "invalid ALAC audio group (expected audio-alac-(stereo-)?<rate>-<16|20|24|32>): {name}"
            )));
        }
        return Ok(name.to_owned());
    }
    let body = &name[AUDIO_GROUP_PREFIX.len()..];
    let tokens: Vec<&str> = body.split('-').collect();
    if body.is_empty() || tokens.iter().any(|token| token.is_empty()) {
        return Err(Error::new(format!(
            "invalid audio group syntax: {name}; examples: {AUDIO_GROUP_EXAMPLES:?}"
        )));
    }
    let mut saw_numeric = false;
    let mut saw_rate = false;
    for (index, token) in tokens.iter().enumerate() {
        if AUDIO_KEYWORD_TOKENS.contains(&token.to_lowercase().as_str()) {
            continue;
        }
        let Some(number) = as_audio_number(token) else {
            return Err(Error::new(format!(
                "unknown audio group token {token:?} in {name}; examples: {AUDIO_GROUP_EXAMPLES:?}"
            )));
        };
        saw_numeric = true;
        if saw_rate && AUDIO_DEPTH_TOKENS.contains(&number) {
            continue;
        }
        if number >= 1000.0 {
            if !(8000.0..=384000.0).contains(&number) {
                return Err(Error::new(format!(
                    "audio group sample rate out of range (8 kHz-384 kHz): {name} value={number}"
                )));
            }
            saw_rate = true;
            continue;
        }
        if AUDIO_KHZ_RATES.contains(&number) && has_later_depth_token(&tokens, index + 1) {
            let rate = number * 1000.0;
            if !(8000.0..=384000.0).contains(&rate) {
                return Err(Error::new(format!(
                    "audio group sample rate out of range (8 kHz-384 kHz): {name} value={number}"
                )));
            }
            saw_rate = true;
            continue;
        }
        if saw_rate {
            return Err(Error::new(format!(
                "audio group bit depth must be 16/20/24/32: {name} value={number}"
            )));
        }
        if !(8.0..=1536.0).contains(&number) {
            return Err(Error::new(format!(
                "audio group bitrate out of range (8-1536 kbps): {name} value={number}"
            )));
        }
    }
    if !saw_numeric {
        return Err(Error::new(format!(
            "audio group name must carry a rate/bitrate/depth token: {name}; examples: {AUDIO_GROUP_EXAMPLES:?}"
        )));
    }
    Ok(name.to_owned())
}

fn parse_attrs(body: &str) -> Vec<(String, String)> {
    let bytes = body.as_bytes();
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < bytes.len() {
        let is_key = |b: u8| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-';
        if !is_key(bytes[pos]) {
            pos += 1;
            continue;
        }
        let key_start = pos;
        while pos < bytes.len() && is_key(bytes[pos]) {
            pos += 1;
        }
        if pos >= bytes.len() || bytes[pos] != b'=' {
            pos = key_start + 1;
            continue;
        }
        let key = &body[key_start..pos];
        pos += 1;
        let value_end;
        if pos < bytes.len() && bytes[pos] == b'"' {
            if let Some(close) = body[pos + 1..].find('"') {
                value_end = pos + 1 + close + 1;
            } else {
                value_end = body[pos..].find(',').map(|c| pos + c).unwrap_or(bytes.len());
            }
        } else {
            value_end = body[pos..].find(',').map(|c| pos + c).unwrap_or(bytes.len());
        }
        let value = body[pos..value_end].trim().trim_matches('"');
        out.push((key.to_owned(), value.to_owned()));
        pos = value_end;
    }
    out
}

fn attrs(line: &str, tag: &str) -> Vec<(String, String)> {
    line.get(tag.len() + 1..).map(parse_attrs).unwrap_or_default()
}

fn attr<'a>(attrs: &'a [(String, String)], key: &str) -> &'a str {
    attrs
        .iter()
        .rev()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
        .unwrap_or("")
}

fn attr_uint(attrs: &[(String, String)], key: &str) -> Result<u64> {
    let value = attr(attrs, key);
    if value.is_empty() {
        return Ok(0);
    }
    value
        .parse::<u64>()
        .map_err(|_| Error::new(format!("invalid {key} value: {value}")))
}

fn parse_resolution(resolution: &str) -> (u32, u32) {
    if resolution.is_empty() {
        return (0, 0);
    }
    let lower = resolution.to_lowercase();
    let Some((left, right)) = lower.split_once('x') else {
        return (0, 0);
    };
    if !left.is_empty()
        && !right.is_empty()
        && left.bytes().all(|b| b.is_ascii_digit())
        && right.bytes().all(|b| b.is_ascii_digit())
    {
        return (left.parse().unwrap_or(0), right.parse().unwrap_or(0));
    }
    (0, 0)
}

fn max_first_by<'a, T, K: Ord, F: Fn(&T) -> K>(items: &[&'a T], key: F) -> Option<&'a T> {
    let mut best: Option<&'a T> = None;
    let mut best_key: Option<K> = None;
    for item in items {
        let k = key(item);
        if best_key.as_ref().map(|b| k > *b).unwrap_or(true) {
            best = Some(*item);
            best_key = Some(k);
        }
    }
    best
}

/// Independent media rendition entry parsed from an `#EXT-X-MEDIA` tag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaRendition {
    pub media_type: String,
    pub group_id: String,
    pub name: String,
    pub uri: String,
    pub language: String,
    pub channels: String,
    pub default: bool,
    pub autoselect: bool,
    pub forced: bool,
    pub characteristics: String,
    pub stable_id: String,
}

impl MediaRendition {
    pub fn is_audio(&self) -> bool {
        self.media_type.eq_ignore_ascii_case("AUDIO")
    }

    pub fn is_subtitles(&self) -> bool {
        self.media_type.eq_ignore_ascii_case("SUBTITLES")
    }

    pub fn is_spatial_downmix(&self) -> bool {
        let group = self.group_id.to_lowercase();
        let tokens: Vec<&str> = group.split('-').collect();
        if tokens.contains(&"downmix") || tokens.contains(&"binaural") {
            return true;
        }
        self.channels.split('/').any(|part| {
            let upper = part.trim().to_uppercase();
            upper == "DOWNMIX" || upper == "BINAURAL"
        })
    }

    pub fn bitrate_hint(&self) -> u32 {
        self.group_id
            .rsplit('-')
            .find(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|part| part.parse().ok())
            .unwrap_or(0)
    }
}

/// Single stream variant entry parsed from an `#EXT-X-STREAM-INF` tag.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Variant {
    pub uri: String,
    pub bandwidth: u64,
    pub codecs: String,
    pub audio: String,
    pub resolution: String,
    pub hdcp_level: String,
    pub allowed_cpc: String,
    pub video_range: String,
    pub average_bandwidth: u64,
    pub frame_rate: String,
    pub subtitles: String,
}

impl Variant {
    pub fn width(&self) -> u32 {
        parse_resolution(&self.resolution).0
    }

    pub fn height(&self) -> u32 {
        parse_resolution(&self.resolution).1
    }

    pub fn is_video(&self) -> bool {
        if self.height() > 0 {
            return true;
        }
        let lower = self.codecs.to_lowercase();
        ["avc1", "hvc1", "hev1", "dvh1"]
            .iter()
            .any(|tag| lower.contains(tag))
    }

    pub fn is_hevc(&self) -> bool {
        let lower = self.codecs.to_lowercase();
        ["hvc1", "hev1", "dvh1"]
            .iter()
            .any(|tag| lower.contains(tag))
    }

    pub fn is_avc(&self) -> bool {
        self.codecs.to_lowercase().contains("avc1")
    }

    pub fn is_alac(&self) -> bool {
        self.codecs.contains("alac")
    }

    pub fn sample_rate(&self) -> u32 {
        if let Some((rate, _)) = parse_alac_audio_group(&self.audio) {
            return rate;
        }
        for part in self.audio.rsplit('-') {
            if !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()) {
                if let Ok(rate) = part.parse::<u32>() {
                    if [44100u32, 48000, 88200, 96000, 176400, 192000].contains(&rate) {
                        return rate;
                    }
                }
            }
        }
        0
    }

    pub fn bit_depth(&self) -> u8 {
        if let Some((_, depth)) = parse_alac_audio_group(&self.audio) {
            return depth;
        }
        for part in self.audio.rsplit('-') {
            if !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()) {
                if let Ok(depth) = part.parse::<u8>() {
                    if [16u8, 24, 32].contains(&depth) {
                        return depth;
                    }
                }
            }
        }
        0
    }

    pub fn is_hi_res(&self) -> bool {
        self.is_alac() && self.sample_rate() > 48000
    }

    pub fn is_atmos(&self) -> bool {
        self.codecs.contains("ec-3") || self.audio.contains("atmos")
    }

    pub fn is_ac3(&self) -> bool {
        self.codecs.contains("ac-3") && !self.is_atmos()
    }

    pub fn is_aac(&self) -> bool {
        self.codecs.contains("mp4a")
    }

    pub fn is_downmix(&self) -> bool {
        self.audio.to_lowercase().split('-').any(|t| t == "downmix")
    }

    pub fn is_binaural(&self) -> bool {
        self.audio.to_lowercase().split('-').any(|t| t == "binaural")
    }

    pub fn describe(&self) -> String {
        let mut bits = vec![
            if self.audio.is_empty() {
                self.codecs.clone()
            } else {
                self.audio.clone()
            },
            self.bandwidth.to_string(),
        ];
        if !self.resolution.is_empty() {
            bits.push(self.resolution.clone());
        }
        bits.join(" | ")
    }
}

/// Encryption key metadata parsed from an `#EXT-X-KEY` tag.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeyInfo {
    pub method: String,
    pub uri: String,
    pub iv: String,
    pub keyformat: String,
    pub keyformat_versions: String,
}

/// Single media segment reference with optional byte range and active key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaPart {
    pub uri: String,
    pub key: Option<KeyInfo>,
    pub offset: i64,
    pub length: i64,
}

impl MediaPart {
    pub fn ranged(&self) -> bool {
        self.offset >= 0 && self.length > 0
    }
}

/// Parsed HLS media playlist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaPlaylist {
    pub segments: Vec<String>,
    pub key: Option<KeyInfo>,
    pub map_uri: String,
    pub map_range: String,
    pub parts: Vec<MediaPart>,
}

/// Parsed HLS master playlist.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MasterPlaylist {
    pub variants: Vec<Variant>,
    pub media: Vec<MediaRendition>,
}

impl MasterPlaylist {
    /// Select the best matching variant for `quality` with the default ALAC ceiling.
    pub fn by_quality(&self, quality: &str) -> Result<Option<&Variant>> {
        self.by_quality_capped(quality, 192000)
    }

    pub fn by_quality_capped(&self, quality: &str, alac_max: u32) -> Result<Option<&Variant>> {
        if is_audio_group_quality(quality) {
            return self.select_audio_group(quality).map(Some);
        }
        if !QUALITIES.contains(&quality) {
            return Err(Error::new(format!("unknown quality: {quality}")));
        }
        if quality == "auto" {
            for candidate in ["hi-res-192", "hi-res-96", "lossless-48", "atmos", "ac3", "aac"] {
                if let Some(chosen) = self.by_quality_capped(candidate, alac_max)? {
                    return Ok(Some(chosen));
                }
            }
            return Ok(None);
        }
        // alac/hi-res 为旧别名（alac=≤192k 自动最高，hi-res=>48k 自动最高）；
        // lossless-48 / hi-res-96 / hi-res-192 按采样率上限分档，取该上限内源最高。
        if matches!(
            quality,
            "alac" | "hi-res" | "lossless-48" | "hi-res-96" | "hi-res-192"
        ) {
            let cap = match quality {
                "lossless-48" => 48_000u32.min(alac_max),
                "hi-res-96" => 96_000u32.min(alac_max),
                _ => alac_max,
            };
            let mut candidates: Vec<&Variant> = self
                .variants
                .iter()
                .filter(|v| v.is_alac() && v.sample_rate() <= cap)
                .collect();
            match quality {
                "hi-res" => candidates.retain(|v| v.is_hi_res()),
                "hi-res-96" => candidates.retain(|v| v.is_hi_res() && v.sample_rate() <= 96_000),
                "hi-res-192" => candidates.retain(|v| v.sample_rate() > 96_000),
                _ => {}
            }
            return Ok(max_first_by(&candidates, |v| {
                (v.sample_rate(), v.bit_depth(), v.bandwidth)
            }));
        }
        if quality == "atmos" {
            let candidates: Vec<&Variant> = self.variants.iter().filter(|v| v.is_atmos()).collect();
            return Ok(max_first_by(&candidates, |v| v.bandwidth));
        }
        if quality == "ac3" {
            let candidates: Vec<&Variant> = self.variants.iter().filter(|v| v.is_ac3()).collect();
            return Ok(max_first_by(&candidates, |v| v.bandwidth));
        }
        let candidates: Vec<&Variant> = self.variants.iter().filter(|v| v.is_aac()).collect();
        if candidates.is_empty() {
            return Ok(None);
        }
        let standard: Vec<&Variant> = candidates
            .iter()
            .copied()
            .filter(|v| !self.is_spatial_aac_variant(v))
            .collect();
        let pool = if standard.is_empty() {
            candidates
        } else {
            standard
        };
        Ok(max_first_by(&pool, |v| v.bandwidth))
    }

    fn is_spatial_aac_variant(&self, variant: &Variant) -> bool {
        if variant.is_downmix() || variant.is_binaural() {
            return true;
        }
        if !variant.audio.is_empty() {
            return self.media.iter().any(|r| {
                r.is_audio() && r.group_id == variant.audio && r.is_spatial_downmix()
            });
        }
        false
    }

    pub fn select_audio_group(&self, group_id: &str) -> Result<&Variant> {
        let target = group_id.trim();
        let matches: Vec<&Variant> = self
            .variants
            .iter()
            .filter(|v| v.audio == target)
            .collect();
        if matches.is_empty() {
            let mut available: Vec<String> = Vec::new();
            for variant in &self.variants {
                if !variant.audio.is_empty() && !available.contains(&variant.audio) {
                    available.push(variant.audio.clone());
                }
            }
            for rendition in &self.media {
                if rendition.is_audio()
                    && !rendition.group_id.is_empty()
                    && !available.contains(&rendition.group_id)
                {
                    available.push(rendition.group_id.clone());
                }
            }
            return Err(Error::new(format!(
                "unknown audio group: {target}; available: {available:?}"
            )));
        }
        let audio_only: Vec<&Variant> = matches.iter().copied().filter(|v| !v.is_video()).collect();
        let pool = if audio_only.is_empty() {
            matches
        } else {
            audio_only
        };
        Ok(max_first_by(&pool, |v| (v.bandwidth, v.sample_rate())).unwrap())
    }

    pub fn audio_renditions(&self, group_id: Option<&str>) -> Vec<&MediaRendition> {
        self.media
            .iter()
            .filter(|r| r.is_audio() && !r.uri.is_empty())
            .filter(|r| group_id.map(|g| r.group_id == g).unwrap_or(true))
            .collect()
    }

    pub fn subtitle_renditions(&self, group_id: Option<&str>) -> Vec<&MediaRendition> {
        self.media
            .iter()
            .filter(|r| r.is_subtitles() && !r.uri.is_empty())
            .filter(|r| group_id.map(|g| r.group_id == g).unwrap_or(true))
            .collect()
    }

    pub fn select_video(&self, video_quality: &str, prefer_hevc: bool) -> Result<Option<&Variant>> {
        let tier = if video_quality.is_empty() {
            "best".to_owned()
        } else {
            video_quality.trim().to_lowercase()
        };
        if !VIDEO_QUALITIES.contains(&tier.as_str()) {
            return Err(Error::new(format!("unknown video quality: {video_quality}")));
        }
        let videos: Vec<&Variant> = self.variants.iter().filter(|v| v.is_video()).collect();
        if videos.is_empty() {
            return Ok(None);
        }
        let candidates: Vec<&Variant> = match tier.as_str() {
            "4k" | "2160p" => videos.into_iter().filter(|v| v.height() >= 2160).collect(),
            "1080p" => videos.into_iter().filter(|v| v.height() <= 1080).collect(),
            "720p" => videos.into_iter().filter(|v| v.height() <= 720).collect(),
            "480p" | "sd" => videos.into_iter().filter(|v| v.height() <= 576).collect(),
            _ => videos,
        };
        if candidates.is_empty() {
            return Ok(None);
        }
        Ok(max_first_by(&candidates, |v| {
            let codec_pref = if (prefer_hevc && v.is_hevc()) || (!prefer_hevc && v.is_avc()) {
                1
            } else {
                0
            };
            (v.height(), v.width(), codec_pref, v.bandwidth)
        }))
    }

    pub fn select_audio_for(&self, variant: &Variant) -> Option<&MediaRendition> {
        if !variant.audio.is_empty() {
            let group = self.audio_renditions(Some(&variant.audio));
            if !group.is_empty() {
                return max_first_by(&group, |r| {
                    (r.default as u8, r.autoselect as u8, r.bitrate_hint())
                });
            }
        }
        let all = self.audio_renditions(None);
        if all.is_empty() {
            return None;
        }
        max_first_by(&all, |r| {
            (
                if r.is_spatial_downmix() { 0 } else { 1 },
                r.bitrate_hint(),
                r.default as u8,
                r.autoselect as u8,
            )
        })
    }
}

/// Parse an HLS master playlist.
pub fn parse_master(text: &str) -> Result<MasterPlaylist> {
    let mut variants = Vec::new();
    let mut media_renditions = Vec::new();
    let mut pending: Option<Vec<(String, String)>> = None;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with("#EXT-X-MEDIA:") {
            let attrs = attrs(line, "#EXT-X-MEDIA");
            media_renditions.push(MediaRendition {
                media_type: attr(&attrs, "TYPE").to_owned(),
                group_id: attr(&attrs, "GROUP-ID").to_owned(),
                name: attr(&attrs, "NAME").to_owned(),
                uri: attr(&attrs, "URI").to_owned(),
                language: attr(&attrs, "LANGUAGE").to_owned(),
                channels: attr(&attrs, "CHANNELS").to_owned(),
                default: attr(&attrs, "DEFAULT").eq_ignore_ascii_case("YES"),
                autoselect: attr(&attrs, "AUTOSELECT").eq_ignore_ascii_case("YES"),
                forced: attr(&attrs, "FORCED").eq_ignore_ascii_case("YES"),
                characteristics: attr(&attrs, "CHARACTERISTICS").to_owned(),
                stable_id: attr(&attrs, "STABLE-RENDITION-ID").to_owned(),
            });
            continue;
        }
        if line.starts_with("#EXT-X-STREAM-INF:") {
            pending = Some(attrs(line, "#EXT-X-STREAM-INF"));
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        if let Some(attrs) = pending.take() {
            variants.push(Variant {
                uri: line.to_owned(),
                bandwidth: attr_uint(&attrs, "BANDWIDTH")?,
                codecs: attr(&attrs, "CODECS").to_owned(),
                audio: attr(&attrs, "AUDIO").to_owned(),
                resolution: attr(&attrs, "RESOLUTION").to_owned(),
                hdcp_level: attr(&attrs, "HDCP-LEVEL").to_owned(),
                allowed_cpc: attr(&attrs, "ALLOWED-CPC").to_owned(),
                video_range: attr(&attrs, "VIDEO-RANGE").to_owned(),
                average_bandwidth: attr_uint(&attrs, "AVERAGE-BANDWIDTH")?,
                frame_rate: attr(&attrs, "FRAME-RATE").to_owned(),
                subtitles: attr(&attrs, "SUBTITLES").to_owned(),
            });
        }
    }
    if variants.is_empty() {
        return Err(Error::new("master playlist has no variants"));
    }
    Ok(MasterPlaylist {
        variants,
        media: media_renditions,
    })
}

/// Parse an `EXT-X-BYTERANGE` string into `(offset, length)`.
pub fn parse_range(value: &str) -> Option<(i64, i64)> {
    let text = value.trim().trim_matches('"');
    if text.is_empty() {
        return None;
    }
    let (length, start) = text.split_once('@').unwrap_or((text, ""));
    let start_value: i64 = if start.is_empty() {
        0
    } else {
        start.parse().ok()?
    };
    let length_value: i64 = length.parse().ok()?;
    Some((start_value, length_value))
}

/// Parse an HLS media playlist.
pub fn parse_media(text: &str) -> Result<MediaPlaylist> {
    let mut segments = Vec::new();
    let mut parts = Vec::new();
    let mut key: Option<KeyInfo> = None;
    let mut key_group_locked_fps = false;
    let mut map_uri = String::new();
    let mut map_range = String::new();
    let mut pending_range: Option<(i64, i64)> = None;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with("#EXT-X-KEY:") {
            let attrs = attrs(line, "#EXT-X-KEY");
            let method = attr(&attrs, "METHOD");
            let method = if method.is_empty() { "NONE" } else { method };
            if method != "NONE" {
                let candidate = KeyInfo {
                    method: method.to_owned(),
                    uri: attr(&attrs, "URI").to_owned(),
                    iv: attr(&attrs, "IV").to_owned(),
                    keyformat: attr(&attrs, "KEYFORMAT").to_owned(),
                    keyformat_versions: attr(&attrs, "KEYFORMATVERSIONS").to_owned(),
                };
                let is_fps = candidate.keyformat.eq_ignore_ascii_case("com.apple.streamingkeydelivery")
                    || candidate.uri.starts_with("skd://");
                if is_fps {
                    key = Some(candidate);
                    key_group_locked_fps = true;
                } else if !key_group_locked_fps {
                    key = Some(candidate);
                }
            } else {
                key = None;
                key_group_locked_fps = false;
            }
            continue;
        }
        if line.starts_with("#EXT-X-MAP:") {
            let attrs = attrs(line, "#EXT-X-MAP");
            map_uri = attr(&attrs, "URI").to_owned();
            map_range = attr(&attrs, "BYTERANGE").to_owned();
            continue;
        }
        if let Some(value) = line.strip_prefix("#EXT-X-BYTERANGE:") {
            pending_range = parse_range(value);
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        let (offset, length) = pending_range.take().unwrap_or((-1, -1));
        segments.push(line.to_owned());
        parts.push(MediaPart {
            uri: line.to_owned(),
            key: key.clone(),
            offset,
            length,
        });
        key_group_locked_fps = false;
    }
    if segments.is_empty() {
        return Err(Error::new("media playlist has no segments"));
    }
    Ok(MediaPlaylist {
        segments,
        key,
        map_uri,
        map_range,
        parts,
    })
}
