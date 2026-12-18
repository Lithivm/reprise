//! AMP / iTunes catalog lookup, track metadata, and dispatch metadata extraction.
//!
//! Port of hiro/live.py catalog helpers (AGPL-3.0, reimplemented).

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value};

use reprise_crypto::mp4::TrackMetadata;
use reprise_net::http::{HttpGet, HttpResponse};
use reprise_net::pipeline::join_media_url;
use reprise_net::tokens::{scrape_developer_token, AMP_WEB};

use crate::live::token::{parse_query, AMP_API_HOST};
use crate::profile::storefront_country;
use crate::{Error, Result};

pub const AMP_CATALOG_URL: &str =
    "https://amp-api.music.apple.com/v1/catalog/{storefront}/{collection}/{resource_id}";
pub const AMP_SONG_URL: &str =
    "https://amp-api.music.apple.com/v1/catalog/{storefront}/songs/{adam_id}";
pub const AMP_LYRICS_URL: &str =
    "https://amp-api.music.apple.com/v1/catalog/{storefront}/songs/{adam_id}/lyrics";
pub const AMP_ARTIST_URL: &str =
    "https://amp-api.music.apple.com/v1/catalog/{storefront}/artists/{resource_id}";
pub const AMP_ARTIST_ALBUMS_URL: &str =
    "https://amp-api.music.apple.com/v1/catalog/{storefront}/artists/{resource_id}/albums";
pub const AMP_ARTIST_SONGS_URL: &str =
    "https://amp-api.music.apple.com/v1/catalog/{storefront}/artists/{resource_id}/songs";
pub const AMP_ISRC_URL: &str = "https://amp-api.music.apple.com/v1/catalog/{storefront}/songs";
pub const ITUNES_LOOKUP_URL: &str =
    "https://itunes.apple.com/lookup?id={resource_id}&entity=song&country={storefront}";
pub const DEFAULT_ARTWORK_SIZE: i64 = 5000;
pub const DEFAULT_ARTWORK_FORMAT: &str = "jpg";

const STOREFRONT_PRIMARY_LANGUAGE: [(&str, &str); 52] = [
    ("us", "en-US"),
    ("gb", "en-GB"),
    ("au", "en-AU"),
    ("ca", "en-CA"),
    ("nz", "en-NZ"),
    ("ie", "en-IE"),
    ("fr", "fr-FR"),
    ("de", "de-DE"),
    ("at", "de-AT"),
    ("ch", "de-CH"),
    ("it", "it-IT"),
    ("es", "es-ES"),
    ("pt", "pt-PT"),
    ("br", "pt-BR"),
    ("nl", "nl-NL"),
    ("be", "nl-BE"),
    ("lu", "fr-LU"),
    ("fi", "fi-FI"),
    ("se", "sv-SE"),
    ("no", "nb-NO"),
    ("dk", "da-DK"),
    ("gr", "el-GR"),
    ("jp", "ja-JP"),
    ("hk", "zh-HK"),
    ("mo", "zh-MO"),
    ("tw", "zh-TW"),
    ("cn", "zh-CN"),
    ("kr", "ko-KR"),
    ("sg", "en-SG"),
    ("in", "en-IN"),
    ("mx", "es-MX"),
    ("tr", "tr-TR"),
    ("ru", "ru-RU"),
    ("vn", "vi-VN"),
    ("za", "en-ZA"),
    ("my", "ms-MY"),
    ("ph", "en-PH"),
    ("th", "th-TH"),
    ("id", "id-ID"),
    ("pl", "pl-PL"),
    ("sa", "ar-SA"),
    ("ae", "ar-AE"),
    ("hu", "hu-HU"),
    ("cl", "es-CL"),
    ("cz", "cs-CZ"),
    ("il", "he-IL"),
    ("ua", "uk-UA"),
    ("co", "es-CO"),
    ("ar", "es-AR"),
    ("pe", "es-PE"),
    ("eg", "ar-EG"),
    ("ng", "en-NG"),
];

/// Normalize a URL storefront (`"jp"`) or numeric store header (`"143462-1,31"`) to a 2-letter code.
pub fn storefront_country_code(storefront: Option<&str>, fallback: &str) -> String {
    storefront_country(storefront, fallback)
}

/// Return the primary catalog language for a storefront from the offline table.
pub fn storefront_language(storefront: Option<&str>, fallback: &str) -> String {
    let code = storefront_country_code(storefront, "");
    if code.is_empty() {
        return fallback.to_owned();
    }
    STOREFRONT_PRIMARY_LANGUAGE
        .iter()
        .find(|(key, _)| *key == code)
        .map(|(_, language)| (*language).to_owned())
        .unwrap_or_else(|| fallback.to_owned())
}

/// Return `(language, warning)` for a storefront, flagging offline downgrades.
pub fn resolve_storefront_language(
    storefront: Option<&str>,
    fallback: &str,
) -> (String, Option<String>) {
    let code = storefront_country_code(storefront, "");
    if code.is_empty() {
        let raw = storefront.unwrap_or("");
        return (
            fallback.to_owned(),
            Some(format!(
                "unknown storefront {raw:?}; falling back to language {fallback}"
            )),
        );
    }
    match STOREFRONT_PRIMARY_LANGUAGE
        .iter()
        .find(|(key, _)| *key == code)
    {
        Some((_, language)) => ((*language).to_owned(), None),
        None => (
            fallback.to_owned(),
            Some(format!(
                "storefront {code:?} has no offline language mapping; falling back to {fallback}"
            )),
        ),
    }
}

fn as_dict(value: Option<&Value>) -> Option<&Map<String, Value>> {
    value.and_then(Value::as_object)
}

fn nested_dict<'a>(map: Option<&'a Map<String, Value>>, key: &str) -> Option<&'a Map<String, Value>> {
    map.and_then(|map| map.get(key)).and_then(Value::as_object)
}

fn list_at(value: Option<&Value>) -> &[Value] {
    match value {
        Some(Value::Array(items)) => items.as_slice(),
        _ => &[],
    }
}

fn nested_list<'a>(map: Option<&'a Map<String, Value>>, key: &str) -> &'a [Value] {
    list_at(map.and_then(|map| map.get(key)))
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().map(|v| v != 0.0).unwrap_or(true),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(map)) => !map.is_empty(),
    }
}

fn first_truthy<'a>(candidates: &[Option<&'a Value>]) -> Option<&'a Value> {
    candidates
        .iter()
        .find(|candidate| truthy(**candidate))
        .copied()
        .flatten()
}

/// Mimic Python `str(value or '')`.
fn py_str(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => number.to_string(),
        Some(Value::Bool(true)) => "True".to_owned(),
        _ => String::new(),
    }
}

/// Mimic Python `str(value or '').strip()`.
fn py_text_trimmed(value: Option<&Value>) -> String {
    if !truthy(value) {
        return String::new();
    }
    py_str(value).trim().to_owned()
}

/// Mimic Python `isinstance(value, int)` (booleans excluded).
fn py_int(value: Option<&Value>) -> Option<i64> {
    match value {
        Some(Value::Number(number)) => number.as_i64(),
        _ => None,
    }
}

fn positive_int(value: Option<&Value>) -> Option<i64> {
    match value {
        None | Some(Value::Null) | Some(Value::Bool(_)) => None,
        Some(Value::Number(number)) => {
            let int = match number.as_i64() {
                Some(int) => int,
                None => number.as_f64()?.trunc() as i64,
            };
            (int > 0).then_some(int)
        }
        Some(Value::String(text)) => text
            .trim()
            .parse::<i64>()
            .ok()
            .filter(|value| *value > 0),
        _ => None,
    }
}

fn normalize_content_rating(value: Option<&Value>) -> String {
    match value {
        Some(Value::Number(number)) => match number.as_i64() {
            Some(1) => "explicit".to_owned(),
            Some(2) => "clean".to_owned(),
            _ => String::new(),
        },
        _ => {
            let text = py_str(value).trim().to_lowercase();
            match text.as_str() {
                "explicit" | "1" => "explicit".to_owned(),
                "clean" | "cleaned" | "2" => "clean".to_owned(),
                _ => String::new(),
            }
        }
    }
}

