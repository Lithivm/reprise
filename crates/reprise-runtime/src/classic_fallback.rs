//! Classic 资产回退执行（hiro `runtime.py` 的 `_try_execute_classic_assets` /
//! `_execute_classic_track` / `_bind_classic_subkeybag`，AGPL-3.0-only）。
//!
//! subplayback 主路径拿到 dispatch 文档后，若带 Classic 资产则按回退顺序逐个
//! 尝试；全部密钥派生失败且有 HLS 兜底时返回 `None` 让调用方走 HLS。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use reprise_auth::live::catalog::{extract_dispatch_metadata, CatalogTrack};
use reprise_crypto::classic::derive_asset_keys_resolved;
use reprise_net::classic::{
    describe_classic_asset, download_and_decrypt_classic, order_classic_assets,
    select_classic_asset, ClassicAsset, ClassicDownloadOptions, ClassicKey,
};
use reprise_net::dispatch;
use reprise_net::error::{Error, Result};
use reprise_net::log::{format_bytes, get_logger};
use reprise_net::urls::{stream_template_tags, StoreLink};

use crate::media_finalize::write_track_sidecars;
use crate::media_outputs::{media_outputs_from_flags, MediaOutputs};
use crate::run_context::{lock_mutex, RunContext};
use crate::runtime::Runtime;
use crate::song_meta::{
    enrich_track_metadata, extract_track_title, merge_catalog_tracks,
    PrepareMediaMetadataOptions,
};

/// 输出路径解析器（hiro `target_resolver(codec_tag, quality_tag, track)`）。
pub type TargetResolver<'a> =
    dyn Fn(&str, &str, Option<&CatalogTrack>) -> Result<PathBuf> + 'a;

/// hiro `_try_execute_classic_assets` / `_execute_classic_track` 的关键字参数。
pub struct ClassicRunOptions<'a> {
    pub link: &'a StoreLink,
    pub adam_id: &'a str,
    /// dispatch 文档（已由 `dispatch::plist_to_json` 转换），供标题/元数据提取。
    pub doc: Option<&'a Value>,
    pub classic_assets: &'a [ClassicAsset],
    /// HLS 兜底地址：存在时全部 Classic 资产失败返回 `None` 而非报错。
    pub hls_url: Option<&'a str>,
    pub quality: &'a str,
    pub video_quality: Option<&'a str>,
    pub target: &'a Path,
    pub cdn_headers: &'a BTreeMap<String, String>,
    pub overwrite: bool,
    pub track_meta: Option<&'a CatalogTrack>,
    pub embed_metadata: bool,
    pub outputs: Option<MediaOutputs>,
    pub artwork_size: i64,
    pub artwork_format: &'a str,
    pub faststart: bool,
    pub concurrency: u32,
    pub target_resolver: Option<&'a TargetResolver<'a>>,
    /// 批量覆盖写入时的封面位置（Some 时解析出目标后写入
    /// `ctx.cover_positions`，与 [`crate::single_track::ExecuteTrackOptions`] 一致）。
    pub cover_position: Option<i64>,
}

fn or_default<'a>(value: &'a str, fallback: &'a str) -> &'a str {
    if value.trim().is_empty() {
        fallback
    } else {
        value
    }
}

fn parse_positive_int(value: &str) -> Option<i64> {
    value.trim().parse::<i64>().ok().filter(|v| *v > 0)
}

