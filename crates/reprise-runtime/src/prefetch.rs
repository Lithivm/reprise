//! Stream prefetch orchestration.
//!
//! Ports hiro `runtime.py`'s `_prefetch_track_stream` and
//! `_prefetch_dir_group_tags` (AGPL-3.0-only). 预取在不下载 segment 的前提下
//! 解析曲目流变体（dispatch → master → variant），供后续执行复用 doc/variant，
//! 并为多曲目目录组预解析共享的 `(codec, quality)` 标签。
//!
//! B2 阶段：顺序探测（hiro 的 ThreadPoolExecutor 并发在 B3 随 scoped 线程
//! 落地）；单个曲目探测失败按 best-effort 跳过（错误在主执行路径浮现）。

use std::collections::{BTreeMap, HashMap};

use reprise_auth::live::catalog::CatalogTrack;
use reprise_auth::live::token::{
    request_developer_token, request_media_user_token, request_master_playlist,
};
use reprise_crypto::m3u8::{parse_master, Variant};
use reprise_net::classic::{extract_classic_assets, select_classic_asset};
use reprise_net::dispatch::{
    dispatch_hls_playlist_url, dispatch_playlist_url, format_dispatch_failure,
    is_amd_clock_retryable,
};
use reprise_net::error::{Error, Result};
use reprise_net::http::{HttpGet, HttpResponse};
use reprise_net::log::get_logger;
use reprise_net::pipeline::join_media_url;
use reprise_net::track::quality_candidates;
use reprise_net::urls::{
    select_collection_stream_tags, stream_template_rank, stream_template_tags, StoreLink,
};

use crate::run_context::{lock_mutex, RunContext};
use crate::runtime::Runtime;
use crate::session::classify_session_failure;
use crate::single_track::{PrefetchedTrack, TrackError};

// ---------------------------------------------------------------------------
// 单曲目流预取
// ---------------------------------------------------------------------------

/// [`Runtime::prefetch_track_stream`] 的关键字参数包。
pub struct PrefetchTrackOptions<'a> {
    pub link: &'a StoreLink,
    pub adam_id: &'a str,
    /// hiro 默认 `'alac'`。
    pub quality: &'a str,
    pub quality_priority: &'a [String],
    /// hiro 默认 `'best'`。
    pub video_quality: &'a str,
}

/// hiro `_select_from_master`：按候选链从 master playlist 选择变体（不下载）。
fn select_from_master(
    http: &dyn HttpGet,
    master_url: &str,
    headers: &BTreeMap<String, String>,
    candidates: &[String],
) -> Result<(String, usize, Variant, String)> {
    let response: HttpResponse = http
        .get(master_url, headers, None)
        .map_err(|error| Error::new(error.to_string()))?;
    if response.status != 200 {
        return Err(Error::new(format!(
            "master playlist HTTP {}",
            response.status
        )));
    }
    let text = String::from_utf8_lossy(&response.body);
    let master = parse_master(&text).map_err(|error| Error::new(error.to_string()))?;
    let mut last_error: Option<Error> = None;
    for (index, candidate) in candidates.iter().enumerate() {
        match master.by_quality(candidate) {
            Ok(Some(variant)) => {
                let url = join_media_url(master_url, &variant.uri);
                return Ok((candidate.clone(), index, variant.clone(), url));
            }
            Ok(None) => {}
            Err(error) => last_error = Some(Error::new(error.to_string())),
        }
    }
    if let Some(error) = last_error {
        return Err(error);
    }
    let last = candidates.last().map(String::as_str).unwrap_or("");
    Err(Error::new(format!(
        "no variant matches the requested quality: {last}"
    )))
}