fn rating_to_advisory(text: &str) -> i32 {
    match text.trim().to_lowercase().as_str() {
        "explicit" | "1" => 1,
        "clean" | "cleaned" | "2" => 2,
        _ => 0,
    }
}

fn parse_int_id_str(text: &str) -> i64 {
    let trimmed = text.trim();
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return 0;
    }
    trimmed
        .parse::<i64>()
        .ok()
        .filter(|value| *value > 0)
        .unwrap_or(0)
}

fn id_str(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) | Some(Value::Bool(_)) => String::new(),
        Some(Value::Number(number)) => {
            let text = number.to_string();
            if text.bytes().all(|b| b.is_ascii_digit()) && parse_int_id_str(&text) > 0 {
                text
            } else {
                String::new()
            }
        }
        Some(Value::String(text)) => {
            let trimmed = text.trim();
            if !trimmed.is_empty()
                && trimmed.bytes().all(|b| b.is_ascii_digit())
                && parse_int_id_str(trimmed) > 0
            {
                trimmed.to_owned()
            } else {
                String::new()
            }
        }
        _ => String::new(),
    }
}

/// Normalized catalog metadata for a single track or music video.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CatalogTrack {
    pub adam_id: String,
    pub title: String,
    pub track_number: Option<i64>,
    pub disc_number: Option<i64>,
    pub kind: String,
    pub artist: String,
    pub album: String,
    pub album_artist: String,
    pub release_date: String,
    pub genre: String,
    pub composer: String,
    pub track_total: Option<i64>,
    pub disc_total: Option<i64>,
    pub artwork_url: String,
    pub artwork_width: i64,
    pub artwork_height: i64,
    pub has_lyrics: bool,
    pub isrc: String,
    pub duration_ms: Option<i64>,
    pub sample_rate: Option<i64>,
    pub bit_rate: Option<i64>,
    pub playlist_index: Option<i64>,
    pub copyright: String,
    pub record_label: String,
    pub upc: String,
    pub content_rating: String,
    pub album_id: String,
    pub artist_id: String,
    pub composer_id: String,
    pub genre_id: String,
    pub storefront_id: String,
    pub album_release_date: String,
    pub artists: Vec<String>,
    pub album_artists: Vec<String>,
    pub is_compilation: bool,
    pub is_apple_digital_master: bool,
    pub album_content_rating: Option<String>,
    pub album_is_apple_digital_master: Option<bool>,
}

impl CatalogTrack {
    pub fn new(adam_id: &str) -> Self {
        Self {
            adam_id: adam_id.to_owned(),
            kind: "songs".to_owned(),
            ..Self::default()
        }
    }

    /// Four-digit release year parsed from `album_release_date` or `release_date`.
    pub fn year(&self) -> String {
        let raw = if !self.album_release_date.is_empty() {
            self.album_release_date.trim()
        } else {
            self.release_date.trim()
        };
        if raw.len() >= 4 && raw[..4].bytes().all(|b| b.is_ascii_digit()) {
            raw[..4].to_owned()
        } else {
            String::new()
        }
    }

    /// Convert this catalog entry into an AMDL-aligned `TrackMetadata` tag payload.
    pub fn to_track_metadata(
        &self,
        artwork: Option<Vec<u8>>,
        artwork_mime: &str,
        lyrics: &str,
    ) -> TrackMetadata {
        let raw_album_artist = if self.album_artist.is_empty() {
            self.artist.clone()
        } else {
            self.album_artist.clone()
        };
        let date_value = if self.album_release_date.is_empty() {
            self.release_date.clone()
        } else {
            self.album_release_date.clone()
        };
        TrackMetadata {
            title: self.title.clone(),
            artist: self.artist.clone(),
            album: self.album.clone(),
            album_artist: raw_album_artist.clone(),
            track_number: self.track_number.map(|value| value as i32),
            track_total: self.track_total.map(|value| value as i32),
            disc_number: self.disc_number.map(|value| value as i32),
            disc_total: self.disc_total.map(|value| value as i32),
            year: self.year(),
            release_date: date_value,
            genre: self.genre.clone(),
            composer: self.composer.clone(),
            lyrics: lyrics.to_owned(),
            artwork,
            artwork_mime: artwork_mime.to_owned(),
            sort_title: self.title.clone(),
            sort_artist: self.artist.clone(),
            sort_album: self.album.clone(),
            sort_album_artist: raw_album_artist,
            sort_composer: self.composer.clone(),
            copyright: self.copyright.clone(),
            publisher: self.record_label.clone(),
            performer: self.artist.clone(),
            release_time: self.release_date.clone(),
            upc: self.upc.clone(),
            isrc: self.isrc.clone(),
            artists: self.artists.clone(),
            album_artists: self.album_artists.clone(),
            compilation: self.is_compilation,
            rating: rating_to_advisory(&self.content_rating),
            catalog_id: parse_int_id_str(&self.adam_id),
            playlist_id: parse_int_id_str(&self.album_id),
            artist_id: parse_int_id_str(&self.artist_id),
            composer_id: parse_int_id_str(&self.composer_id),
            genre_id: parse_int_id_str(&self.genre_id),
            storefront_id: parse_int_id_str(&self.storefront_id),
            ..TrackMetadata::default()
        }
    }

    /// Serialize core track fields into a JSON-friendly summary dictionary.
    pub fn to_dict(&self) -> Map<String, Value> {
        let mut data = Map::new();
        data.insert("adam_id".to_owned(), Value::String(self.adam_id.clone()));
        data.insert("title".to_owned(), Value::String(self.title.clone()));
        data.insert(
            "track_number".to_owned(),
            self.track_number
                .map(|value| Value::from(value))
                .unwrap_or(Value::Null),
        );
        data.insert(
            "disc_number".to_owned(),
            self.disc_number
                .map(|value| Value::from(value))
                .unwrap_or(Value::Null),
        );
        data.insert("kind".to_owned(), Value::String(self.kind.clone()));
        put_non_empty(&mut data, "artist", &self.artist);
        put_non_empty(&mut data, "album", &self.album);
        put_non_empty(&mut data, "album_artist", &self.album_artist);
        put_non_empty(&mut data, "release_date", &self.release_date);
        put_non_empty(&mut data, "album_release_date", &self.album_release_date);
        put_non_empty(&mut data, "genre", &self.genre);
        put_non_empty(&mut data, "composer", &self.composer);
        if let Some(value) = self.track_total {
            data.insert("track_total".to_owned(), Value::from(value));
        }
        if let Some(value) = self.disc_total {
            data.insert("disc_total".to_owned(), Value::from(value));
        }
        put_non_empty(&mut data, "artwork_url", &self.artwork_url);
        if self.has_lyrics {
            data.insert("has_lyrics".to_owned(), Value::Bool(true));
        }
        put_non_empty(&mut data, "isrc", &self.isrc);
        put_non_empty(&mut data, "copyright", &self.copyright);
        put_non_empty(&mut data, "record_label", &self.record_label);
        put_non_empty(&mut data, "upc", &self.upc);
        put_non_empty(&mut data, "content_rating", &self.content_rating);
        put_non_empty(&mut data, "album_id", &self.album_id);
        put_non_empty(&mut data, "artist_id", &self.artist_id);
        if self.is_compilation {
            data.insert("is_compilation".to_owned(), Value::Bool(true));
        }
        if self.is_apple_digital_master {
            data.insert("is_apple_digital_master".to_owned(), Value::Bool(true));
        }
        if let Some(value) = self.duration_ms {
            data.insert("duration_ms".to_owned(), Value::from(value));
        }
        if let Some(value) = self.sample_rate {
            data.insert("sample_rate".to_owned(), Value::from(value));
        }
        if let Some(value) = self.bit_rate {
            data.insert("bit_rate".to_owned(), Value::from(value));
        }
        if let Some(value) = self.playlist_index {
            data.insert("playlist_index".to_owned(), Value::from(value));
        }
        data
    }
}

