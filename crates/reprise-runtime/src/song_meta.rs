//! Track metadata resolution and enrichment.
//!
//! Ports hiro `runtime.py`'s `_extract_track_title` / `_resolve_song_meta` /
//! `_resolve_song_meta_uncached` / `_prepare_media_metadata` /
//! `_ensure_amp_lyrics_tokens` (AGPL-3.0-only) plus the module-level
//! `_merge_catalog_tracks` / `_enrich_track_metadata` helpers.

use std::collections::BTreeMap;

use reprise_auth::live::artwork::{
    cover_cache, fetch_artwork_cached, ArtworkOptions, ArtworkSize,
};
use reprise_auth::live::catalog::{resolve_song_metadata, storefront_country_code, CatalogTrack};
use reprise_auth::live::lyrics::{fetch_amp_lyrics, render_lyrics};
use reprise_auth::live::token::{
    acquire_amp_tokens, AmpTokens, BUNDLE_ID, BUNDLE_VERSION, CLIENT_ID,
};
use reprise_crypto::mp4::TrackMetadata;
use reprise_net::error::Result;
use reprise_net::http::{HttpAll, HttpError, HttpResponse};
use reprise_net::log::get_logger;
use reprise_net::tokens::scrape_developer_token;
use reprise_net::urls::StoreLink;
use serde_json::{Map, Value};

use crate::media_outputs::{media_outputs_from_flags, MediaOutputs};
use crate::port;
use crate::run_context::{lock_mutex, RunContext};
use crate::runtime::Runtime;
use crate::session::update_session_amp_tokens;

/// Adapter exposing `&dyn HttpAll` as a concrete generic HTTP client (hiro
/// passes the raw http client to `scrape_developer_token`).
pub struct RefHttp<'a>(pub &'a dyn HttpAll);

impl reprise_net::http::HttpGet for RefHttp<'_> {
    fn get(
        &self,
        url: &str,
        headers: &BTreeMap<String, String>,
        range: Option<(u64, u64)>,
    ) -> std::result::Result<HttpResponse, HttpError> {
        self.0.get(url, headers, range)
    }
}

/// hiro `_extract_track_title`: first non-blank `itemName`/`songName`/`name`/
/// `title` across the song-list item's metadata, the item, and the document.
pub fn extract_track_title(doc: Option<&Value>) -> String {
    let Some(doc) = doc.and_then(Value::as_object) else {
        return String::new();
    };
    let item: &Map<String, Value> = match doc.get("songList") {
        Some(Value::Array(entries)) => match entries.first().and_then(Value::as_object) {
            Some(first) => first,
            None => doc,
        },
        _ => doc,
    };
    let empty_meta: Map<String, Value> = Map::new();
    let meta: &Map<String, Value> = item
        .get("metadata")
        .and_then(Value::as_object)
        .unwrap_or(&empty_meta);
    for container in [meta, item, doc] {
        for key in ["itemName", "songName", "name", "title"] {
            if let Some(text) = container.get(key).and_then(Value::as_str) {
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    return trimmed.to_owned();
                }
            }
        }
    }
    String::new()
}

fn first_str(primary: &str, fallback: &str) -> String {
    if primary.is_empty() {
        fallback.to_owned()
    } else {
        primary.to_owned()
    }
}

fn first_option<T: Copy>(primary: Option<T>, fallback: Option<T>) -> Option<T> {
    primary.or(fallback)
}

fn first_bool(primary: bool, fallback: bool) -> bool {
    primary || fallback
}

fn first_vec(primary: &[String], fallback: &[String]) -> Vec<String> {
    if primary.is_empty() {
        fallback.to_owned()
    } else {
        primary.to_owned()
    }
}