impl Runtime {
    /// hiro `_prefetch_track_stream`：解析曲目流变体（不下载 segment）供后续复用。
    ///
    /// subplayback：dispatch（AMD clock 重试一次 + 会话过期处理）→ classic
    /// 早退（doc + 资产标签）或 master/variant 选择；enhanced-hls：dev/media
    /// token → master playlist → variant 选择（clock offset 保护）。
    pub fn prefetch_track_stream(
        &self,
        ctx: &mut RunContext,
        options: &PrefetchTrackOptions<'_>,
    ) -> std::result::Result<PrefetchedTrack, TrackError> {
        let log = get_logger("runtime");
        let priority: Vec<&str> = options.quality_priority.iter().map(String::as_str).collect();
        let candidates = quality_candidates(options.quality, &priority);
        let normalized_source = ctx.normalized_source.as_str().to_owned();
        let is_subplayback = normalized_source == "subplayback";
        let mut amd_retried = false;
        loop {
            let session = lock_mutex(&ctx.session_core).session.clone();
            if is_subplayback {
                let mut cdn_headers = BTreeMap::new();
                let user_agent = if session.user_agent.is_empty() {
                    self.user_agent.as_str()
                } else {
                    session.user_agent.as_str()
                };
                cdn_headers.insert("User-Agent".to_owned(), user_agent.to_owned());
                let cookie_hdr: Vec<String> = crate::run_context::lock_mutex(&session.cookies)
                    .cookies
                    .iter()
                    .map(|cookie| format!("{}={}", cookie.name, cookie.value))
                    .collect();
                if !cookie_hdr.is_empty() {
                    cdn_headers.insert("Cookie".to_owned(), cookie_hdr.join("; "));
                }
                let need_subkeybag =
                    !crate::run_context::lock_mutex(&self.classic_seed_ctx).has_account_material()
                        && !crate::run_context::lock_mutex(&self.classic_seed_ctx)
                            .has_fallback_seed();
                let is_music_video =
                    options.link.kind == "music-video" || options.link.kind == "music-videos";
                let bootstrap_keybag = need_subkeybag && is_music_video;

                // dispatch（AMD clock 重试一次）。
                let (doc, sbsync_packet) = match ctx.call_dispatch(options.adam_id, bootstrap_keybag)
                {
                    Ok(first) => {
                        if !amd_retried && is_amd_clock_retryable(Some(&first.0)) {
                            amd_retried = true;
                            log.warning(&format!(
                                "dispatch: AMD-Action refusal ({}) for id={}; retrying once with synced clock",
                                crate::single_track::customer_message(&first.0),
                                options.adam_id,
                            ));
                            ctx.call_dispatch(options.adam_id, bootstrap_keybag)?
                        } else {
                            first
                        }
                    }
                    Err(error) => {
                        if let Some(info) =
                            classify_session_failure(None, None, Some(&error))
                        {
                            if self.handle_session_expired(
                                ctx,
                                &info,
                                Some(error.clone()),
                                Some(&session),
                            )
                            .map_err(|expired| TrackError::Session(expired))?
                            {
                                continue;
                            }
                        }
                        return Err(TrackError::Net(error));
                    }
                };

                // classic 早退：资产即最终流。
                let hls_url = dispatch_hls_playlist_url(&doc);
                let classic_assets = extract_classic_assets(&doc);
                if !classic_assets.is_empty() && (is_music_video || hls_url.is_none()) {
                    let prefer_video =
                        is_music_video || classic_assets.iter().any(|asset| asset.is_video());
                    let asset = select_classic_asset(
                        &classic_assets,
                        Some(options.video_quality),
                        prefer_video,
                    )
                    .map_err(|error| TrackError::Net(Error::new(error.to_string())))?;
                    let (codec_tag, quality_tag) = stream_template_tags(None, Some(asset));
                    let rank = stream_template_rank(None, Some(asset), 0);
                    return Ok(PrefetchedTrack {
                        quality: candidates[0].clone(),
                        candidate_index: 0,
                        codec_tag,
                        quality_tag,
                        rank,
                        source: normalized_source,
                        doc: Some(doc),
                        cdn_headers,
                        master_url: String::new(),
                        variant: None,
                        variant_url: String::new(),
                        sbsync_packet: Some(sbsync_packet),
                    });
                }

                let master_url = match dispatch_playlist_url(&doc) {
                    Ok(url) => url,
                    Err(error) => {
                        let doc_json = reprise_net::dispatch::plist_to_json(&doc);
                        if let Some(info) =
                            classify_session_failure(Some(&doc_json), None, None)
                        {
                            if self.handle_session_expired(
                                ctx,
                                &info,
                                Some(error.clone()),
                                Some(&session),
                            )
                            .map_err(|expired| TrackError::Session(expired))?
                            {
                                continue;
                            }
                        }
                        let default_msg = error.to_string();
                        let (msg, _diagnosis) =
                            format_dispatch_failure(Some(&doc), &default_msg);
                        return Err(TrackError::Net(Error::new(msg)));
                    }
                };
                let (quality, candidate_index, variant, variant_url) = {
                    let http = &ctx.traced_http;
                    select_from_master(http, &master_url, &cdn_headers, &candidates)
                        .map_err(TrackError::Net)?
                };
                let (codec_tag, quality_tag) = stream_template_tags(Some(&variant), None);
                let rank = stream_template_rank(Some(&variant), None, candidate_index as i64);
                return Ok(PrefetchedTrack {
                    quality,
                    candidate_index,
                    codec_tag,
                    quality_tag,
                    rank,
                    source: normalized_source,
                    doc: Some(doc),
                    cdn_headers,
                    master_url,
                    variant: Some(variant),
                    variant_url,
                    sbsync_packet: Some(sbsync_packet),
                });
            }

            // ---- enhanced-hls 分支 ----
            // hiro 在 developer token 获取前后保存/恢复 clock offset。
            let saved_offset = self.clock.offset();
            let developer_token = match lock_mutex(&ctx.session_core).developer_token.clone() {
                Some(token) if !token.is_empty() => token,
                _ => {
                    let acquired = request_developer_token(&ctx.client, &session)
                        .map_err(|error| TrackError::Net(Error::new(error.to_string())))?;
                    self.clock.set_offset(saved_offset);
                    acquired
                }
            };
            if lock_mutex(&ctx.session_core).developer_token.is_none() {
                lock_mutex(&ctx.session_core).developer_token = Some(developer_token.clone());
            }
            let media_token = request_media_user_token(
                &ctx.client,
                &session,
                &developer_token,
                self.clock.now(),
            )
            .map_err(|error| TrackError::Net(Error::new(error.to_string())))?;
            lock_mutex(&ctx.session_core).media_user_token = Some(media_token.clone());
            let master_url = request_master_playlist(
                &ctx.traced_http,
                &developer_token,
                &media_token,
                options.adam_id,
                &self.user_agent,
            )
            .map_err(|error| TrackError::Net(Error::new(error.to_string())))?;
            let (quality, candidate_index, variant, variant_url) = {
                let http = &ctx.traced_http;
                let empty = BTreeMap::new();
                select_from_master(http, &master_url, &empty, &candidates)
                    .map_err(TrackError::Net)?
            };
            let (codec_tag, quality_tag) = stream_template_tags(Some(&variant), None);
            let rank = stream_template_rank(Some(&variant), None, candidate_index as i64);
            return Ok(PrefetchedTrack {
                quality,
                candidate_index,
                codec_tag,
                quality_tag,
                rank,
                source: normalized_source,
                doc: None,
                cdn_headers: BTreeMap::new(),
                master_url,
                variant: Some(variant),
                variant_url,
                sbsync_packet: None,
            });
        }
    }
}