/// Resolved collection (album, playlist, or single track) with ordered tracks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CatalogCollection {
    pub kind: String,
    pub resource_id: String,
    pub storefront: String,
    pub title: String,
    pub tracks: Vec<CatalogTrack>,
    pub source: String,
    pub artwork_url: String,
    pub artwork_width: i64,
    pub artwork_height: i64,
}

impl CatalogCollection {
    /// Serialize collection metadata and track count into a summary dictionary.
    pub fn to_dict(&self) -> Map<String, Value> {
        let mut data = Map::new();
        data.insert("kind".to_owned(), Value::String(self.kind.clone()));
        data.insert("id".to_owned(), Value::String(self.resource_id.clone()));
        data.insert(
            "storefront".to_owned(),
            Value::String(self.storefront.clone()),
        );
        data.insert("title".to_owned(), Value::String(self.title.clone()));
        data.insert(
            "catalog_source".to_owned(),
            Value::String(self.source.clone()),
        );
        data.insert(
            "total_tracks".to_owned(),
            Value::from(self.tracks.len() as u64),
        );
        if !self.artwork_url.is_empty() {
            data.insert(
                "artwork_url".to_owned(),
                Value::String(self.artwork_url.clone()),
            );
        }
        data
    }
}

fn put_non_empty(data: &mut Map<String, Value>, key: &str, value: &str) {
    if !value.is_empty() {
        data.insert(key.to_owned(), Value::String(value.to_owned()));
    }
}