impl Runtime {
    /// 从 dispatch 返回的完整 subKeyBag 绑定 Classic 账号字段
    /// （hiro `_bind_classic_subkeybag`）。
    ///
    /// 仅在种子上下文尚无账号材料且 sbsync 包存在时尝试；MAC 校验失败或任何
    /// 异常都只警告并返回 `false`，不阻断播放。
    pub fn bind_classic_subkeybag(
        &self,
        doc: &plist::Value,
        sbsync_packet: Option<&[u8]>,
        ctx: &RunContext,
    ) -> bool {
        let log = get_logger("runtime");
        if lock_mutex(&self.classic_seed_ctx).has_account_material() {
            return false;
        }
        let Some(packet) = sbsync_packet else {
            return false;
        };
        let Some(bag) = dispatch::key_bag(doc) else {
            return false;
        };
        if bag.is_empty() {
            return false;
        }
        let bound_result = (|| -> Result<bool> {
            let mid18 = reprise_crypto::sbsync::machine_id18_from_guid(&ctx.store_profile.guid)?;
            let dsid_text = lock_mutex(&ctx.session_core).session.dsid();
            let dsid = dsid_text.trim().parse::<u64>().map_err(|_| {
                Error::new(format!("session dsid is not numeric: {dsid_text}"))
            })?;
            let decrypted = reprise_crypto::sbsync::decrypt_sbsync(packet, dsid, &mid18)?;
            if !decrypted.mac_ok {
                log.warning("classic: ignoring subKeyBag from sbsync with invalid MAC");
                return Ok(false);
            }
            let mid60 = ctx.store_profile.state.profile_data.clone();
            lock_mutex(&self.classic_seed_ctx)
                .bind_subkeybag(
                    &bag,
                    &decrypted.plaintext,
                    dsid,
                    &mid18,
                    &ctx.store_profile.android_id,
                    &mid60,
                )
                .map_err(Into::into)
        })();
        match bound_result {
            Ok(true) => {
                log.info("classic: imported account fields from subKeyBag");
                true
            }
            Ok(false) => {
                log.debug("classic: partial subKeyBag carried no new account fields");
                false
            }
            Err(error) => {
                log.warning(&format!(
                    "classic: ignoring subKeyBag account fields ({error})"
                ));
                false
            }
        }
    }

    /// 按回退顺序逐个尝试 Classic 资产；全部失败且有 HLS 兜底时返回 `None`
    /// （hiro `_try_execute_classic_assets`）。
    pub fn try_execute_classic_assets(
        &self,
        ctx: &mut RunContext,
        options: &ClassicRunOptions<'_>,
    ) -> Result<Option<Value>> {
        let log = get_logger("runtime");
        let prefer_video = options.classic_assets.iter().any(|a| a.is_video())
            || options.link.kind.ends_with("video");
        let ordered =
            order_classic_assets(options.classic_assets, options.video_quality, prefer_video)?;
        let mut last_error: Option<Error> = None;
        for (index, asset) in ordered.iter().enumerate() {
            match self.execute_classic_track(ctx, options, Some(asset)) {
                Ok(result) => return Ok(Some(result)),
                Err(error) => {
                    last_error = Some(error);
                    if index + 1 < ordered.len() {
                        log.warning(&format!(
                            "classic: asset {} key derivation failed ({}); trying next asset",
                            or_default(&asset.flavor, "classic"),
                            last_error
                                .as_ref()
                                .map(|e| e.to_string())
                                .unwrap_or_default()
                        ));
                    }
                }
            }
        }
        let Some(last_error) = last_error else {
            return Ok(None);
        };
        if options.hls_url.is_some() {
            log.warning(&format!(
                "classic: all {} asset(s) failed key derivation; falling back to HLS",
                ordered.len()
            ));
            return Ok(None);
        }
        Err(last_error)
    }