// ---------------------------------------------------------------------------
// 目录组共享标签
// ---------------------------------------------------------------------------

/// hiro `_dir_group_key`：目录级 `(codec, quality)` 共享分组键（规范化字符串）。
pub fn dir_group_key(
    track: Option<&CatalogTrack>,
    collection_kind: &str,
    collection_index: Option<i64>,
    collection_id: &str,
    playlist_name: Option<&str>,
) -> Option<String> {
    if collection_kind == "playlist" {
        if let Some(index) = collection_index {
            return Some(format!("playlist\x00{index}"));
        }
        if !collection_id.is_empty() {
            return Some(format!("playlist\x00{collection_id}"));
        }
        if let Some(name) = playlist_name {
            return Some(format!("playlist_name\x00{}", name.to_lowercase()));
        }
        return Some("playlist\x000".to_owned());
    }
    if collection_kind == "album" {
        if let Some(index) = collection_index {
            return Some(format!("album_col\x00{index}"));
        }
        if !collection_id.is_empty() {
            return Some(format!("album\x00{collection_id}"));
        }
    }
    if let Some(track) = track {
        if !track.album_id.is_empty() {
            return Some(format!("album\x00{}", track.album_id));
        }
        if !track.album.is_empty() {
            let album_artist = if !track.album_artist.is_empty() {
                track.album_artist.as_str()
            } else {
                track.artist.as_str()
            };
            return Some(format!(
                "album_name\x00{}\x00{}",
                album_artist.trim().to_lowercase(),
                track.album.trim().to_lowercase()
            ));
        }
    }
    None
}

