//! 单曲目执行主路径（hiro `runtime.py` `_execute_single_track`）。
//!
//! 两条分支：
//! - **subplayback**：dispatch → classic 回退 → FPS 证书 → master/variant →
//!   media playlist → 逐 key URI 取 CKC（inline CKC 优先）→ 下载解密 →
//!   ALAC 收尾 → sidecar → 校验 → 结果字典。
//! - **enhanced-hls**：developer/media token → webPlayback master →
//!   select_variant → media → 单 CKC → 下载 → 收尾 → 结果字典。
//!
//! 与 hiro 的差异：
//! - hiro 的 `segment_progress_context` 是 CLI 进度条上下文，库层不实现。
//! - hiro 的 `keys_by_uri` dict 保序；这里用 `BTreeMap`，结果字典的
//!   `key_uris` 仍按获取顺序（unique_uris）输出。
//! - hiro 在 `PlaylistError.detail` 上合并 dispatch 诊断；reprise 的 Error
//!   只有字符串，dispatch 失败消息经 `format_dispatch_failure` 内嵌提示。

use std::collections::BTreeMap;
use std::fmt;
use std::fs;

use serde_json::{json, Value};

use reprise_auth::live::catalog::{extract_dispatch_metadata, CatalogTrack};
use reprise_auth::live::token::{
    fetch_media_playlist_with_info, request_ckc, request_developer_token,
    request_media_user_token, request_master_playlist, select_variant, KeyMaterial,
};
use reprise_auth::live::verify::{
    extract_dispatch_verification_meta, verify_downloaded_artifact, VerificationParams,
};
use reprise_crypto::m3u8::Variant;
use reprise_net::classic::extract_classic_assets;
use reprise_net::dispatch::{
    dispatch_ckc, dispatch_hls_playlist_url, dispatch_playlist_url, format_dispatch_failure,
    is_amd_clock_retryable,
};
use reprise_net::error::{Error, Result};
use reprise_net::log::{format_bytes, get_logger};
use reprise_net::pipeline::{
    download_and_decrypt_segments, part_path_for, DownloadOptions, SegmentKey, StepProgressFn,
};
use reprise_net::urls::{stream_template_tags, StoreLink};

use crate::classic_fallback::{ClassicRunOptions, TargetResolver};
use crate::media_finalize::{finalize_alac_output, write_track_sidecars};
use crate::media_outputs::{media_outputs_from_flags, MediaOutputs};
use crate::resilience::SessionExpired;
use crate::run_context::{lock_mutex, RunContext};
use crate::runtime::Runtime;
use crate::session::classify_session_failure;
use crate::song_meta::{
    enrich_track_metadata, extract_track_title, merge_catalog_tracks,
    PrepareMediaMetadataOptions,
};

/// select_variant 的 ALAC 采样率上限（hiro `live.select_variant` 默认值）。
const ALAC_MAX: u32 = 192000;

// ---------------------------------------------------------------------------
// 错误类型
// ---------------------------------------------------------------------------

/// [`Runtime::execute_single_track`] 的失败形态：普通流程错误（hiro
/// `PlaylistError`/`FpsError`/`ConfigError`）或结构化会话过期（hiro 携带
/// `session_expired`/`relogin_exhausted`/`missing` 关键字的异常）。
#[derive(Debug)]
pub enum TrackError {
    /// 流程/网络/配置错误。
    Net(Error),
    /// 会话过期且自动 relogin 不可用或已耗尽。
    Session(SessionExpired),
}

impl From<Error> for TrackError {
    fn from(error: Error) -> Self {
        TrackError::Net(error)
    }
}

impl From<SessionExpired> for TrackError {
    fn from(error: SessionExpired) -> Self {
        TrackError::Session(error)
    }
}

impl From<reprise_crypto::Error> for TrackError {
    fn from(error: reprise_crypto::Error) -> Self {
        TrackError::Net(error.into())
    }
}

impl fmt::Display for TrackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TrackError::Net(error) => f.write_str(&error.to_string()),
            TrackError::Session(error) => f.write_str(&error.message),
        }
    }
}

impl std::error::Error for TrackError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            TrackError::Net(error) => Some(error),
            TrackError::Session(error) => error.source(),
        }
    }
}

// ---------------------------------------------------------------------------
// 预取流
// ---------------------------------------------------------------------------