fn encode_component(text: &str) -> String {
    let mut out = String::new();
    for &byte in text.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-' | b'~' | b',' => {
                out.push(byte as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// Merge comma-separated query tokens (e.g. `include=albums,artists`) into `url`.
pub fn ensure_query_csv_tokens(url: &str, tokens_by_key: &[(&str, &[&str])]) -> String {
    let (without_fragment, fragment) = match url.split_once('#') {
        Some((before, fragment)) => (before, Some(fragment)),
        None => (url, None),
    };
    let (base, query) = match without_fragment.split_once('?') {
        Some((base, query)) => (base, query),
        None => (without_fragment, ""),
    };
    let mut updated: Vec<(String, String)> = Vec::new();
    let mut seen_keys: BTreeSet<String> = BTreeSet::new();
    for (key, value) in parse_query(query) {
        if let Some((_, tokens)) = tokens_by_key.iter().find(|(name, _)| *name == key) {
            seen_keys.insert(key.clone());
            let mut existing: Vec<String> = value
                .split(',')
                .map(|token| token.trim().to_owned())
                .filter(|token| !token.is_empty())
                .collect();
            for token in tokens.iter() {
                if !existing.iter().any(|item| item == token) {
                    existing.push((*token).to_owned());
                }
            }
            updated.push((key, existing.join(",")));
        } else {
            updated.push((key, value));
        }
    }
    for (key, tokens) in tokens_by_key {
        if !seen_keys.contains(*key) && !tokens.is_empty() {
            updated.push(((*key).to_owned(), tokens.join(",")));
        }
    }
    let encoded = updated
        .iter()
        .map(|(key, value)| {
            format!(
                "{}={}",
                encode_component(key),
                encode_component(value)
            )
        })
        .collect::<Vec<_>>()
        .join("&");
    let mut out = base.to_owned();
    if !encoded.is_empty() {
        out.push('?');
        out.push_str(&encoded);
    }
    if let Some(fragment) = fragment {
        out.push('#');
        out.push_str(fragment);
    }
    out
}

fn amp_headers(developer_token: &str) -> BTreeMap<String, String> {
    let mut headers = BTreeMap::new();
    headers.insert(
        "Authorization".to_owned(),
        format!("Bearer {developer_token}"),
    );
    headers.insert("Origin".to_owned(), AMP_WEB.to_owned());
    headers.insert("Accept".to_owned(), "application/json".to_owned());
    headers
}

fn accept_json_headers() -> BTreeMap<String, String> {
    let mut headers = BTreeMap::new();
    headers.insert("Accept".to_owned(), "application/json".to_owned());
    headers
}

fn http_get_json<H: HttpGet>(
    http: &H,
    url: &str,
    headers: &BTreeMap<String, String>,
    what: &str,
) -> Result<Value> {
    let response: HttpResponse = http
        .get(url, headers, None)
        .map_err(|error| Error::new(format!("{what}: {error}")))?;
    if response.status != 200 {
        return Err(Error::new(format!("{what} HTTP {}", response.status)));
    }
    serde_json::from_slice(&response.body)
        .map_err(|_| Error::new(format!("{what} returned invalid JSON")))
}

fn extract_amp_artist_names(items: &[Value]) -> Vec<String> {
    let mut names = Vec::new();
    for item in items {
        let attrs = as_dict(item.get("attributes"));
        let name = py_text_trimmed(attrs.and_then(|attrs| attrs.get("name")));
        if !name.is_empty() {
            names.push(name);
        }
    }
    names
}

/// Parse a single AMP catalog track entry into a normalized `CatalogTrack`.
pub fn parse_amp_track_entry(
    entry: &Value,
    collection_attrs: Option<&Map<String, Value>>,
    collection_id: &str,
    collection_artists: &[String],
) -> Option<CatalogTrack> {
    let entry_map = entry.as_object()?;
    let attrs = nested_dict(Some(entry_map), "attributes");
    let parent = collection_attrs;
    let rels = nested_dict(Some(entry_map), "relationships");
    let albums_data = nested_list(nested_dict(rels, "albums"), "data");
    let first_album = albums_data.first().and_then(Value::as_object);
    let first_album_attrs = nested_dict(first_album, "attributes");
    let first_album_rels = nested_dict(first_album, "relationships");
    let first_album_artists_data = nested_list(nested_dict(first_album_rels, "artists"), "data");
    let artists_data = nested_list(nested_dict(rels, "artists"), "data");
    let first_artist = artists_data.first().and_then(Value::as_object);

    let play_params = nested_dict(attrs, "playParams");
    let candidate_id = first_truthy(&[
        play_params.and_then(|params| params.get("catalogId")),
        entry_map.get("id"),
        play_params.and_then(|params| params.get("id")),
    ])?;
    let adam_id = py_str(Some(candidate_id)).trim().to_owned();
    if adam_id.is_empty() || !adam_id.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let raw_track = attrs.and_then(|attrs| attrs.get("trackNumber"));
    let raw_disc = attrs.and_then(|attrs| attrs.get("discNumber"));
    let raw_track_total = match parent.and_then(|parent| parent.get("trackCount")) {
        Some(value) if !value.is_null() => Some(value),
        _ => first_album_attrs.and_then(|attrs| attrs.get("trackCount")),
    };
    let raw_genres = first_truthy(&[
        attrs.and_then(|attrs| attrs.get("genreNames")),
        parent.and_then(|parent| parent.get("genreNames")),
        first_album_attrs.and_then(|attrs| attrs.get("genreNames")),
    ]);
    let mut genre = String::new();
    if let Some(Value::Array(genres)) = raw_genres {
        for item in genres {
            if let Value::String(text) = item {
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    genre = trimmed.to_owned();
                    break;
                }
            }
        }
    }
    let mut art = nested_dict(attrs, "artwork");
    let parent_art = {
        let from_parent = nested_dict(parent, "artwork");
        if from_parent.map(|map| !map.is_empty()).unwrap_or(false) {
            from_parent
        } else {
            nested_dict(first_album_attrs, "artwork")
        }
    };
    let art_has_url = art
        .and_then(|map| map.get("url"))
        .map(|value| truthy(Some(value)))
        .unwrap_or(false);
    if !art_has_url {
        if let Some(parent_art) = parent_art {
            if !parent_art.is_empty() {
                art = Some(parent_art);
            }
        }
    }
    let art_url = py_str(art.and_then(|map| map.get("url")));
    let art_w = py_int(art.and_then(|map| map.get("width"))).unwrap_or(0);
    let art_h = py_int(art.and_then(|map| map.get("height"))).unwrap_or(0);

    let is_compilation = match parent.and_then(|parent| parent.get("isCompilation")) {
        Some(value) => truthy(Some(value)),
        None => truthy(first_album_attrs.and_then(|attrs| attrs.get("isCompilation"))),
    };
    let track_artists = extract_amp_artist_names(artists_data);
    let album_artists = if is_compilation {
        Vec::new()
    } else if !collection_artists.is_empty() {
        collection_artists.to_vec()
    } else {
        extract_amp_artist_names(first_album_artists_data)
    };

    let album_id = if !collection_id.is_empty() {
        collection_id.to_owned()
    } else {
        py_str(first_album.and_then(|album| album.get("id")))
    }
    .trim()
    .to_owned();
    let artist_id = py_text_trimmed(first_artist.and_then(|artist| artist.get("id")));
    let album_release_date = py_str(first_truthy(&[
        parent.and_then(|parent| parent.get("releaseDate")),
        first_album_attrs.and_then(|attrs| attrs.get("releaseDate")),
    ]));
    let copyright_text = py_str(first_truthy(&[
        parent.and_then(|parent| parent.get("copyright")),
        first_album_attrs.and_then(|attrs| attrs.get("copyright")),
        attrs.and_then(|attrs| attrs.get("copyright")),
    ]));
    let record_label = py_str(first_truthy(&[
        parent.and_then(|parent| parent.get("recordLabel")),
        first_album_attrs.and_then(|attrs| attrs.get("recordLabel")),
        attrs.and_then(|attrs| attrs.get("recordLabel")),
    ]));
    let upc = py_str(first_truthy(&[
        parent.and_then(|parent| parent.get("upc")),
        first_album_attrs.and_then(|attrs| attrs.get("upc")),
        attrs.and_then(|attrs| attrs.get("upc")),
    ]));
    let track_is_master = truthy(attrs.and_then(|attrs| attrs.get("isAppleDigitalMaster")))
        || truthy(attrs.and_then(|attrs| attrs.get("isMasteredForItunes")));
    let album_attrs = if parent.map(|map| !map.is_empty()).unwrap_or(false) {
        parent
    } else {
        first_album_attrs
    };
    let album_content_rating = album_attrs
        .filter(|map| !map.is_empty())
        .map(|attrs| normalize_content_rating(attrs.get("contentRating")));
    let album_is_master = album_attrs.filter(|map| !map.is_empty()).map(|attrs| {
        truthy(attrs.get("isMasteredForItunes")) || truthy(attrs.get("isAppleDigitalMaster"))
    });

    Some(CatalogTrack {
        adam_id,
        title: py_str(attrs.and_then(|attrs| attrs.get("name"))),
        track_number: py_int(raw_track),
        disc_number: py_int(raw_disc),
        kind: match first_truthy(&[entry_map.get("type")]) {
            Some(value) => py_str(Some(value)),
            None => "songs".to_owned(),
        },
        artist: py_str(first_truthy(&[
            attrs.and_then(|attrs| attrs.get("artistName")),
            parent.and_then(|parent| parent.get("artistName")),
            first_album_attrs.and_then(|attrs| attrs.get("artistName")),
        ])),
        album: py_str(first_truthy(&[
            attrs.and_then(|attrs| attrs.get("albumName")),
            parent.and_then(|parent| parent.get("name")),
            first_album_attrs.and_then(|attrs| attrs.get("name")),
        ])),
        album_artist: py_str(first_truthy(&[
            attrs.and_then(|attrs| attrs.get("albumArtistName")),
            parent.and_then(|parent| parent.get("artistName")),
            first_album_attrs.and_then(|attrs| attrs.get("artistName")),
            attrs.and_then(|attrs| attrs.get("artistName")),
        ])),
        release_date: py_str(first_truthy(&[
            attrs.and_then(|attrs| attrs.get("releaseDate")),
            parent.and_then(|parent| parent.get("releaseDate")),
            first_album_attrs.and_then(|attrs| attrs.get("releaseDate")),
        ])),
        genre,
        composer: py_str(attrs.and_then(|attrs| attrs.get("composerName"))),
        track_total: py_int(raw_track_total),
        disc_total: None,
        artwork_url: art_url,
        artwork_width: art_w,
        artwork_height: art_h,
        has_lyrics: truthy(attrs.and_then(|attrs| attrs.get("hasLyrics")))
            || truthy(attrs.and_then(|attrs| attrs.get("hasTimeSyncedLyrics"))),
        isrc: py_str(attrs.and_then(|attrs| attrs.get("isrc"))),
        duration_ms: positive_int(attrs.and_then(|attrs| attrs.get("durationInMillis"))),
        sample_rate: None,
        bit_rate: None,
        playlist_index: None,
        copyright: copyright_text,
        record_label,
        upc,
        content_rating: normalize_content_rating(
            attrs.and_then(|attrs| attrs.get("contentRating")),
        ),
        album_id,
        artist_id,
        composer_id: String::new(),
        genre_id: String::new(),
        storefront_id: String::new(),
        album_release_date,
        artists: track_artists,
        album_artists,
        is_compilation,
        is_apple_digital_master: track_is_master,
        album_content_rating,
        album_is_apple_digital_master: album_is_master,
    })
}

/// Fetch ordered album or playlist tracks from the AMP web catalog API.
pub fn fetch_amp_catalog_tracks<H: HttpGet>(
    http: &H,
    kind: &str,
    resource_id: &str,
    storefront: Option<&str>,
    developer_token: &str,
    max_pages: usize,
) -> Result<CatalogCollection> {
    let collection_path = match kind {
        "album" => "albums",
        "playlist" => "playlists",
        _ => return Err(Error::new("unsupported catalog collection kind")),
    };
    let sf = storefront_country_code(storefront, "us");
    let base_url = AMP_CATALOG_URL
        .replace("{storefront}", &sf)
        .replace("{collection}", collection_path)
        .replace("{resource_id}", resource_id);
    let url = if kind == "album" {
        ensure_query_csv_tokens(
            &base_url,
            &[
                ("include", &["tracks", "artists"]),
                ("include[songs]", &["artists"]),
            ],
        )
    } else {
        ensure_query_csv_tokens(
            &base_url,
            &[
                ("include", &["tracks"]),
                ("include[songs]", &["albums", "artists"]),
            ],
        )
    };
    let headers = amp_headers(developer_token);
    let doc = http_get_json(http, &url, &headers, "amp catalog")?;
    let data = list_at(doc.get("data"));
    let Some(root_item) = data.first().and_then(Value::as_object) else {
        return Err(Error::new("amp catalog returned no collection data"));
    };
    let root_attrs = nested_dict(Some(root_item), "attributes");
    let title = py_str(root_attrs.and_then(|attrs| attrs.get("name")));
    let relationships = nested_dict(Some(root_item), "relationships");
    let tracks_rel = nested_dict(relationships, "tracks");
    let root_album_id = if kind == "album" {
        let raw = py_str(root_item.get("id"));
        let raw = if raw.is_empty() { resource_id } else { raw.as_str() };
        raw.trim().to_owned()
    } else {
        String::new()
    };
    let root_is_compilation =
        kind == "album" && truthy(root_attrs.and_then(|attrs| attrs.get("isCompilation")));
    let root_album_artists = if kind == "album" && !root_is_compilation {
        extract_amp_artist_names(nested_list(nested_dict(relationships, "artists"), "data"))
    } else {
        Vec::new()
    };
    let collection_fallback = if kind == "album" { root_attrs } else { None };
    let mut tracks: Vec<CatalogTrack> = Vec::new();
    for item in nested_list(tracks_rel, "data") {
        if let Some(parsed) = parse_amp_track_entry(
            item,
            collection_fallback,
            &root_album_id,
            &root_album_artists,
        ) {
            tracks.push(parsed);
        }
    }
    let mut next_path = tracks_rel.and_then(|rel| rel.get("next")).cloned();
    let page_tokens: &[&str] = if kind == "album" {
        &["artists"]
    } else {
        &["albums", "artists"]
    };
    let page_include: [(&str, &[&str]); 1] = [("include", page_tokens)];
    let base_host = format!("{AMP_API_HOST}/");
    let mut pages = 1usize;
    while let Some(Value::String(raw_next)) = next_path.as_ref() {
        if raw_next.is_empty() || pages >= max_pages {
            break;
        }
        let next_url = ensure_query_csv_tokens(
            &join_media_url(&base_host, raw_next),
            &page_include,
        );
        let page_doc = http_get_json(http, &next_url, &headers, "amp catalog page")?;
        for item in list_at(page_doc.get("data")) {
            if let Some(parsed) = parse_amp_track_entry(
                item,
                collection_fallback,
                &root_album_id,
                &root_album_artists,
            ) {
                tracks.push(parsed);
            }
        }
        next_path = page_doc.get("next").cloned();
        pages += 1;
    }
    if tracks.is_empty() {
        return Err(Error::new("catalog collection contains no playable tracks"));
    }
    if kind == "album" {
        let max_disc = tracks
            .iter()
            .map(|track| track.disc_number.unwrap_or(0))
            .max()
            .unwrap_or(0);
        let mut per_disc_max: BTreeMap<i64, i64> = BTreeMap::new();
        let mut per_disc_count: BTreeMap<i64, i64> = BTreeMap::new();
        for track in &tracks {
            let disc = track.disc_number.filter(|value| *value != 0).unwrap_or(1);
            *per_disc_count.entry(disc).or_insert(0) += 1;
            let existing = per_disc_max.get(&disc).copied().unwrap_or(0);
            let track_number = track.track_number.filter(|value| *value != 0).unwrap_or(0);
            per_disc_max.insert(disc, existing.max(track_number));
        }
        for (disc, count) in &per_disc_count {
            let existing = per_disc_max.get(disc).copied().unwrap_or(0);
            per_disc_max.insert(*disc, existing.max(*count));
        }
        let total_tracks = tracks.len() as i64;
        for track in &mut tracks {
            let disc = track.disc_number.filter(|value| *value != 0).unwrap_or(1);
            let track_total = if max_disc > 1 {
                per_disc_max
                    .get(&disc)
                    .copied()
                    .filter(|value| *value != 0)
                    .or_else(|| track.track_total.filter(|value| *value != 0))
                    .unwrap_or(total_tracks)
            } else {
                track
                    .track_total
                    .filter(|value| *value != 0)
                    .or_else(|| per_disc_max.get(&disc).copied().filter(|value| *value != 0))
                    .unwrap_or(total_tracks)
            };
            let disc_total = track
                .disc_total
                .filter(|value| *value != 0)
                .or(if max_disc > 0 { Some(max_disc) } else { None });
            if Some(track_total) != track.track_total || disc_total != track.disc_total {
                track.track_total = Some(track_total);
                track.disc_total = disc_total;
            }
        }
    }
    let root_art = nested_dict(root_attrs, "artwork");
    let art_url = py_str(root_art.and_then(|art| art.get("url")));
    let art_w = py_int(root_art.and_then(|art| art.get("width"))).unwrap_or(0);
    let art_h = py_int(root_art.and_then(|art| art.get("height"))).unwrap_or(0);
    Ok(CatalogCollection {
        kind: kind.to_owned(),
        resource_id: resource_id.to_owned(),
        storefront: sf,
        title,
        tracks,
        source: "amp-catalog".to_owned(),
        artwork_url: art_url,
        artwork_width: art_w,
        artwork_height: art_h,
    })
}

/// Return `(artist_name, artist_id)` for an artist catalog id.
pub fn fetch_amp_artist_info<H: HttpGet>(
    http: &H,
    resource_id: &str,
    storefront: Option<&str>,
    developer_token: &str,
) -> Result<(String, String)> {
    let sf = storefront_country_code(storefront, "us");
    let url = AMP_ARTIST_URL
        .replace("{storefront}", &sf)
        .replace("{resource_id}", resource_id);
    let headers = amp_headers(developer_token);
    let doc = http_get_json(http, &url, &headers, "amp artist")?;
    let data = list_at(doc.get("data"));
    let Some(first) = data.first().and_then(Value::as_object) else {
        return Err(Error::new("amp artist returned no artist data"));
    };
    let attrs = nested_dict(Some(first), "attributes");
    let name = py_str(attrs.and_then(|attrs| attrs.get("name")));
    let artist_id = match first_truthy(&[first.get("id")]) {
        Some(value) => py_str(Some(value)),
        None => resource_id.to_owned(),
    };
    Ok((name, artist_id))
}

fn iter_amp_paged<H: HttpGet>(
    http: &H,
    url: &str,
    headers: &BTreeMap<String, String>,
    kind: &str,
    resource_id: &str,
    max_pages: usize,
) -> Result<Vec<Value>> {
    let mut items: Vec<Value> = Vec::new();
    let mut next_url: Option<String> = Some(url.to_owned());
    let mut pages = 0usize;
    let base_host = format!("{AMP_API_HOST}/");
    while let Some(current) = next_url.take() {
        if current.is_empty() || pages >= max_pages {
            break;
        }
        let doc = http_get_json(
            http,
            &current,
            headers,
            &format!("amp {kind} page"),
        )?;
        items.extend(list_at(doc.get("data")).iter().cloned());
        next_url = match doc.get("next") {
            Some(Value::String(raw_next)) if !raw_next.is_empty() => {
                Some(join_media_url(&base_host, raw_next))
            }
            _ => None,
        };
        pages += 1;
    }
    let _ = resource_id;
    Ok(items)
}

/// Return `[(album_id, album_name, release_date)]` for an artist, oldest first.
pub fn fetch_amp_artist_albums<H: HttpGet>(
    http: &H,
    resource_id: &str,
    storefront: Option<&str>,
    developer_token: &str,
    max_pages: usize,
) -> Result<Vec<(String, String, String)>> {
    let sf = storefront_country_code(storefront, "us");
    let url = AMP_ARTIST_ALBUMS_URL
        .replace("{storefront}", &sf)
        .replace("{resource_id}", resource_id);
    let headers = amp_headers(developer_token);
    let mut albums: Vec<(String, String, String)> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for item in iter_amp_paged(http, &url, &headers, "artist", resource_id, max_pages)? {
        let Some(map) = item.as_object() else {
            continue;
        };
        let attrs = nested_dict(Some(map), "attributes");
        let play_params = nested_dict(attrs, "playParams");
        let album_id = py_str(first_truthy(&[
            map.get("id"),
            play_params.and_then(|params| params.get("catalogId")),
        ]));
        if album_id.is_empty()
            || !album_id.bytes().all(|byte| byte.is_ascii_digit())
            || seen.contains(&album_id)
        {
            continue;
        }
        seen.insert(album_id.clone());
        albums.push((
            album_id,
            py_str(attrs.and_then(|attrs| attrs.get("name"))),
            py_str(attrs.and_then(|attrs| attrs.get("releaseDate"))),
        ));
    }
    albums.sort_by_key(|row| {
        if row.2.is_empty() {
            "9999".to_owned()
        } else {
            row.2.clone()
        }
    });
    Ok(albums)
}

/// Return `CatalogTrack` entries for an artist participating-songs catalog.
pub fn fetch_amp_artist_songs<H: HttpGet>(
    http: &H,
    resource_id: &str,
    storefront: Option<&str>,
    developer_token: &str,
    max_pages: usize,
) -> Result<Vec<CatalogTrack>> {
    let sf = storefront_country_code(storefront, "us");
    let base = AMP_ARTIST_SONGS_URL
        .replace("{storefront}", &sf)
        .replace("{resource_id}", resource_id);
    let url = ensure_query_csv_tokens(&base, &[("include", &["albums", "artists"])]);
    let headers = amp_headers(developer_token);
    let mut tracks: Vec<CatalogTrack> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for item in iter_amp_paged(http, &url, &headers, "artist", resource_id, max_pages)? {
        if let Some(parsed) = parse_amp_track_entry(&item, None, "", &[]) {
            if seen.insert(parsed.adam_id.clone()) {
                tracks.push(parsed);
            }
        }
    }
    Ok(tracks)
}

/// Resolve an artist page into an ordered collection of its albums or songs.
pub fn fetch_amp_artist_collection<H: HttpGet>(
    http: &H,
    resource_id: &str,
    storefront: Option<&str>,
    developer_token: &str,
    include_songs: bool,
    max_albums: usize,
    max_pages: usize,
) -> Result<CatalogCollection> {
    let sf = storefront_country_code(storefront, "us");
    let (artist_name, _artist_id) =
        fetch_amp_artist_info(http, resource_id, storefront, developer_token)?;
    let mut tracks: Vec<CatalogTrack> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut skipped_albums = 0usize;
    let (collected, source) = if include_songs {
        (
            fetch_amp_artist_songs(
                http,
                resource_id,
                storefront,
                developer_token,
                max_pages,
            )?,
            "amp-artist-songs",
        )
    } else {
        let mut collected: Vec<CatalogTrack> = Vec::new();
        let albums = fetch_amp_artist_albums(
            http,
            resource_id,
            storefront,
            developer_token,
            max_pages,
        )?;
        for (album_id, _album_name, _release) in albums.iter().take(max_albums) {
            match fetch_amp_catalog_tracks(
                http,
                "album",
                album_id,
                storefront,
                developer_token,
                20,
            ) {
                Ok(album) => collected.extend(album.tracks),
                Err(_) => skipped_albums += 1,
            }
        }
        (collected, "amp-artist")
    };
    for track in collected {
        if seen.insert(track.adam_id.clone()) {
            tracks.push(track);
        }
    }
    if tracks.is_empty() {
        let mut message = "artist catalog contains no playable tracks".to_owned();
        if skipped_albums > 0 {
            message.push_str(&format!(" ({skipped_albums} album(s) skipped)"));
        }
        return Err(Error::new(message));
    }
    Ok(CatalogCollection {
        kind: "artist".to_owned(),
        resource_id: resource_id.to_owned(),
        storefront: sf,
        title: if artist_name.is_empty() {
            format!("artist {resource_id}")
        } else {
            artist_name
        },
        tracks,
        source: source.to_owned(),
        artwork_url: String::new(),
        artwork_width: 0,
        artwork_height: 0,
    })
}

/// Resolve an `isrc:<CODE>` input via the AMP catalog ISRC filter.
pub fn search_isrc<H: HttpGet>(
    http: &H,
    resource_id: &str,
    storefront: Option<&str>,
    developer_token: &str,
    max_pages: usize,
) -> Result<CatalogCollection> {
    let sf = storefront_country_code(storefront, "us");
    let mut code = resource_id.trim().to_uppercase();
    if code.to_lowercase().starts_with("isrc:") {
        code = code[5..].to_owned();
    }
    let base = AMP_ISRC_URL.replace("{storefront}", &sf);
    let url = format!("{base}?filter[isrc]={code}&limit=50&include=albums,artists");
    let headers = amp_headers(developer_token);
    let mut tracks: Vec<CatalogTrack> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for item in iter_amp_paged(http, &url, &headers, "isrc", &code, max_pages)? {
        if let Some(parsed) = parse_amp_track_entry(&item, None, "", &[]) {
            if seen.insert(parsed.adam_id.clone()) {
                tracks.push(parsed);
            }
        }
    }
    if tracks.is_empty() {
        return Err(Error::new(format!("no catalog result for ISRC {code}")));
    }
    Ok(CatalogCollection {
        kind: "isrc".to_owned(),
        resource_id: code.clone(),
        storefront: sf,
        title: format!("ISRC {code}"),
        tracks,
        source: "amp-isrc".to_owned(),
        artwork_url: String::new(),
        artwork_width: 0,
        artwork_height: 0,
    })
}

/// Fallback public album track lookup via the unauthenticated lookup API.
pub fn fetch_itunes_lookup_tracks<H: HttpGet>(
    http: &H,
    album_id: &str,
    storefront: Option<&str>,
) -> Result<CatalogCollection> {
    let sf = storefront_country_code(storefront, "us");
    let url = ITUNES_LOOKUP_URL
        .replace("{resource_id}", album_id)
        .replace("{storefront}", &sf);
    let headers = accept_json_headers();
    let doc = http_get_json(http, &url, &headers, "lookup API")?;
    let results = match doc.get("results") {
        Some(Value::Array(items)) if !items.is_empty() => items.as_slice(),
        _ => return Err(Error::new("lookup API returned no results")),
    };
    let mut title = String::new();
    let mut collection_artist = String::new();
    let mut collection_artwork = String::new();
    let mut collection_release_date = String::new();
    let mut collection_track_count: Option<i64> = None;
    let mut collection_copyright = String::new();
    let mut collection_content_rating = String::new();
    let mut collection_id = album_id.to_owned();
    let mut indexed: Vec<((i64, i64, usize), CatalogTrack)> = Vec::new();
    for (pos, row) in results.iter().enumerate() {
        let Some(row_map) = row.as_object() else {
            continue;
        };
        let wrapper = row_map.get("wrapperType").and_then(Value::as_str);
        if wrapper == Some("collection") {
            if title.is_empty() {
                title = py_str(row_map.get("collectionName"));
            }
            if collection_artist.is_empty() {
                collection_artist = py_str(row_map.get("artistName"));
            }
            if collection_artwork.is_empty() {
                collection_artwork = py_str(first_truthy(&[
                    row_map.get("artworkUrl100"),
                    row_map.get("artworkUrl60"),
                ]));
            }
            if collection_release_date.is_empty() {
                collection_release_date = py_str(row_map.get("releaseDate"));
            }
            if collection_copyright.is_empty() {
                collection_copyright = py_str(row_map.get("copyright"));
            }
            if collection_content_rating.is_empty() {
                collection_content_rating =
                    normalize_content_rating(row_map.get("collectionExplicitness"));
            }
            if let Some(collection_value) = row_map.get("collectionId") {
                if !collection_value.is_null()
                    && py_str(Some(collection_value))
                        .bytes()
                        .all(|byte| byte.is_ascii_digit())
                {
                    collection_id = py_str(Some(collection_value));
                }
            }
            if collection_track_count.is_none() {
                collection_track_count = py_int(row_map.get("trackCount"));
            }
            continue;
        }
        if wrapper != Some("track") {
            continue;
        }
        let raw_id = row_map.get("trackId");
        let Some(raw_id) = raw_id.filter(|value| {
            !value.is_null()
                && py_str(Some(value))
                    .bytes()
                    .all(|byte| byte.is_ascii_digit())
        }) else {
            continue;
        };
        let disc_num = py_int(row_map.get("discNumber"));
        let track_num = py_int(row_map.get("trackNumber"));
        let raw_track_count = row_map.get("trackCount");
        let raw_disc_count = row_map.get("discCount");
        let track_tot = py_int(raw_track_count).or(collection_track_count);
        let disc_tot = py_int(raw_disc_count);
        let kind_str = if row_map.get("kind").and_then(Value::as_str) == Some("music-video") {
            "music-videos"
        } else {
            "songs"
        };
        let raw_col_id = row_map.get("collectionId");
        let raw_art_id = row_map.get("artistId");
        let album_id_value = raw_col_id
            .and_then(|value| {
                let text = py_str(Some(value));
                (!text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit()))
                    .then_some(text)
            })
            .unwrap_or_else(|| collection_id.clone());
        let artist_id_value = raw_art_id
            .and_then(|value| {
                let text = py_str(Some(value));
                (!text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit()))
                    .then_some(text)
            })
            .unwrap_or_default();
        let key = (
            disc_num.filter(|v| *v != 0).unwrap_or(1),
            track_num
                .filter(|v| *v != 0)
                .unwrap_or(pos as i64 + 1),
            pos,
        );
        indexed.push((
            key,
            CatalogTrack {
                adam_id: py_str(Some(raw_id)),
                title: py_str(row_map.get("trackName")),
                track_number: track_num,
                disc_number: disc_num,
                kind: kind_str.to_owned(),
                artist: py_str(first_truthy(&[
                    row_map.get("artistName"),
                    Some(&Value::String(collection_artist.clone())),
                ])),
                album: py_str(first_truthy(&[
                    row_map.get("collectionName"),
                    Some(&Value::String(title.clone())),
                ])),
                album_artist: py_str(first_truthy(&[
                    row_map.get("collectionArtistName"),
                    Some(&Value::String(collection_artist.clone())),
                    row_map.get("artistName"),
                ])),
                release_date: py_str(first_truthy(&[
                    row_map.get("releaseDate"),
                    Some(&Value::String(collection_release_date.clone())),
                ])),
                album_release_date: collection_release_date.clone(),
                genre: py_str(row_map.get("primaryGenreName")),
                track_total: track_tot,
                disc_total: disc_tot,
                artwork_url: py_str(first_truthy(&[
                    row_map.get("artworkUrl100"),
                    row_map.get("artworkUrl60"),
                    Some(&Value::String(collection_artwork.clone())),
                ])),
                duration_ms: positive_int(row_map.get("trackTimeMillis")),
                copyright: py_str(first_truthy(&[
                    row_map.get("copyright"),
                    Some(&Value::String(collection_copyright.clone())),
                ])),
                content_rating: normalize_content_rating(row_map.get("trackExplicitness")),
                album_id: album_id_value,
                artist_id: artist_id_value,
                album_content_rating: Some(collection_content_rating.clone()),
                album_is_apple_digital_master: Some(false),
                ..CatalogTrack::default()
            },
        ));
    }
    indexed.sort_by_key(|(key, _)| *key);
    let tracks: Vec<CatalogTrack> = indexed.into_iter().map(|(_, track)| track).collect();
    if tracks.is_empty() {
        return Err(Error::new("lookup API returned no tracks for album"));
    }
    Ok(CatalogCollection {
        kind: "album".to_owned(),
        resource_id: album_id.to_owned(),
        storefront: sf,
        title,
        tracks,
        source: "itunes-lookup".to_owned(),
        artwork_url: String::new(),
        artwork_width: 0,
        artwork_height: 0,
    })
}