/// hiro `_merge_catalog_tracks`: field-wise coalesce of the resolved catalog
/// track (primary) and the dispatch document metadata (fallback).
pub fn merge_catalog_tracks(
    primary: Option<&CatalogTrack>,
    fallback: Option<&CatalogTrack>,
) -> Option<CatalogTrack> {
    let Some(primary) = primary else {
        return fallback.cloned();
    };
    let Some(fallback) = fallback else {
        return Some(primary.clone());
    };
    let is_compilation = first_bool(primary.is_compilation, fallback.is_compilation);
    Some(CatalogTrack {
        adam_id: first_str(&primary.adam_id, &fallback.adam_id),
        title: first_str(&primary.title, &fallback.title),
        track_number: first_option(primary.track_number, fallback.track_number),
        disc_number: first_option(primary.disc_number, fallback.disc_number),
        kind: first_str(&primary.kind, &fallback.kind),
        artist: first_str(&primary.artist, &fallback.artist),
        album: first_str(&primary.album, &fallback.album),
        album_artist: first_str(&primary.album_artist, &fallback.album_artist),
        release_date: first_str(&primary.release_date, &fallback.release_date),
        genre: first_str(&primary.genre, &fallback.genre),
        composer: first_str(&primary.composer, &fallback.composer),
        track_total: first_option(primary.track_total, fallback.track_total),
        disc_total: first_option(primary.disc_total, fallback.disc_total),
        artwork_url: first_str(&primary.artwork_url, &fallback.artwork_url),
        artwork_width: if primary.artwork_width != 0 {
            primary.artwork_width
        } else {
            fallback.artwork_width
        },
        artwork_height: if primary.artwork_height != 0 {
            primary.artwork_height
        } else {
            fallback.artwork_height
        },
        has_lyrics: first_bool(primary.has_lyrics, fallback.has_lyrics),
        isrc: first_str(&primary.isrc, &fallback.isrc),
        duration_ms: first_option(primary.duration_ms, fallback.duration_ms),
        sample_rate: first_option(primary.sample_rate, fallback.sample_rate),
        bit_rate: first_option(primary.bit_rate, fallback.bit_rate),
        playlist_index: first_option(primary.playlist_index, fallback.playlist_index),
        copyright: first_str(&primary.copyright, &fallback.copyright),
        record_label: first_str(&primary.record_label, &fallback.record_label),
        upc: first_str(&primary.upc, &fallback.upc),
        content_rating: first_str(&primary.content_rating, &fallback.content_rating),
        album_id: first_str(&primary.album_id, &fallback.album_id),
        artist_id: first_str(&primary.artist_id, &fallback.artist_id),
        composer_id: first_str(&primary.composer_id, &fallback.composer_id),
        genre_id: first_str(&primary.genre_id, &fallback.genre_id),
        storefront_id: first_str(&primary.storefront_id, &fallback.storefront_id),
        album_release_date: first_str(&primary.album_release_date, &fallback.album_release_date),
        artists: first_vec(&primary.artists, &fallback.artists),
        album_artists: if is_compilation {
            Vec::new()
        } else {
            first_vec(&primary.album_artists, &fallback.album_artists)
        },
        is_compilation,
        is_apple_digital_master: first_bool(
            primary.is_apple_digital_master,
            fallback.is_apple_digital_master,
        ),
        album_content_rating: primary
            .album_content_rating
            .clone()
            .or_else(|| fallback.album_content_rating.clone()),
        album_is_apple_digital_master: first_option(
            primary.album_is_apple_digital_master,
            fallback.album_is_apple_digital_master,
        ),
    })
}

fn is_positive_digit_id(raw: &str) -> bool {
    !raw.is_empty() && raw.bytes().all(|b| b.is_ascii_digit()) && raw.parse::<i64>().unwrap_or(0) > 0
}