/// 共享目录流标签解析时缓存的 dispatch/variant 选择（hiro
/// `_PrefetchedTrackStream`）。仅保留 `execute_single_track` 消费的字段；
/// `candidate_index` 是 run 层质量候选链索引（回退起点匹配）；
/// `codec_tag`/`quality_tag`/`rank` 供 `_prefetch_dir_group_tags` 的目录组
/// 共享标签选择；`classic_assets` 不在本层使用（classic 预取复用 doc 时
/// 由执行层重新提取）。
#[derive(Debug, Clone)]
pub struct PrefetchedTrack {
    pub quality: String,
    /// hiro `candidate_index`：质量在候选链中的索引。
    pub candidate_index: usize,
    /// `stream_template_tags` 的编码标签（目录模板 {codec}）。
    pub codec_tag: String,
    /// `stream_template_tags` 的质量标签（目录模板 {quality}）。
    pub quality_tag: String,
    /// hiro `stream_template_rank` 结果（目录组共享 (codec, quality) 选择）。
    pub rank: Vec<i64>,
    /// 产生该预取的 normalized source；与当前 run 不一致时忽略。
    pub source: String,
    pub doc: Option<plist::Value>,
    pub cdn_headers: BTreeMap<String, String>,
    pub master_url: String,
    pub variant: Option<Variant>,
    pub variant_url: String,
    pub sbsync_packet: Option<Vec<u8>>,
}

// ---------------------------------------------------------------------------
// 执行选项
// ---------------------------------------------------------------------------

/// [`Runtime::execute_single_track`] 的关键字参数包。
#[derive(Clone)]
pub struct ExecuteTrackOptions<'a> {
    pub link: &'a StoreLink,
    pub adam_id: &'a str,
    /// 默认输出路径（无 `target_resolver` 时使用）。
    pub target: &'a std::path::Path,
    /// hiro 默认 `'alac'`。
    pub quality: &'a str,
    pub overwrite: bool,
    pub track_meta: Option<CatalogTrack>,
    pub embed_metadata: bool,
    /// hiro `outputs`（None 时从 `ctx.save_sidecars` 派生）。
    pub outputs: Option<MediaOutputs>,
    pub artwork_size: i64,
    pub artwork_format: &'a str,
    pub faststart: bool,
    pub concurrency: u32,
    /// hiro 默认 `'best'`；None 透传给 classic 回退。
    pub video_quality: Option<&'a str>,
    /// False 时关闭封面 sidecar（hiro `write_track_cover`）。
    pub write_track_cover: bool,
    pub target_resolver: Option<&'a TargetResolver<'a>>,
    /// 预取流（见 [`PrefetchedTrack`]）。
    pub prefetched: Option<&'a PrefetchedTrack>,
    /// 批量覆盖写入时的封面位置（hiro 解析器内 `cover_positions[resolved] =
    /// pos - 1`；Some 时解析出目标后写入 `ctx.cover_positions`）。
    pub cover_position: Option<i64>,
    /// 每曲 segment 进度覆盖（None → 用 `ctx.segment_progress`）：run_collection
    /// 用它把 segment 进度归因到当前曲。
    pub segment_progress: Option<StepProgressFn>,
    /// 已写入字节数进度（用于下载速度统计）。
    pub byte_progress: Option<std::sync::Arc<dyn Fn(u64) + Send + Sync>>,
}

fn with_byte_progress(
    target: &std::path::Path,
    segment: Option<StepProgressFn>,
    bytes: Option<std::sync::Arc<dyn Fn(u64) + Send + Sync>>,
) -> Option<StepProgressFn> {
    let bytes = bytes?;
    let part = part_path_for(target);
    Some(std::sync::Arc::new(move |done, total| {
        if let Some(segment) = &segment {
            segment(done, total);
        }
        let written = std::fs::metadata(&part).map(|meta| meta.len()).unwrap_or(0);
        bytes(written);
    }))
}

/// hiro `doc.get('customerMessage') or 'AMD-Action'`。
pub(crate) fn customer_message(doc: &plist::Value) -> String {
    doc.as_dictionary()
        .and_then(|dict| dict.get("customerMessage"))
        .and_then(plist::Value::as_string)
        .filter(|text| !text.is_empty())
        .unwrap_or("AMD-Action")
        .to_owned()
}

/// hiro 的 `len(getattr(media, 'parts', ()) or media.segments)`。
fn part_count(media: &reprise_crypto::m3u8::MediaPlaylist) -> usize {
    if media.parts.is_empty() {
        media.segments.len()
    } else {
        media.parts.len()
    }
}