fn ensure_token<H: HttpGet>(
    http: &H,
    token: &mut Option<String>,
    get_developer_token: Option<&dyn Fn() -> Option<String>>,
) -> Option<String> {
    if token.is_none() {
        let acquired = match get_developer_token {
            Some(callback) => callback(),
            None => scrape_developer_token(http).ok(),
        };
        *token = acquired.filter(|value| !value.is_empty());
    }
    token.clone()
}

/// Resolve album/playlist/artist/ISRC tracks via the AMP catalog API (album fallback).
pub fn resolve_catalog_tracks<H: HttpGet>(
    http: &H,
    kind: &str,
    resource_id: &str,
    storefront: Option<&str>,
    developer_token: Option<&str>,
    get_developer_token: Option<&dyn Fn() -> Option<String>>,
) -> Result<(CatalogCollection, Option<String>)> {
    let mut token: Option<String> = developer_token
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    if kind == "artist" {
        let active = ensure_token(http, &mut token, get_developer_token);
        let Some(active) = active else {
            return Err(Error::new("artist catalog requires a developer token"));
        };
        let collection = fetch_amp_artist_collection(
            http,
            resource_id,
            storefront,
            &active,
            false,
            100,
            20,
        )?;
        return Ok((collection, token));
    }
    if kind == "isrc" {
        let active = ensure_token(http, &mut token, get_developer_token);
        let Some(active) = active else {
            return Err(Error::new("ISRC lookup requires a developer token"));
        };
        let collection = search_isrc(http, resource_id, storefront, &active, 5)?;
        return Ok((collection, token));
    }
    let amp_result = (|| -> Result<CatalogCollection> {
        let active = ensure_token(http, &mut token, get_developer_token);
        let Some(active) = active else {
            return Err(Error::new(format!(
                "{kind} catalog requires a developer token"
            )));
        };
        fetch_amp_catalog_tracks(http, kind, resource_id, storefront, &active, 20)
    })();
    let amp_error = match amp_result {
        Ok(collection) => return Ok((collection, token)),
        Err(error) if kind != "album" => return Err(error),
        Err(error) => error.to_string(),
    };
    match fetch_itunes_lookup_tracks(http, resource_id, storefront) {
        Ok(collection) => Ok((collection, token)),
        Err(fallback_error) => Err(Error::new(format!(
            "failed to resolve album catalog (AMP API: {amp_error}; lookup fallback: {fallback_error})"
        ))),
    }
}