/// [`Runtime::prefetch_dir_group_tags`] 的探测项（hiro 的 5 元组）。
pub struct PrefetchGroupItem<'a> {
    /// 曲目在 selected 中的位置（reprised 内部 0 基）。
    pub pos: usize,
    pub link: &'a StoreLink,
    pub adam_id: &'a str,
    pub group_key: Option<String>,
    /// 目录模板是否需要流字段（{codec}/{quality}）。
    pub needs_dir_stream: bool,
}

impl Runtime {
    /// hiro `_prefetch_dir_group_tags`：为多曲目目录组解析一个共享的
    /// `(codec, quality)`，并缓存各曲目的预取流。
    ///
    /// 只探测「needs_dir_stream 且同组曲目数 > 1」的组；单个探测失败按
    /// best-effort 跳过（debug 日志），错误在主执行路径浮现。B2 顺序探测。
    pub fn prefetch_dir_group_tags(
        &self,
        ctx: &mut RunContext,
        items: &[PrefetchGroupItem<'_>],
        quality: &str,
        quality_priority: &[String],
        video_quality: &str,
    ) -> (
        HashMap<String, (String, String)>,
        HashMap<usize, PrefetchedTrack>,
    ) {
        let log = get_logger("runtime");
        let mut group_counts: HashMap<&str, usize> = HashMap::new();
        for item in items {
            if item.needs_dir_stream {
                if let Some(key) = item.group_key.as_deref() {
                    *group_counts.entry(key).or_insert(0) += 1;
                }
            }
        }
        let work: Vec<&PrefetchGroupItem<'_>> = items
            .iter()
            .filter(|item| {
                item.needs_dir_stream
                    && item.group_key.is_some()
                    && group_counts
                        .get(item.group_key.as_deref().unwrap_or(""))
                        .copied()
                        .unwrap_or(0)
                        > 1
            })
            .collect();
        if work.is_empty() {
            return (HashMap::new(), HashMap::new());
        }

        let mut prefetched_by_pos: HashMap<usize, PrefetchedTrack> = HashMap::new();
        let mut candidates_by_group: HashMap<String, Vec<(Vec<i64>, String, String)>> =
            HashMap::new();
        for item in work {
            if ctx.lease_enabled {
                if let Err(error) = self.renew_lease_if_needed(ctx, Some(item.adam_id)) {
                    log.debug(&format!(
                        "prefetch: lease renew failed (id={}): {error}",
                        item.adam_id
                    ));
                }
            }
            let prefetch_options = PrefetchTrackOptions {
                link: item.link,
                adam_id: item.adam_id,
                quality,
                quality_priority,
                video_quality,
            };
            match self.prefetch_track_stream(ctx, &prefetch_options) {
                Ok(stream) => {
                    if let Some(key) = item.group_key.as_deref() {
                        candidates_by_group
                            .entry(key.to_owned())
                            .or_default()
                            .push((
                                stream.rank.clone(),
                                stream.codec_tag.clone(),
                                stream.quality_tag.clone(),
                            ));
                    }
                    prefetched_by_pos.insert(item.pos, stream);
                }
                Err(error) => {
                    // 单个曲目错误在主执行路径浮现。
                    log.debug(&format!(
                        "prefetch: id={} skipped ({})",
                        item.adam_id, error
                    ));
                }
            }
        }

        let mut dir_group_tags: HashMap<String, (String, String)> = HashMap::new();
        for (key, group_candidates) in candidates_by_group {
            let chosen = select_collection_stream_tags(group_candidates);
            if !chosen.0.is_empty() || !chosen.1.is_empty() {
                dir_group_tags.insert(key, chosen);
            }
        }
        (dir_group_tags, prefetched_by_pos)
    }
}