impl Runtime {
    /// 执行单曲目下载（hiro `runtime.py` `_execute_single_track`）。
    ///
    /// 会话过期时自动 relogin 并重试（`handle_session_expired`）；AMD clock
    /// 拒绝时以同步时钟重试一次 dispatch；预取流与当前 source/quality 匹配时
    /// 复用其 doc/variant，媒体或 CKC 获取失败则丢弃预取用新 dispatch 重试。
    pub fn execute_single_track(
        &self,
        ctx: &RunContext,
        options: ExecuteTrackOptions<'_>,
    ) -> std::result::Result<Value, TrackError> {
        let log = get_logger("runtime");
        let mut outputs = media_outputs_from_flags(options.outputs, ctx.save_sidecars);
        if !options.write_track_cover {
            outputs.artwork_sidecar = false;
        }
        let normalized_source = ctx.normalized_source.as_str().to_owned();
        let is_subplayback = normalized_source == "subplayback";
        if options.target_resolver.is_none() {
            if let Some(parent) = options.target.parent() {
                let _ = fs::create_dir_all(parent);
            }
        }

        let mut active_prefetched = options.prefetched;
        let mut amd_retried = false;
        loop {
            let session = lock_mutex(&ctx.session_core).session.clone();
            let cur_prefetched = active_prefetched
                .filter(|prefetched| prefetched.source == normalized_source);
            active_prefetched = None;
            let using_prefetched = cur_prefetched.is_some();

            if is_subplayback {
                // ---- subplayback 分支 ----
                let need_subkeybag =
                    !lock_mutex(&self.classic_seed_ctx).has_account_material()
                        && !lock_mutex(&self.classic_seed_ctx).has_fallback_seed();
                let is_music_video =
                    options.link.kind == "music-video" || options.link.kind == "music-videos";

                // dispatch（或复用预取 doc）。
                let prefetched_doc = cur_prefetched.and_then(|p| p.doc.clone());
                let (doc, sbsync_packet, cdn_headers) = match prefetched_doc {
                    Some(doc) => {
                        let prefetched = cur_prefetched.expect("prefetched doc present");
                        (
                            doc,
                            prefetched.sbsync_packet.clone(),
                            prefetched.cdn_headers.clone(),
                        )
                    }
                    None => {
                        let mut headers = BTreeMap::new();
                        let user_agent = if session.user_agent.is_empty() {
                            self.user_agent.as_str()
                        } else {
                            session.user_agent.as_str()
                        };
                        headers.insert("User-Agent".to_owned(), user_agent.to_owned());
                        let cookie_hdr: Vec<String> = lock_mutex(&session.cookies)
                            .cookies
                            .iter()
                            .map(|cookie| format!("{}={}", cookie.name, cookie.value))
                            .collect();
                        if !cookie_hdr.is_empty() {
                            headers.insert("Cookie".to_owned(), cookie_hdr.join("; "));
                        }
                        let bootstrap_keybag = need_subkeybag && is_music_video;
                        let mut result = ctx.call_dispatch(options.adam_id, bootstrap_keybag);
                        if let Ok((first, _)) = &result {
                            if !amd_retried && is_amd_clock_retryable(Some(first)) {
                                amd_retried = true;
                                log.warning(&format!(
                                    "dispatch: AMD-Action refusal ({}) for id={}; retrying once with synced clock",
                                    customer_message(first),
                                    options.adam_id
                                ));
                                result = ctx.call_dispatch(options.adam_id, bootstrap_keybag);
                            }
                        }
                        match result {
                            Ok((doc, packet)) => (doc, Some(packet), headers),
                            Err(error) => {
                                if let Some(info) =
                                    classify_session_failure(None, None, Some(&error))
                                {
                                    if self.handle_session_expired(
                                        ctx,
                                        &info,
                                        Some(error.clone()),
                                        Some(&session),
                                    )? {
                                        continue;
                                    }
                                }
                                return Err(TrackError::Net(error));
                            }
                        }
                    }
                };

                // classic 回退。
                let hls_url = dispatch_hls_playlist_url(&doc);
                let classic_assets = extract_classic_assets(&doc);
                if !classic_assets.is_empty() && (is_music_video || hls_url.is_none()) {
                    if need_subkeybag {
                        self.bind_classic_subkeybag(&doc, sbsync_packet.as_deref(), ctx);
                    }
                    let doc_json = reprise_net::dispatch::plist_to_json(&doc);
                    let classic_result = self.try_execute_classic_assets(
                        ctx,
                        &ClassicRunOptions {
                            link: options.link,
                            adam_id: options.adam_id,
                            doc: Some(&doc_json),
                            classic_assets: &classic_assets,
                            hls_url: hls_url.as_deref(),
                            quality: options.quality,
                            video_quality: options.video_quality,
                            target: options.target,
                            cdn_headers: &cdn_headers,
                            overwrite: options.overwrite,
                            track_meta: options.track_meta.as_ref(),
                            embed_metadata: options.embed_metadata,
                            outputs: options.outputs,
                            artwork_size: options.artwork_size,
                            artwork_format: options.artwork_format,
                            faststart: options.faststart,
                            concurrency: options.concurrency,
                            target_resolver: options.target_resolver,
                            cover_position: options.cover_position,
                        },
                    )?;
                    if let Some(result) = classic_result {
                        return Ok(result);
                    }
                }

                // FPS 证书 + master/variant 选择。
                self.ensure_run_certificate(ctx)?;
                let (variant, variant_url) =
                    match cur_prefetched.filter(|p| p.variant.is_some() && p.quality == options.quality)
                    {
                        Some(prefetched) => (
                            prefetched.variant.clone().expect("variant checked"),
                            prefetched.variant_url.clone(),
                        ),
                        None => {
                            let master_url = match dispatch_playlist_url(&doc) {
                                Ok(url) => url,
                                Err(error) => {
                                    let doc_json = reprise_net::dispatch::plist_to_json(&doc);
                                    if let Some(info) = classify_session_failure(
                                        Some(&doc_json),
                                        None,
                                        None,
                                    ) {
                                        if self.handle_session_expired(
                                            ctx,
                                            &info,
                                            Some(error.clone()),
                                            Some(&session),
                                        )? {
                                            continue;
                                        }
                                    }
                                    let default_msg = error.to_string();
                                    let (msg, _diagnosis) =
                                        format_dispatch_failure(Some(&doc), &default_msg);
                                    return Err(TrackError::Net(Error::new(msg)));
                                }
                            };
                            let selected = {
                                let http = &ctx.traced_http;
                                select_variant(
                                    http,
                                    &master_url,
                                    options.quality,
                                    Some(&cdn_headers),
                                    ALAC_MAX,
                                )
                            };
                            selected?
                        }
                    };

                let disp_ckc = dispatch_ckc(&doc)?;
                let doc_json = reprise_net::dispatch::plist_to_json(&doc);
                let track_title = extract_track_title(Some(&doc_json));
                log.info(&format!(
                    "dispatch: id={}{}{}",
                    options.adam_id,
                    if track_title.is_empty() {
                        String::new()
                    } else {
                        format!(" track={track_title:?}")
                    },
                    if disp_ckc.is_some() { " (inline CKC)" } else { "" },
                ));
                log.info(&format!(
                    "master: selected {} ({}, {} kbps)",
                    options.quality,
                    if variant.audio.is_empty() {
                        variant.codecs.as_str()
                    } else {
                        variant.audio.as_str()
                    },
                    variant.bandwidth / 1000,
                ));

                // media playlist。
                let fetched = {
                    let http = &ctx.traced_http;
                    fetch_media_playlist_with_info(http, &variant_url, Some(&cdn_headers))
                };
                let (media, media_info) = match fetched {
                    Ok(pair) => pair,
                    Err(error) => {
                        if using_prefetched {
                            log.debug(&format!(
                                "prefetch: media fetch retry with fresh dispatch for id={} ({})",
                                options.adam_id, error
                            ));
                            continue;
                        }
                        return Err(error.into());
                    }
                };

                // 逐 key URI 收集（inline CKC 优先）。
                let mut unique_uris: Vec<String> = Vec::new();
                for part in &media.parts {
                    if let Some(key) = &part.key {
                        if !key.uri.is_empty() && !unique_uris.contains(&key.uri) {
                            unique_uris.push(key.uri.clone());
                        }
                    }
                }
                if unique_uris.is_empty() {
                    if let Some(key) = &media.key {
                        if !key.uri.is_empty() {
                            unique_uris.push(key.uri.clone());
                        }
                    }
                }
                if unique_uris.is_empty() {
                    return Err(TrackError::Net(Error::new("media playlist has no key URI")));
                }
                log.info(&format!(
                    "media: {} segments{}, {} key(s)",
                    part_count(&media),
                    if media.map_uri.is_empty() { "" } else { " (+init)" },
                    unique_uris.len(),
                ));

                let effective_guid = if !ctx.store_profile.guid.is_empty() {
                    ctx.store_profile.guid.clone()
                } else if !session.guid.is_empty() {
                    session.guid.clone()
                } else {
                    ctx.store_profile.store_id()?
                };
                let cert_der = lock_mutex(&ctx.session_core)
                    .certificate
                    .clone()
                    .ok_or_else(|| TrackError::Net(Error::new("missing FPS certificate")))?;
                let mut materials: BTreeMap<String, KeyMaterial> = BTreeMap::new();
                let mut ckc_error: Option<Error> = None;
                {
                    let client = &ctx.client;
                    let session_ref = &session;
                    for uri in &unique_uris {
                        let inline = disp_ckc
                            .as_deref()
                            .filter(|_| unique_uris.len() == 1);
                        match request_ckc(
                            client,
                            session_ref,
                            uri,
                            options.adam_id,
                            &cert_der,
                            &effective_guid,
                            inline,
                        ) {
                            Ok(material) => {
                                materials.insert(uri.clone(), material);
                            }
                            Err(error) => {
                                ckc_error = Some(Error::new(error.to_string()));
                                break;
                            }
                        }
                    }
                }
                if let Some(error) = ckc_error {
                    if let Some(info) = classify_session_failure(None, None, Some(&error)) {
                        if self.handle_session_expired(
                            ctx,
                            &info,
                            Some(error.clone()),
                            Some(&session),
                        )? {
                            continue;
                        }
                    }
                    if using_prefetched {
                        log.debug(&format!(
                            "prefetch: CKC retry with fresh dispatch for id={} ({})",
                            options.adam_id, error
                        ));
                        continue;
                    }
                    return Err(TrackError::Net(error));
                }
                log.info(&format!(
                    "ckc: acquired {} content key(s){}",
                    materials.len(),
                    if disp_ckc.is_some() && unique_uris.len() == 1 {
                        " (inline)"
                    } else {
                        ""
                    },
                ));
                let primary_uri = unique_uris.last().expect("unique_uris non-empty").clone();
                let primary = materials
                    .get(&primary_uri)
                    .ok_or_else(|| {
                        TrackError::Net(Error::new(format!("missing key material for {primary_uri}")))
                    })?
                    .clone();

                // 元数据。
                let dispatch_meta = extract_dispatch_metadata(Some(&doc_json), options.adam_id);
                let mut resolved_track = options.track_meta.clone();
                if resolved_track.is_none()
                    && (options.embed_metadata || outputs.needs_artwork())
                {
                    resolved_track = self.resolve_song_meta(ctx, options.link, options.adam_id);
                }
                let merged_track =
                    merge_catalog_tracks(resolved_track.as_ref(), dispatch_meta.as_ref());
                let (media_meta, meta_info) = self.prepare_media_metadata(
                    ctx,
                    merged_track.as_ref(),
                    &PrepareMediaMetadataOptions {
                        link: options.link,
                        adam_id: options.adam_id,
                        embed_metadata: options.embed_metadata,
                        outputs: options.outputs,
                        artwork_size: options.artwork_size,
                        artwork_format: options.artwork_format,
                    },
                );

                // 下载。
                let resolved_target = match options.target_resolver {
                    Some(resolver) => {
                        let (codec_tag, quality_tag) = stream_template_tags(Some(&variant), None);
                        let path = resolver(&codec_tag, &quality_tag, merged_track.as_ref())?;
                        if let Some(parent) = path.parent() {
                            let _ = fs::create_dir_all(parent);
                        }
                        if let Some(position) = options.cover_position {
                            lock_mutex(&ctx.cover_positions).insert(path.clone(), position);
                        }
                        path
                    }
                    None => options.target.to_path_buf(),
                };
                let segment_keys: BTreeMap<String, SegmentKey> = materials
                    .iter()
                    .map(|(uri, material)| {
                        (
                            uri.clone(),
                            SegmentKey {
                                key: material.key.to_vec(),
                                iv: Some(material.iv.to_vec()),
                            },
                        )
                    })
                    .collect();
                let enriched = enrich_track_metadata(
                    media_meta.as_ref(),
                    merged_track.as_ref(),
                    options.adam_id,
                );
                let progress = with_byte_progress(
                    &resolved_target,
                    options
                        .segment_progress
                        .clone()
                        .or_else(|| ctx.segment_progress.clone()),
                    options.byte_progress.clone(),
                );
                let path = {
                    let http = &ctx.traced_http;
                    download_and_decrypt_segments(
                        http,
                        &media,
                        &primary.key,
                        Some(&primary.iv),
                        &variant_url,
                        &resolved_target,
                        &cdn_headers,
                        Some(&segment_keys),
                        &DownloadOptions {
                            overwrite: options.overwrite,
                            keep_part_on_error: false,
                            metadata: enriched.as_ref(),
                            faststart: options.faststart,
                            progressive: ctx.progressive,
                            concurrency: options.concurrency as usize,
                            retry: Default::default(),
                            fsync: ctx.fsync,
                            progress,
                            byte_progress: None,
                        },
                    )?
                };

                // 收尾：ALAC 修复 + sidecar + 校验。
                let alac_info =
                    finalize_alac_output(&path, options.quality, ctx, Some(&variant), options.embed_metadata);
                let sidecars = write_track_sidecars(&path, &meta_info, ctx, outputs, options.overwrite);
                let out_bytes = fs::metadata(&path)
                    .map_err(|error| Error::new(format!("stat output: {error}")))?
                    .len() as i64;
                let dispatch_vmeta = extract_dispatch_verification_meta(Some(&doc_json));
                let declared_dur = merged_track
                    .as_ref()
                    .and_then(|track| track.duration_ms)
                    .or(dispatch_vmeta.duration_ms);
                let declared_sr = merged_track
                    .as_ref()
                    .and_then(|track| track.sample_rate)
                    .or(dispatch_vmeta.sample_rate);
                let variant_sr = {
                    let rate = variant.sample_rate();
                    if rate == 0 {
                        None
                    } else {
                        Some(rate as i64)
                    }
                };
                let verification = verify_downloaded_artifact(
                    &path,
                    &VerificationParams {
                        declared_duration_ms: declared_dur,
                        playlist_duration_ms: media_info.playlist_duration_ms,
                        declared_sample_rate: declared_sr,
                        variant_sample_rate: variant_sr,
                        declared_file_size: dispatch_vmeta.asset_file_size,
                        expected_stream_bytes: media_info.expected_ranged_bytes,
                        chunks_info: Some(dispatch_vmeta.chunks),
                        is_hls_stream: true,
                        ..Default::default()
                    },
                )?;
                for warn in &verification.warnings {
                    log.warning(&format!("verify: {warn}"));
                }
                log.info(&format!(
                    "done: wrote {} ({}, {} bytes)",
                    path.display(),
                    format_bytes(out_bytes as u64),
                    out_bytes
                ));
                let key_uris: Vec<String> = unique_uris
                    .iter()
                    .filter(|uri| materials.contains_key(*uri))
                    .cloned()
                    .collect();
                let (relogged_in, fps_cert) = {
                    let core = lock_mutex(&ctx.session_core);
                    (core.relogged_in, core.cert_info.clone())
                };
                return Ok(json!({
                    "source": normalized_source,
                    "link": options.link.to_json(),
                    "quality": options.quality,
                    "variant": variant.uri,
                    "key_uri": primary.key_uri,
                    "key_uris": key_uris,
                    "output": path.to_string_lossy(),
                    "bytes": out_bytes,
                    "metadata_applied": meta_info.metadata_applied,
                    "lyrics_status": sidecars.lyrics_status,
                    "lyrics_sidecar": sidecars.lyrics_sidecar,
                    "artwork_embedded": sidecars.artwork_embedded,
                    "artwork_sidecar": sidecars.artwork_sidecar,
                    "alac_repair": alac_info.as_ref().map(|report| json!({
                        "frames": report.frames,
                        "escape_frames": report.escape_frames,
                        "damaged": report.damaged,
                        "repaired": report.repaired,
                        "alac_broken": report.alac_broken,
                        "ffmpeg_verified": report.ffmpeg_verified,
                    })),
                    "faststart": options.faststart,
                    "concurrency": options.concurrency,
                    "relogged_in": relogged_in,
                    "precheck": ctx.precheck.clone(),
                    "verification": Value::Object(verification.to_dict()),
                    "control_requests": ctx.traced_http.control_requests().iter().map(|request| json!({
                        "method": request.method,
                        "host": request.host,
                        "path": request.path,
                        "status": request.status,
                    })).collect::<Vec<_>>(),
                    "media_request_count": ctx.traced_http.media_request_count(),
                    "fps_cert": fps_cert,
                }));
            }

            // ---- enhanced-hls 分支 ----
            self.ensure_run_certificate(ctx)?;
            let (variant, variant_url) =
                match cur_prefetched.filter(|p| p.variant.is_some() && p.quality == options.quality)
                {
                    Some(prefetched) => (
                        prefetched.variant.clone().expect("variant checked"),
                        prefetched.variant_url.clone(),
                    ),
                    None => {
                        let outcome =
                            self.acquire_enhanced_stream(ctx, options.adam_id, options.quality);
                        match outcome {
                            Ok(pair) => pair,
                            Err(error) => {
                                if let Some(info) =
                                    classify_session_failure(None, None, Some(&error))
                                {
                                    if self.handle_session_expired(
                                        ctx,
                                        &info,
                                        Some(error.clone()),
                                        Some(&session),
                                    )? {
                                        continue;
                                    }
                                }
                                return Err(TrackError::Net(error));
                            }
                        }
                    }
                };
            log.info(&format!(
                "master: selected {} ({}, {} kbps)",
                options.quality,
                if variant.audio.is_empty() {
                    variant.codecs.as_str()
                } else {
                    variant.audio.as_str()
                },
                variant.bandwidth / 1000,
            ));

            let fetched = {
                let http = &ctx.traced_http;
                fetch_media_playlist_with_info(http, &variant_url, None)
            };
            let (media, media_info) = match fetched {
                Ok(pair) => pair,
                Err(error) => {
                    if using_prefetched {
                        log.debug(&format!(
                            "prefetch: media fetch retry with fresh dispatch for id={} ({})",
                            options.adam_id, error
                        ));
                        continue;
                    }
                    return Err(error.into());
                }
            };
            if media.key.is_none() {
                return Err(TrackError::Net(Error::new("media playlist has no key URI")));
            }
            log.info(&format!(
                "media: {} segments{}, 1 key(s)",
                part_count(&media),
                if media.map_uri.is_empty() { "" } else { " (+init)" },
            ));

            let cert_der = lock_mutex(&ctx.session_core)
                .certificate
                .clone()
                .ok_or_else(|| TrackError::Net(Error::new("missing FPS certificate")))?;
            let store_id = ctx.store_profile.store_id()?;
            let key_uri = media.key.as_ref().expect("key checked").uri.clone();
            let mut material: Option<KeyMaterial> = None;
            let mut ckc_error: Option<Error> = None;
            {
                let client = &ctx.client;
                let session = lock_mutex(&ctx.session_core).session.clone();
                let session_ref = &session;
                match request_ckc(
                    client,
                    session_ref,
                    &key_uri,
                    options.adam_id,
                    &cert_der,
                    &store_id,
                    None,
                ) {
                    Ok(value) => material = Some(value),
                    Err(error) => ckc_error = Some(Error::new(error.to_string())),
                }
            }
            if let Some(error) = ckc_error {
                if let Some(info) = classify_session_failure(None, None, Some(&error)) {
                    if self.handle_session_expired(ctx, &info, Some(error.clone()), Some(&session))?
                    {
                        continue;
                    }
                }
                if using_prefetched {
                    log.debug(&format!(
                        "prefetch: CKC retry with fresh dispatch for id={} ({})",
                        options.adam_id, error
                    ));
                    continue;
                }
                return Err(TrackError::Net(error));
            }
            let material = material.expect("material set when no error");
            log.info("ckc: acquired 1 content key(s)");

            let mut resolved_track = options.track_meta.clone();
            if resolved_track.is_none() && (options.embed_metadata || outputs.needs_artwork()) {
                resolved_track = self.resolve_song_meta(ctx, options.link, options.adam_id);
            }
            let (media_meta, meta_info) = self.prepare_media_metadata(
                ctx,
                resolved_track.as_ref(),
                &PrepareMediaMetadataOptions {
                    link: options.link,
                    adam_id: options.adam_id,
                    embed_metadata: options.embed_metadata,
                    outputs: options.outputs,
                    artwork_size: options.artwork_size,
                    artwork_format: options.artwork_format,
                },
            );
            let resolved_target = match options.target_resolver {
                Some(resolver) => {
                    let (codec_tag, quality_tag) = stream_template_tags(Some(&variant), None);
                    let path = resolver(&codec_tag, &quality_tag, resolved_track.as_ref())?;
                    if let Some(parent) = path.parent() {
                        let _ = fs::create_dir_all(parent);
                    }
                    if let Some(position) = options.cover_position {
                        lock_mutex(&ctx.cover_positions).insert(path.clone(), position);
                    }
                    path
                }
                None => options.target.to_path_buf(),
            };
            let enriched = enrich_track_metadata(
                media_meta.as_ref(),
                resolved_track.as_ref(),
                options.adam_id,
            );
            let empty_headers: BTreeMap<String, String> = BTreeMap::new();
            let progress = with_byte_progress(
                &resolved_target,
                options
                    .segment_progress
                    .clone()
                    .or_else(|| ctx.segment_progress.clone()),
                options.byte_progress.clone(),
            );
            let path = {
                let http = &ctx.traced_http;
                download_and_decrypt_segments(
                    http,
                    &media,
                    &material.key,
                    Some(&material.iv),
                    &variant_url,
                    &resolved_target,
                    &empty_headers,
                    None,
                    &DownloadOptions {
                        overwrite: options.overwrite,
                        keep_part_on_error: false,
                        metadata: enriched.as_ref(),
                        faststart: options.faststart,
                        progressive: ctx.progressive,
                        concurrency: options.concurrency as usize,
                        retry: Default::default(),
                        fsync: ctx.fsync,
                        progress,
                        byte_progress: None,
                    },
                )?
            };
            let alac_info = finalize_alac_output(
                &path,
                options.quality,
                ctx,
                Some(&variant),
                options.embed_metadata,
            );
            let sidecars = write_track_sidecars(&path, &meta_info, ctx, outputs, options.overwrite);
            let out_bytes = fs::metadata(&path)
                .map_err(|error| Error::new(format!("stat output: {error}")))?
                .len() as i64;
            let declared_dur = resolved_track.as_ref().and_then(|track| track.duration_ms);
            let declared_sr = resolved_track.as_ref().and_then(|track| track.sample_rate);
            let variant_sr = {
                let rate = variant.sample_rate();
                if rate == 0 {
                    None
                } else {
                    Some(rate as i64)
                }
            };
            let verification = verify_downloaded_artifact(
                &path,
                &VerificationParams {
                    declared_duration_ms: declared_dur,
                    playlist_duration_ms: media_info.playlist_duration_ms,
                    declared_sample_rate: declared_sr,
                    variant_sample_rate: variant_sr,
                    declared_file_size: None,
                    expected_stream_bytes: media_info.expected_ranged_bytes,
                    chunks_info: None,
                    is_hls_stream: true,
                    ..Default::default()
                },
            )?;
            for warn in &verification.warnings {
                log.warning(&format!("verify: {warn}"));
            }
            log.info(&format!(
                "done: wrote {} ({}, {} bytes)",
                path.display(),
                format_bytes(out_bytes as u64),
                out_bytes
            ));
            let (relogged_in, fps_cert) = {
                let core = lock_mutex(&ctx.session_core);
                (core.relogged_in, core.cert_info.clone())
            };
            return Ok(json!({
                "source": normalized_source,
                "link": options.link.to_json(),
                "quality": options.quality,
                "variant": variant.uri,
                "key_uri": material.key_uri,
                "key_uris": vec![material.key_uri],
                "output": path.to_string_lossy(),
                "bytes": out_bytes,
                "metadata_applied": meta_info.metadata_applied,
                "lyrics_status": sidecars.lyrics_status,
                "lyrics_sidecar": sidecars.lyrics_sidecar,
                "artwork_embedded": sidecars.artwork_embedded,
                "artwork_sidecar": sidecars.artwork_sidecar,
                "alac_repair": alac_info.as_ref().map(|report| json!({
                    "frames": report.frames,
                    "escape_frames": report.escape_frames,
                    "damaged": report.damaged,
                    "repaired": report.repaired,
                    "alac_broken": report.alac_broken,
                    "ffmpeg_verified": report.ffmpeg_verified,
                })),
                "faststart": options.faststart,
                "concurrency": options.concurrency,
                "relogged_in": relogged_in,
                "precheck": ctx.precheck.clone(),
                "verification": Value::Object(verification.to_dict()),
                "control_requests": ctx.traced_http.control_requests().iter().map(|request| json!({
                    "method": request.method,
                    "host": request.host,
                    "path": request.path,
                    "status": request.status,
                })).collect::<Vec<_>>(),
                "media_request_count": ctx.traced_http.media_request_count(),
                "fps_cert": fps_cert,
            }));
        }
    }