/// hiro `_enrich_track_metadata`: fill the extended AMDL-aligned tag fields
/// that catalog and dispatch data can supply.
pub fn enrich_track_metadata(
    meta: Option<&TrackMetadata>,
    track: Option<&CatalogTrack>,
    adam_id: &str,
) -> Option<TrackMetadata> {
    let mut meta = meta.cloned()?;
    let mut updated = false;
    if let Some(track) = track {
        if !track.isrc.is_empty() && meta.isrc.is_empty() {
            meta.isrc = track.isrc.clone();
            updated = true;
        }
        if !track.copyright.is_empty() && meta.copyright.is_empty() {
            meta.copyright = track.copyright.clone();
            updated = true;
        }
        if !track.record_label.is_empty() && meta.publisher.is_empty() {
            meta.publisher = track.record_label.clone();
            updated = true;
        }
        if !track.upc.is_empty() && meta.upc.is_empty() {
            meta.upc = track.upc.clone();
            updated = true;
        }
        if !track.artists.is_empty() && meta.artists.is_empty() {
            meta.artists = track.artists.clone();
            updated = true;
        }
        if !track.album_artists.is_empty() && meta.album_artists.is_empty() {
            meta.album_artists = track.album_artists.clone();
            updated = true;
        }
        if track.is_compilation && !meta.compilation {
            meta.compilation = true;
            updated = true;
        }
        if !track.content_rating.is_empty() && meta.rating == 0 {
            let lowered = track.content_rating.to_lowercase();
            let rating = if matches!(lowered.as_str(), "explicit" | "1") {
                1
            } else if matches!(lowered.as_str(), "clean" | "cleaned" | "2") {
                2
            } else {
                0
            };
            if rating != 0 {
                meta.rating = rating;
                updated = true;
            }
        }
        for (field, raw_id) in [
            ("playlist_id", &track.album_id),
            ("artist_id", &track.artist_id),
            ("composer_id", &track.composer_id),
            ("genre_id", &track.genre_id),
            ("storefront_id", &track.storefront_id),
        ] {
            let current = match field {
                "playlist_id" => meta.playlist_id,
                "artist_id" => meta.artist_id,
                "composer_id" => meta.composer_id,
                "genre_id" => meta.genre_id,
                "storefront_id" => meta.storefront_id,
                _ => 0,
            };
            if current == 0 && is_positive_digit_id(raw_id) {
                let parsed = raw_id.parse::<i64>().unwrap_or(0);
                match field {
                    "playlist_id" => meta.playlist_id = parsed,
                    "artist_id" => meta.artist_id = parsed,
                    "composer_id" => meta.composer_id = parsed,
                    "genre_id" => meta.genre_id = parsed,
                    "storefront_id" => meta.storefront_id = parsed,
                    _ => {}
                }
                updated = true;
            }
        }
        if !track.release_date.is_empty() && meta.release_time.is_empty() {
            meta.release_time = track.release_date.clone();
            updated = true;
        }
    }
    for (field, value) in [
        ("sort_title", meta.title.clone()),
        ("sort_artist", meta.artist.clone()),
        ("sort_album", meta.album.clone()),
        (
            "sort_album_artist",
            if meta.album_artist.is_empty() {
                meta.artist.clone()
            } else {
                meta.album_artist.clone()
            },
        ),
        ("sort_composer", meta.composer.clone()),
        ("performer", meta.artist.clone()),
        ("release_time", meta.release_date.clone()),
    ] {
        if value.is_empty() {
            continue;
        }
        let current = match field {
            "sort_title" => &meta.sort_title,
            "sort_artist" => &meta.sort_artist,
            "sort_album" => &meta.sort_album,
            "sort_album_artist" => &meta.sort_album_artist,
            "sort_composer" => &meta.sort_composer,
            "performer" => &meta.performer,
            "release_time" => &meta.release_time,
            _ => unreachable!(),
        };
        // hiro skips fields already set by the track-derived updates above.
        if !current.is_empty() || (field == "release_time" && !meta.release_time.is_empty()) {
            continue;
        }
        match field {
            "sort_title" => meta.sort_title = value,
            "sort_artist" => meta.sort_artist = value,
            "sort_album" => meta.sort_album = value,
            "sort_album_artist" => meta.sort_album_artist = value,
            "sort_composer" => meta.sort_composer = value,
            "performer" => meta.performer = value,
            "release_time" => meta.release_time = value,
            _ => {}
        }
        updated = true;
    }
    if meta.catalog_id == 0 && is_positive_digit_id(adam_id) {
        meta.catalog_id = adam_id.parse::<i64>().unwrap_or(0);
        updated = true;
    }
    // hiro: `if not updates: return meta; return replace(meta, **updates)` —
    // both branches yield the same enriched value.
    let _ = updated;
    Some(meta)
}