/// Fetch single-song metadata and artwork template from the AMP web catalog API.
pub fn fetch_amp_song_metadata<H: HttpGet>(
    http: &H,
    adam_id: &str,
    storefront: Option<&str>,
    developer_token: &str,
) -> Result<CatalogTrack> {
    let sf = storefront_country_code(storefront, "us");
    let base = AMP_SONG_URL
        .replace("{storefront}", &sf)
        .replace("{adam_id}", adam_id);
    let url = ensure_query_csv_tokens(&base, &[("include", &["albums", "artists"])]);
    let headers = amp_headers(developer_token);
    let doc = http_get_json(http, &url, &headers, "amp song catalog")?;
    let data = list_at(doc.get("data"));
    let Some(first) = data.first() else {
        return Err(Error::new("amp song catalog returned no data"));
    };
    parse_amp_track_entry(first, None, "", &[])
        .ok_or_else(|| Error::new("amp song catalog entry missing numeric id"))
}

/// Fallback public single-song lookup via the unauthenticated lookup API.
pub fn fetch_itunes_lookup_song_metadata<H: HttpGet>(
    http: &H,
    adam_id: &str,
    storefront: Option<&str>,
) -> Result<CatalogTrack> {
    let sf = storefront_country_code(storefront, "us");
    let url = ITUNES_LOOKUP_URL
        .replace("{resource_id}", adam_id)
        .replace("{storefront}", &sf);
    let headers = accept_json_headers();
    let doc = http_get_json(http, &url, &headers, "lookup song API")?;
    let Some(Value::Array(results)) = doc.get("results") else {
        return Err(Error::new("lookup song API returned no results"));
    };
    let mut collection_copyright = String::new();
    for row in results {
        if let Some(row_map) = row.as_object() {
            if row_map.get("wrapperType").and_then(Value::as_str) == Some("collection")
                && truthy(row_map.get("copyright"))
            {
                collection_copyright = py_str(row_map.get("copyright"));
                break;
            }
        }
    }
    for row in results {
        let Some(row_map) = row.as_object() else {
            continue;
        };
        if row_map.get("wrapperType").and_then(Value::as_str) != Some("track") {
            continue;
        }
        let Some(raw_id) = row_map.get("trackId").filter(|value| {
            !value.is_null()
                && py_str(Some(value))
                    .bytes()
                    .all(|byte| byte.is_ascii_digit())
        }) else {
            continue;
        };
        let raw_col_id = row_map.get("collectionId");
        let raw_art_id = row_map.get("artistId");
        let num_text = |value: Option<&Value>| -> String {
            value
                .map(|item| {
                    let text = py_str(Some(item));
                    if !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit()) {
                        text
                    } else {
                        String::new()
                    }
                })
                .unwrap_or_default()
        };
        let album_content_rating = match row_map.get("collectionExplicitness") {
            Some(value) if !value.is_null() => Some(normalize_content_rating(Some(value))),
            _ => None,
        };
        return Ok(CatalogTrack {
            adam_id: py_str(Some(raw_id)),
            title: py_str(row_map.get("trackName")),
            track_number: py_int(row_map.get("trackNumber")),
            disc_number: py_int(row_map.get("discNumber")),
            kind: if row_map.get("kind").and_then(Value::as_str) == Some("music-video") {
                "music-videos".to_owned()
            } else {
                "songs".to_owned()
            },
            artist: py_str(row_map.get("artistName")),
            album: py_str(row_map.get("collectionName")),
            album_artist: py_str(first_truthy(&[
                row_map.get("collectionArtistName"),
                row_map.get("artistName"),
            ])),
            release_date: py_str(row_map.get("releaseDate")),
            genre: py_str(row_map.get("primaryGenreName")),
            track_total: py_int(row_map.get("trackCount")),
            disc_total: py_int(row_map.get("discCount")),
            artwork_url: py_str(first_truthy(&[
                row_map.get("artworkUrl100"),
                row_map.get("artworkUrl60"),
            ])),
            duration_ms: positive_int(row_map.get("trackTimeMillis")),
            copyright: py_str(first_truthy(&[
                row_map.get("copyright"),
                Some(&Value::String(collection_copyright.clone())),
            ])),
            content_rating: normalize_content_rating(row_map.get("trackExplicitness")),
            album_id: num_text(raw_col_id),
            artist_id: num_text(raw_art_id),
            album_content_rating,
            ..CatalogTrack::default()
        });
    }
    Err(Error::new("lookup song API returned no track row"))
}