    /// 下载并解密单个 Classic 资产，返回 hiro 同款结果字典
    /// （hiro `_execute_classic_track`）。
    pub fn execute_classic_track(
        &self,
        ctx: &mut RunContext,
        options: &ClassicRunOptions<'_>,
        asset: Option<&ClassicAsset>,
    ) -> Result<Value> {
        let log = get_logger("runtime");
        let prefer_video = (options.link.kind == "music-video"
            || options.link.kind == "music-videos")
            || options.classic_assets.iter().any(|a| a.is_video());
        let asset = match asset {
            Some(asset) => asset,
            None => select_classic_asset(
                options.classic_assets,
                options.video_quality,
                prefer_video,
            )?,
        };
        let mut outputs = media_outputs_from_flags(options.outputs, ctx.save_sidecars);
        if asset.is_video() {
            outputs = outputs.enabled(false, true, false);
        }
        let asset_desc = describe_classic_asset(asset);
        let track_title = {
            let from_doc = extract_track_title(options.doc);
            if from_doc.is_empty() {
                asset.metadata.get("itemName").cloned().unwrap_or_default()
            } else {
                from_doc
            }
        };
        let title_part = if track_title.is_empty() {
            String::new()
        } else {
            format!(" track={track_title:?}")
        };
        log.info(&format!(
            "dispatch: id={options_adam}{title_part} (classic {flavor}, {size}, tracks={tracks})",
            options_adam = options.adam_id,
            flavor = or_default(&asset.flavor, "classic"),
            size = asset
                .file_size
                .map(format_bytes)
                .unwrap_or_else(|| "-".to_owned()),
            tracks = {
                let joined = asset_desc.tracks.join(",");
                if joined.is_empty() { "-".to_owned() } else { joined }
            },
        ));

        // 逐 sinf2 种子解析（hiro seed_context 通路）。
        let seed_ctx = lock_mutex(&self.classic_seed_ctx);
        let keys_by_track = derive_asset_keys_resolved(
            &asset.sinfs,
            asset.is_video(),
            true,
            &|sinf2| seed_ctx.resolve_seed(sinf2),
        )?;
        let key_names: Vec<String> = keys_by_track.keys().cloned().collect();
        log.info(&format!(
            "classic: derived {} track key(s) ({})",
            keys_by_track.len(),
            key_names.join(", ")
        ));
        let keys: BTreeMap<String, ClassicKey> = keys_by_track
            .iter()
            .map(|(name, material)| {
                (
                    name.clone(),
                    ClassicKey {
                        key: material.key.to_vec(),
                        iv: material.iv.to_vec(),
                    },
                )
            })
            .collect();

        // dispatch 元数据缺失时退回资产自带的 metadata。
        let mut dispatch_meta = extract_dispatch_metadata(options.doc, options.adam_id);
        if dispatch_meta.is_none() && !asset.metadata.is_empty() {
            let meta = &asset.metadata;
            let get = |key: &str| meta.get(key).cloned().unwrap_or_default();
            let mut track = CatalogTrack::new(options.adam_id);
            if !get("itemId").is_empty() {
                track.adam_id = get("itemId");
            }
            track.title = get("itemName");
            track.artist = get("artistName");
            track.album = get("playlistName");
            track.album_artist = get("artistName");
            track.genre = get("genre");
            track.release_date = get("releaseDate");
            track.duration_ms = parse_positive_int(&get("duration"));
            track.sample_rate = parse_positive_int(&get("sampleRate"));
            track.artwork_url = asset.artwork_url.clone();
            if !asset.kind.is_empty() {
                track.kind = asset.kind.clone();
            } else if !options.link.kind.is_empty() {
                track.kind = options.link.kind.clone();
            }
            dispatch_meta = Some(track);
        }

        let mut resolved_track = options.track_meta.cloned();
        if resolved_track.is_none() && (options.embed_metadata || outputs.needs_artwork()) {
            resolved_track = self.resolve_song_meta(ctx, options.link, options.adam_id);
        }
        let merged_track = merge_catalog_tracks(resolved_track.as_ref(), dispatch_meta.as_ref());
        let (media_meta, meta_info) = self.prepare_media_metadata(
            ctx,
            merged_track.as_ref(),
            &PrepareMediaMetadataOptions {
                link: options.link,
                adam_id: options.adam_id,
                embed_metadata: options.embed_metadata,
                outputs: Some(outputs),
                artwork_size: options.artwork_size,
                artwork_format: options.artwork_format,
            },
        );

        let mut resolved_target = options.target.to_path_buf();
        if let Some(resolver) = options.target_resolver {
            let (codec_tag, quality_tag) = stream_template_tags(None, Some(asset));
            resolved_target = resolver(&codec_tag, &quality_tag, merged_track.as_ref())?;
            if let Some(parent) = resolved_target.parent() {
                if !parent.as_os_str().is_empty() {
                    fs::create_dir_all(parent)
                        .map_err(|e| Error::new(format!("create output dir: {e}")))?;
                }
            }
            if let Some(position) = options.cover_position {
                lock_mutex(&ctx.cover_positions).insert(resolved_target.clone(), position);
            }
        }

        let enriched =
            enrich_track_metadata(media_meta.as_ref(), merged_track.as_ref(), options.adam_id);
        let download = download_and_decrypt_classic(
            &ctx.traced_http,
            asset,
            &keys,
            &resolved_target,
            &ClassicDownloadOptions {
                headers: options.cdn_headers,
                overwrite: options.overwrite,
                metadata: enriched.as_ref(),
                faststart: options.faststart,
                progressive: ctx.progressive,
                resume: ctx.resume,
                fsync: ctx.fsync,
                streamer: Some(&*self.http as &dyn reprise_net::http::HttpStream),
                ..ClassicDownloadOptions::default()
            },
        )?;

        let sidecars = write_track_sidecars(&download.path, &meta_info, ctx, outputs, options.overwrite);
        let out_bytes = fs::metadata(&download.path)
            .map_err(|e| Error::new(format!("stat output: {e}")))?
            .len();
        log.info(&format!(
            "done: wrote {} ({}, {} bytes)",
            download.path.display(),
            format_bytes(out_bytes),
            out_bytes
        ));

        let chunk_verification = download.chunk_verification.as_ref();
        // Batch-read the session_core fields used in the JSON below; holding a
        // guard across the `json!` macro would deadlock on the second lock.
        let (relogged_in, fps_cert) = {
            let core = lock_mutex(&ctx.session_core);
            (core.relogged_in, core.cert_info.clone())
        };
        Ok(json!({
            "source": ctx.normalized_source.as_str(),
            "protocol": "classic",
            "link": options.link.to_json(),
            "quality": options.quality,
            "video_quality": options.video_quality.unwrap_or(""),
            "variant": or_default(&asset.flavor, "classic"),
            "key_uri": "classic:sinf2",
            "key_uris": key_names.iter()
                .map(|name| format!("classic:sinf2:{name}"))
                .collect::<Vec<_>>(),
            "classic": {
                "asset": {
                    "flavor": asset_desc.flavor,
                    "quality_tier": asset_desc.quality_tier,
                    "resolution": asset_desc.resolution,
                    "file_size": asset_desc.file_size,
                    "file_extension": asset_desc.file_extension,
                    "kind": asset_desc.kind,
                    "tracks": asset_desc.tracks,
                    "has_chunks": asset_desc.has_chunks,
                },
                "tracks_decrypted": download.stats.tracks_decrypted,
                "boxes_patched": {
                    "mp4a": download.stats.boxes_patched.mp4a,
                    "avc1": download.stats.boxes_patched.avc1,
                    "c608": download.stats.boxes_patched.c608,
                    "free": download.stats.boxes_patched.free,
                },
                "chunk_verification": chunk_verification.map(|report| json!({
                    "ok": report.ok,
                    "actual_size": report.actual_size,
                    "expected_size": report.expected_size,
                    "md5_checked": report.md5_checked,
                    "chunks_checked": report.chunks_checked,
                    "warnings": report.warnings,
                    "errors": report.errors,
                })),
            },
            "output": download.path.to_string_lossy(),
            "bytes": out_bytes,
            "metadata_applied": meta_info.metadata_applied || download.metadata_applied,
            "lyrics_status": sidecars.lyrics_status,
            "lyrics_sidecar": sidecars.lyrics_sidecar,
            "artwork_embedded": sidecars.artwork_embedded,
            "artwork_sidecar": sidecars.artwork_sidecar,
            "faststart": download.faststart,
            "concurrency": options.concurrency,
            "relogged_in": relogged_in,
            "precheck": ctx.precheck,
            "verification": {
                "ok": chunk_verification.map(|report| report.ok).unwrap_or(true),
                "warnings": chunk_verification
                    .map(|report| report.warnings.clone())
                    .unwrap_or_default(),
                "actual": {
                    "bytes": out_bytes,
                    "tracks_decrypted": download.stats.tracks_decrypted,
                },
            },
            "control_requests": ctx.traced_http.control_requests().iter().map(|entry| json!({
                "method": entry.method,
                "host": entry.host,
                "path": entry.path,
                "status": entry.status,
            })).collect::<Vec<_>>(),
            "media_request_count": ctx.traced_http.media_request_count(),
            "fps_cert": fps_cert,
        }))
    }
}