/// hiro `_prepare_media_metadata`'s returned dict (artwork/lyrics status for
/// the result payload and sidecar writers).
#[derive(Debug, Clone)]
pub struct MediaMetaInfo {
    pub metadata_applied: bool,
    pub artwork_embedded: bool,
    pub artwork_bytes: Option<Vec<u8>>,
    pub artwork_mime: String,
    pub artwork_url: String,
    pub lyrics_status: String,
    pub lyrics_ttml: String,
    pub lyrics_format: String,
}

/// Keyword arguments of hiro `_prepare_media_metadata`.
pub struct PrepareMediaMetadataOptions<'a> {
    pub link: &'a StoreLink,
    pub adam_id: &'a str,
    pub embed_metadata: bool,
    pub outputs: Option<MediaOutputs>,
    pub artwork_size: i64,
    pub artwork_format: &'a str,
}

impl Runtime {
    /// Resolve song metadata once per `(storefront, adam_id)` (hiro
    /// `_resolve_song_meta`; sequential runs need no in-flight coalescing).
    pub fn resolve_song_meta(
        &self,
        ctx: &RunContext,
        link: &StoreLink,
        adam_id: &str,
    ) -> Option<CatalogTrack> {
        let storefront = resolve_storefront(ctx, link);
        let key = format!("{storefront}:{adam_id}");
        {
            let guard = lock_mutex(&ctx.meta_cache);
            if let Some(cached) = guard.get(&key) {
                return cached.clone();
            }
        }
        let result = self.resolve_song_meta_uncached(ctx, link, adam_id);
        lock_mutex(&ctx.meta_cache).insert(key, result.clone());
        result
    }

    fn resolve_song_meta_uncached(
        &self,
        ctx: &RunContext,
        link: &StoreLink,
        adam_id: &str,
    ) -> Option<CatalogTrack> {
        let storefront = resolve_storefront(ctx, link);
        // hiro saves/restores the auth clock offset around the lookup so a
        // failed scrape cannot leave the clock skewed.
        let saved_offset = self.clock.offset();
        let dev_token = lock_mutex(&ctx.session_core).developer_token.clone();
        let get_dev_token = || -> Option<String> {
            scrape_developer_token(&RefHttp(&self.http)).ok()
        };
        let (track, token) = resolve_song_metadata(
            &ctx.traced_http,
            adam_id,
            Some(&storefront),
            dev_token.as_deref(),
            Some(&get_dev_token),
        );
        if let Some(token) = token.filter(|value| !value.is_empty()) {
            lock_mutex(&ctx.session_core).developer_token = Some(token);
        }
        self.clock.set_offset(saved_offset);
        track
    }