    /// enhanced-hls 的 token/master/variant 获取（hiro 的
    /// `request_developer_token → request_media_user_token →
    /// request_master_playlist → select_variant` 段），developer token 抓取
    /// 回退前后保存/恢复 clock offset。
    fn acquire_enhanced_stream(
        &self,
        ctx: &RunContext,
        adam_id: &str,
        quality: &str,
    ) -> Result<(Variant, String)> {
        let log = get_logger("runtime");
        let saved_offset = self.clock.offset();
        let developer_token = match lock_mutex(&ctx.session_core).developer_token.clone() {
            Some(token) => Ok(token),
            None => {
                let session = lock_mutex(&ctx.session_core).session.clone();
                request_developer_token(&ctx.client, &session)
            }
        };
        self.clock.set_offset(saved_offset);
        let developer_token = developer_token?;
        lock_mutex(&ctx.session_core).developer_token = Some(developer_token.clone());
        let media_token = {
            let session = lock_mutex(&ctx.session_core).session.clone();
            request_media_user_token(&ctx.client, &session, &developer_token, self.clock.now())?
        };
        lock_mutex(&ctx.session_core).media_user_token = Some(media_token.clone());
        log.info(&format!("dispatch: developer/media tokens acquired (id={})", adam_id));
        let master_url = {
            let http = &ctx.traced_http;
            request_master_playlist(
                http,
                &developer_token,
                &media_token,
                adam_id,
                &self.user_agent,
            )?
        };
        let (variant, variant_url) = {
            let http = &ctx.traced_http;
            select_variant(http, &master_url, quality, None, ALAC_MAX)?
        };
        Ok((variant, variant_url))
    }
}