/// Best-effort single-song metadata lookup (AMP catalog -> public lookup -> None).
pub fn resolve_song_metadata<H: HttpGet>(
    http: &H,
    adam_id: &str,
    storefront: Option<&str>,
    developer_token: Option<&str>,
    get_developer_token: Option<&dyn Fn() -> Option<String>>,
) -> (Option<CatalogTrack>, Option<String>) {
    let mut token: Option<String> = developer_token
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    let amp_result = (|| -> Result<CatalogTrack> {
        let active = ensure_token(http, &mut token, get_developer_token);
        let Some(active) = active else {
            return Err(Error::new("song catalog requires a developer token"));
        };
        fetch_amp_song_metadata(http, adam_id, storefront, &active)
    })();
    if let Ok(track) = amp_result {
        return (Some(track), token);
    }
    match fetch_itunes_lookup_song_metadata(http, adam_id, storefront) {
        Ok(track) => (Some(track), token),
        Err(_) => (None, token),
    }
}

/// Extract fallback metadata from a subPlaybackDispatch plist document.
pub fn extract_dispatch_metadata(document: Option<&Value>, adam_id: &str) -> Option<CatalogTrack> {
    let document = document.and_then(Value::as_object)?;
    let items = document.get("songList");
    let item: &Map<String, Value> = match items {
        Some(Value::Array(entries)) => match entries.first().and_then(Value::as_object) {
            Some(first) => first,
            None => document,
        },
        _ => document,
    };
    let empty_map: Map<String, Value> = Map::new();
    let mut meta: &Map<String, Value> = match item.get("metadata") {
        Some(Value::Object(map)) => map,
        _ => &empty_map,
    };
    let mut asset_art_url = String::new();
    if meta.is_empty() {
        for asset in list_at(item.get("assets")) {
            let Some(asset_map) = asset.as_object() else {
                continue;
            };
            if let Some(Value::Object(asset_meta)) = asset_map.get("metadata") {
                if !asset_meta.is_empty() {
                    meta = asset_meta;
                    asset_art_url = py_text_trimmed(asset_map.get("artworkURL"));
                    break;
                }
            }
        }
    }
    if meta.is_empty() {
        return None;
    }
    let title = py_text_trimmed(first_truthy(&[
        meta.get("itemName"),
        meta.get("songName"),
        meta.get("name"),
    ]));
    let artist = py_text_trimmed(meta.get("artistName"));
    let album = py_text_trimmed(first_truthy(&[
        meta.get("playlistName"),
        meta.get("collectionName"),
        meta.get("albumName"),
    ]));
    let artist_fallback = Value::String(artist.clone());
    let album_artist = py_text_trimmed(first_truthy(&[
        meta.get("playlistArtistName"),
        meta.get("albumArtistName"),
        Some(&artist_fallback),
    ]));
    let genre = py_text_trimmed(meta.get("genre"));
    let composer = py_text_trimmed(meta.get("composerName"));
    let release_date = py_text_trimmed(first_truthy(&[
        meta.get("releaseDate"),
        meta.get("year"),
    ]));
    let raw_track = meta.get("trackNumber");
    let raw_track_count = meta.get("trackCount");
    let raw_disc = meta.get("discNumber");
    let raw_disc_count = meta.get("discCount");
    let duration_ms = positive_int(first_truthy(&[
        meta.get("duration"),
        meta.get("durationInMillis"),
    ]));
    let sample_rate = positive_int(meta.get("sampleRate"));
    let bit_rate = positive_int(first_truthy(&[
        meta.get("bitRate"),
        meta.get("bit-rate"),
    ]));
    let asset_art_fallback = Value::String(asset_art_url);
    let art_url = py_text_trimmed(first_truthy(&[
        item.get("artworkURL"),
        meta.get("artworkURL"),
        Some(&asset_art_fallback),
    ]));
    let copyright_text = py_text_trimmed(meta.get("copyright"));
    let record_label = py_text_trimmed(first_truthy(&[
        meta.get("recordLabel"),
        meta.get("publisher"),
    ]));
    let upc = py_text_trimmed(meta.get("upc"));
    let isrc = py_text_trimmed(meta.get("isrc"));
    let explicit_value = match meta.get("explicit") {
        Some(value) if !value.is_null() => Some(value),
        _ => meta.get("contentRating"),
    };
    let content_rating = normalize_content_rating(explicit_value);
    let album_id = id_str(first_truthy(&[
        meta.get("playlistId"),
        meta.get("collectionId"),
    ]));
    let artist_id = id_str(meta.get("artistId"));
    let composer_id = id_str(meta.get("composerId"));
    let genre_id = id_str(meta.get("genreId"));
    let storefront_id = id_str(first_truthy(&[
        meta.get("s"),
        meta.get("storefrontId"),
    ]));
    let is_compilation = truthy(meta.get("compilation"));
    let significant = !title.is_empty()
        || !artist.is_empty()
        || !album.is_empty()
        || !release_date.is_empty()
        || truthy(raw_track)
        || !art_url.is_empty()
        || duration_ms.is_some()
        || sample_rate.is_some()
        || !copyright_text.is_empty()
        || !album_id.is_empty();
    if !significant {
        return None;
    }
    let resolved_adam_id = if adam_id.is_empty() {
        py_str(item.get("songId"))
    } else {
        adam_id.to_owned()
    };
    Some(CatalogTrack {
        adam_id: resolved_adam_id,
        title,
        track_number: py_int(raw_track),
        disc_number: py_int(raw_disc),
        kind: "songs".to_owned(),
        artist,
        album,
        album_artist,
        release_date,
        genre,
        composer,
        track_total: py_int(raw_track_count),
        disc_total: py_int(raw_disc_count),
        artwork_url: art_url,
        artwork_width: 0,
        artwork_height: 0,
        has_lyrics: false,
        isrc,
        duration_ms,
        sample_rate,
        bit_rate,
        playlist_index: None,
        copyright: copyright_text,
        record_label,
        upc,
        content_rating,
        album_id,
        artist_id,
        composer_id,
        genre_id,
        storefront_id,
        album_release_date: String::new(),
        artists: Vec::new(),
        album_artists: Vec::new(),
        is_compilation,
        is_apple_digital_master: false,
        album_content_rating: None,
        album_is_apple_digital_master: None,
    })
}