    /// Ensure AMP lyrics tokens are available (hiro
    /// `_ensure_amp_lyrics_tokens`). Returns
    /// `(developer_token, media_user_token, skip_reason)`.
    pub fn ensure_amp_lyrics_tokens(
        &self,
        ctx: &RunContext,
        force_refresh: bool,
    ) -> (Option<String>, Option<String>, Option<String>) {
        if !force_refresh {
            // 先在显式作用域内取出缓存令牌并放锁：`if let` scrutinee 里的临时
            // MutexGuard 会活到整个 if-let 体结束，体内再加同一把锁会自死锁。
            let cached_mut = {
                let core = lock_mutex(&ctx.session_core);
                core.media_user_token
                    .clone()
                    .filter(|value| !value.is_empty())
            };
            if let Some(existing) = cached_mut {
                let mut dev_tok = {
                    let core = lock_mutex(&ctx.session_core);
                    core.api_token.clone().or_else(|| core.developer_token.clone())
                };
                if dev_tok.as_deref().map(str::is_empty).unwrap_or(true) {
                    let saved_offset = self.clock.offset();
                    match scrape_developer_token(&RefHttp(&self.http)) {
                        Ok(token) => {
                            lock_mutex(&ctx.session_core).developer_token =
                                Some(token.clone());
                            dev_tok = Some(token);
                        }
                        Err(_) => dev_tok = None,
                    }
                    self.clock.set_offset(saved_offset);
                }
                return (dev_tok, Some(existing), None);
            }
            if lock_mutex(&ctx.session_core).amp_token_attempted {
                let (reason, dev_tok) = {
                    let core = lock_mutex(&ctx.session_core);
                    (
                        core.amp_token_error
                            .clone()
                            .unwrap_or_else(|| "unavailable".to_owned()),
                        core.developer_token.clone(),
                    )
                };
                return (
                    dev_tok,
                    None,
                    Some(format!(
                        "skipped: requires Media-User-Token ({reason})"
                    )),
                );
            }
        }

        lock_mutex(&ctx.session_core).amp_token_attempted = true;
        // hiro's `acquire_amp_tokens(..., open_sap=...)` opens a SAP session
        // when the client has no signer yet; the token chain signs its requests.
        let opened: Result<()> = if !ctx.client.has_sap() {
            port::open_sap_via_port(&self.http, &ctx.client, "android").map(|sap| {
                ctx.client.set_sap(Box::new(sap));
            })
        } else {
            Ok(())
        };
        let session = lock_mutex(&ctx.session_core).session.clone();
        let tokens: reprise_crypto::Result<AmpTokens> = match opened {
            Ok(()) => acquire_amp_tokens(
                &ctx.client,
                &session,
                Some(self.clock.now()),
                CLIENT_ID,
                1,
                BUNDLE_ID,
                BUNDLE_VERSION,
            ),
            Err(error) => Err(reprise_crypto::Error::new(error.to_string())),
        };
        match tokens {
            Ok(tokens) => {
                {
                    let mut core = lock_mutex(&ctx.session_core);
                    core.api_token = Some(tokens.api_token.clone());
                    core.developer_token = Some(tokens.api_token.clone());
                    core.media_user_token = Some(tokens.media_user_token.clone());
                    core.media_user_token_source = Some("live".to_owned());
                    core.amp_token_error = None;
                }
                let session_file = lock_mutex(&ctx.session_core).session_file_path.clone();
                if let Some(session_file) = session_file {
                    let _ = update_session_amp_tokens(
                        &session_file.to_string_lossy(),
                        &tokens.media_user_token,
                        Some(&tokens.api_token),
                        tokens.api_token_expires_at,
                        tokens.acquired_at,
                    );
                }
                (
                    Some(tokens.api_token),
                    Some(tokens.media_user_token),
                    None,
                )
            }
            Err(error) => {
                let reason = error.to_string();
                let dev_tok = {
                    let mut core = lock_mutex(&ctx.session_core);
                    core.amp_token_error = Some(reason.clone());
                    if force_refresh {
                        core.media_user_token = None;
                        core.media_user_token_source = None;
                    }
                    core.developer_token.clone()
                };
                (
                    dev_tok,
                    None,
                    Some(format!(
                        "skipped: requires Media-User-Token ({reason})"
                    )),
                )
            }
        }
    }

    /// Fetch artwork/lyrics and build the embedded [`TrackMetadata`] plus the
    /// status dict consumed by the result payload and sidecar writers (hiro
    /// `_prepare_media_metadata`).
    pub fn prepare_media_metadata(
        &self,
        ctx: &RunContext,
        track: Option<&CatalogTrack>,
        options: &PrepareMediaMetadataOptions<'_>,
    ) -> (Option<TrackMetadata>, MediaMetaInfo) {
        let outputs = media_outputs_from_flags(options.outputs, ctx.save_sidecars);
        let fetch_lyrics = outputs.needs_lyrics();
        if !options.embed_metadata && !outputs.needs_artwork() && !fetch_lyrics {
            return (
                None,
                MediaMetaInfo {
                    metadata_applied: false,
                    artwork_embedded: false,
                    artwork_bytes: None,
                    artwork_mime: String::new(),
                    artwork_url: String::new(),
                    lyrics_status: "disabled".to_owned(),
                    lyrics_ttml: String::new(),
                    lyrics_format: String::new(),
                },
            );
        }

        let mut artwork_bytes: Option<Vec<u8>> = None;
        let mut artwork_mime = String::new();
        if outputs.needs_artwork() {
            if let Some(track) = track.filter(|track| !track.artwork_url.is_empty()) {
                let artwork_options = ArtworkOptions {
                    size: ArtworkSize::Pixels(options.artwork_size),
                    max_width: track.artwork_width,
                    max_height: track.artwork_height,
                    ..ArtworkOptions::default()
                };
                match fetch_artwork_cached(
                    cover_cache(),
                    &ctx.traced_http,
                    &track.artwork_url,
                    &artwork_options,
                ) {
                    Ok(Some((bytes, mime))) => {
                        artwork_bytes = Some(bytes);
                        artwork_mime = mime;
                    }
                    Ok(None) => {}
                    Err(error) => {
                        get_logger("runtime")
                            .warning(&format!(
                                "artwork fetch failed (id={}): {}",
                                options.adam_id, error
                            ));
                    }
                }
            }
        }

        let mut lyrics_text = String::new();
        let mut lyrics_ttml = String::new();
        let mut lyrics_format = ctx.lyrics_format.clone();
        if lyrics_format.is_empty() {
            lyrics_format = "plain".to_owned();
        }
        let mut lyrics_status = "disabled".to_owned();
        if fetch_lyrics {
            let (dev_tok, mut_token, skip_reason) = self.ensure_amp_lyrics_tokens(ctx, false);
            let used_cached_token = lock_mutex(&ctx.session_core)
                .media_user_token_source
                .as_deref()
                == Some("cache");
            match (dev_tok, mut_token) {
                (Some(_dev), Some(_mut)) => {
                    let storefront = resolve_storefront(ctx, options.link);
                    let mut lyric_doc = match fetch_amp_lyrics(
                        &ctx.traced_http,
                        options.adam_id,
                        Some(&storefront),
                        &_dev,
                        &_mut,
                    ) {
                        Ok(None) => {
                            let session_storefront = storefront_country_code(
                                Some(&lock_mutex(&ctx.session_core).session.storefront),
                                "",
                            );
                            if !session_storefront.is_empty() && session_storefront != storefront {
                                fetch_amp_lyrics(
                                    &ctx.traced_http,
                                    options.adam_id,
                                    Some(&session_storefront),
                                    &_dev,
                                    &_mut,
                                )
                            } else {
                                Ok(None)
                            }
                        }
                        other => other,
                    };
                    // hiro retries once with refreshed tokens when the cached
                    // media-user token was rejected mid-flight. reprised errors
                    // carry no type, so any failure triggers the refresh when a
                    // cached token was used (hiro scopes this to FpsError).
                    if lyric_doc.is_err() && used_cached_token {
                        let stale = {
                            let core = lock_mutex(&ctx.session_core);
                            core.media_user_token_source.as_deref() == Some("cache")
                                && core.media_user_token.as_deref() == Some(_mut.as_str())
                        };
                        let (dev_tok2, mut2, skip_reason2) =
                            self.ensure_amp_lyrics_tokens(ctx, stale);
                        match (dev_tok2, mut2) {
                            (Some(dev2), Some(mut2)) => {
                                lyric_doc = fetch_amp_lyrics(
                                    &ctx.traced_http,
                                    options.adam_id,
                                    Some(&storefront),
                                    &dev2,
                                    &mut2,
                                );
                                if let Err(error) = &lyric_doc {
                                    lyrics_status = format!("skipped: {error}");
                                }
                            }
                            _ => {
                                lyric_doc = Ok(None);
                                lyrics_status = skip_reason2.unwrap_or_else(|| {
                                    format!(
                                        "skipped: {}",
                                        lyric_doc
                                            .as_ref()
                                            .err()
                                            .map(|e| e.to_string())
                                            .unwrap_or_default()
                                    )
                                });
                            }
                        }
                    }
                    if lyrics_status == "disabled" {
                        match lyric_doc {
                            Ok(Some(doc)) => {
                                if !doc.ttml.is_empty() {
                                    lyrics_ttml = doc.ttml.clone();
                                    if outputs.embed_lyrics {
                                        lyrics_text =
                                            render_lyrics(&doc.ttml, &lyrics_format, true, true)
                                                .unwrap_or_else(|_| doc.plain.clone());
                                        lyrics_status = if lyrics_text.is_empty() {
                                            "unavailable".to_owned()
                                        } else {
                                            "embedded".to_owned()
                                        };
                                    } else {
                                        lyrics_status = "fetched".to_owned();
                                    }
                                } else {
                                    lyrics_status = "unavailable".to_owned();
                                }
                            }
                            Ok(None) => {
                                lyrics_status = "unavailable".to_owned();
                            }
                            Err(error) => {
                                if lyrics_status == "disabled" {
                                    lyrics_status = format!("skipped: {error}");
                                }
                            }
                        }
                    }
                }
                (_, Some(_)) => {
                    lyrics_status = "skipped: missing developer token".to_owned();
                }
                _ => {
                    lyrics_status = skip_reason.unwrap_or_else(|| {
                        "skipped: requires Media-User-Token".to_owned()
                    });
                }
            }
        }

        let embedded_artwork = if outputs.embed_artwork {
            artwork_bytes.clone()
        } else {
            None
        };
        let mut media_meta: Option<TrackMetadata> = None;
        if options.embed_metadata {
            if let Some(track) = track {
                media_meta = Some(track.to_track_metadata(
                    embedded_artwork.clone(),
                    if embedded_artwork.is_some() {
                        &artwork_mime
                    } else {
                        ""
                    },
                    &lyrics_text,
                ));
            }
        }
        if media_meta.is_none() && (embedded_artwork.is_some() || !lyrics_text.is_empty()) {
            media_meta = Some(TrackMetadata {
                artwork: embedded_artwork.clone(),
                artwork_mime: if embedded_artwork.is_some() {
                    artwork_mime.clone()
                } else {
                    String::new()
                },
                lyrics: lyrics_text.clone(),
                ..TrackMetadata::default()
            });
        }
        if let Some(meta) = &media_meta {
            if meta.is_empty() {
                media_meta = None;
            }
        }
        let metadata_applied =
            media_meta.is_some() && options.embed_metadata && track.is_some();
        (
            media_meta,
            MediaMetaInfo {
                metadata_applied,
                artwork_embedded: embedded_artwork.is_some(),
                artwork_bytes,
                artwork_mime,
                artwork_url: track.map(|track| track.artwork_url.clone()).unwrap_or_default(),
                lyrics_status,
                lyrics_ttml,
                lyrics_format,
            },
        )
    }
}

/// hiro's `link.storefront or storefront_country_code(session.storefront)`.
pub fn resolve_storefront(ctx: &RunContext, link: &StoreLink) -> String {
    link.storefront
        .as_deref()
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            storefront_country_code(Some(&lock_mutex(&ctx.session_core).session.storefront), "")
        })
}