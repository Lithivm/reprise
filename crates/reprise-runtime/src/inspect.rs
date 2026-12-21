//! `run --dry-run` inspect 模式（零媒体请求、不落盘）。
//!
//! 移植自 hiro `cli.py` `_run_inspect` 的 dry-run 路径（AGPL-3.0-only）：
//! 解析 URL / 集合目录、预取 dispatch + master playlist（`prefetch_track_stream`，
//! 不拉 segment / CKC）、复用 run 的命名与目录规划，输出每个曲目的计划输出路径
//! 与选中变体。目录规划走 `plan_batch_output_dir` / `plan_single_output`，
//! 不创建任何目录或文件。

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use reprise_auth::live::catalog::{
    extract_dispatch_metadata, CatalogCollection, CatalogTrack,
};
use reprise_crypto::m3u8::Variant;
use reprise_net::classic::{
    describe_classic_asset, extract_classic_assets, select_classic_asset, ClassicAsset,
};
use reprise_net::dispatch::plist_to_json;
use reprise_net::error::{Error, Result};
use reprise_net::log::{get_logger, sanitize_url};
use reprise_net::urls::{
    parse_link, parse_track_selection, select_collection_stream_tags,
    validate_dir_template, validate_disc_dir_template, validate_name_template,
    validate_quality, validate_quality_priority, validate_template_tag, validate_video_quality,
    StoreLink, DEFAULT_NAME_TEMPLATE, DEFAULT_PLAYLIST_NAME_TEMPLATE,
};
use serde_json::{json, Map, Value};

use crate::prefetch::{dir_group_key, PrefetchTrackOptions};
use crate::run::{
    batch_naming_track, is_collection_link, is_directory_output, plan_batch_output_dir,
    plan_single_output, track_output_dir, unique_batch_target, RunOptions,
    BatchTargetOptions, SingleOutputOptions, TrackDirOptions,
};
use crate::run_context::PrepareRunContextOptions;
use crate::runtime::Runtime;
use crate::session::expanduser;
use crate::single_track::TrackError;

struct InspectItem {
    link: StoreLink,
    adam_id: String,
    track_meta: Option<CatalogTrack>,
    kind: String,
    collection_kind: String,
    playlist_name: Option<String>,
    playlist_index: Option<i64>,
    collection_index: Option<i64>,
    collection_id: String,
}

struct ResolvedItem {
    link: StoreLink,
    adam_id: String,
    kind: String,
    collection_kind: String,
    playlist_name: Option<String>,
    playlist_index: Option<i64>,
    merged: Option<CatalogTrack>,
    title: String,
    artist: String,
    album: String,
    codec_tag: String,
    quality_tag: String,
    rank: Vec<i64>,
    group_key: Option<String>,
    protocol: ResolvedProtocol,
}

enum ResolvedProtocol {
    Hls {
        variant: Variant,
        effective_quality: String,
    },
    Classic {
        selected_asset: Value,
    },
}

fn variant_channels(audio: &str) -> Option<i64> {
    let lower = audio.to_lowercase();
    let tokens: Vec<&str> = lower
        .split('-')
        .filter(|token| !token.is_empty())
        .collect();
    if tokens.contains(&"mono") {
        return Some(1);
    }
    if tokens
        .iter()
        .any(|token| matches!(*token, "stereo" | "binaural" | "downmix"))
    {
        return Some(2);
    }
    if tokens.contains(&"5.1") {
        return Some(6);
    }
    if tokens.contains(&"7.1") {
        return Some(8);
    }
    for token in tokens {
        if token.len() > 2 && token.ends_with("ch") {
            if let Ok(count) = token[..token.len() - 2].parse::<i64>() {
                return Some(count);
            }
        }
    }
    None
}

fn serialize_variant(variant: &Variant) -> Value {
    let tier = if variant.is_hi_res() {
        "hi-res"
    } else if variant.is_alac() {
        "alac"
    } else if variant.is_atmos() {
        "atmos"
    } else if variant.is_ac3() {
        "ac3"
    } else if variant.is_aac() {
        "aac"
    } else {
        "other"
    };
    let sample_rate = variant.sample_rate();
    let bit_depth = variant.bit_depth();
    json!({
        "quality_tier": tier,
        "audio": variant.audio,
        "codecs": variant.codecs,
        "bandwidth": variant.bandwidth,
        "bitrate_kbps": variant.bandwidth / 1000,
        "sample_rate": if sample_rate > 0 { json!(sample_rate) } else { Value::Null },
        "bit_depth": if bit_depth > 0 { json!(bit_depth) } else { Value::Null },
        "resolution": if variant.resolution.is_empty() { Value::Null } else { json!(variant.resolution) },
        "average_bandwidth": if variant.average_bandwidth > 0 { json!(variant.average_bandwidth) } else { Value::Null },
        "channels": variant_channels(&variant.audio),
        "uri": variant.uri,
    })
}

fn serialize_classic_asset(asset: &ClassicAsset) -> Value {
    let desc = describe_classic_asset(asset);
    json!({
        "flavor": desc.flavor,
        "quality_tier": desc.quality_tier,
        "resolution": desc.resolution,
        "file_size": desc.file_size,
        "file_extension": desc.file_extension,
        "kind": desc.kind,
        "tracks": desc.tracks,
        "has_chunks": desc.has_chunks,
    })
}

fn failed_entry(url: &str, adam_id: Option<&str>, title: &str, error_type: &str, error: &str) -> Value {
    json!({
        "url": url,
        "adam_id": adam_id,
        "title": title,
        "error_type": error_type,
        "error": error,
    })
}

fn queue_collection(
    queue: &mut Vec<InspectItem>,
    collection: &CatalogCollection,
    link: &StoreLink,
    selected: Vec<CatalogTrack>,
    collection_index: i64,
) {
    let is_playlist = collection.kind == "playlist";
    for (pos, track) in selected.into_iter().enumerate() {
        let track_link = StoreLink {
            kind: if matches!(track.kind.as_str(), "music-video" | "music-videos") {
                "music-video".to_owned()
            } else {
                "song".to_owned()
            },
            resource_id: track.adam_id.clone(),
            storefront: Some(collection.storefront.clone()),
            url: link.url.clone(),
            track_id: Some(track.adam_id.clone()),
        };
        queue.push(InspectItem {
            link: track_link,
            adam_id: track.adam_id.clone(),
            track_meta: Some(track.clone()),
            kind: track.kind.clone(),
            collection_kind: collection.kind.clone(),
            playlist_name: if is_playlist {
                Some(collection.title.clone())
            } else {
                None
            },
            playlist_index: if is_playlist {
                Some((pos + 1) as i64)
            } else {
                None
            },
            collection_index: Some(collection_index),
            collection_id: collection.resource_id.clone(),
        });
    }
}

impl Runtime {
    /// `run --dry-run`：解析并规划下载但不拉取任何媒体段、不创建目录/文件。
    ///
    /// 输入语义与 hiro `cli.py` `_run_inspect`（dry-run 分支）一致：单 URL 指向
    /// 集合时按集合规划；`batch_mode` 时多 URL 逐个解析、失败项进 `failed`。
    pub fn dry_run(
        &self,
        urls: &[String],
        options: &RunOptions,
        batch_mode: bool,
    ) -> Result<Value> {
        let log = get_logger("runtime");
        let quality = validate_quality(&options.quality)?;
        let video_quality = validate_video_quality(&options.video_quality)?;
        validate_artwork_format_if_present(options)?;
        if let Some(tracks) = options.tracks.as_deref() {
            parse_track_selection(tracks)?;
        }
        if let Some(template) = &options.name_template {
            validate_name_template(template)?;
        }
        if let Some(template) = &options.playlist_name_template {
            validate_name_template(template)?;
        }
        if let Some(template) = &options.dir_template {
            validate_dir_template(template)?;
        }
        if let Some(template) = &options.playlist_dir_template {
            validate_dir_template(template)?;
        }
        let disc_dir_template = match options.disc_dir_template.as_deref() {
            Some(raw) => Some(validate_disc_dir_template(raw)?),
            None => None,
        };
        let explicit_tag = validate_template_tag(&options.explicit_tag, "explicit_tag")?;
        let clean_tag = validate_template_tag(&options.clean_tag, "clean_tag")?;
        let apple_master_tag =
            validate_template_tag(&options.apple_master_tag, "apple_master_tag")?;
        let effective_template = options
            .name_template
            .as_deref()
            .unwrap_or(DEFAULT_NAME_TEMPLATE)
            .to_owned();
        let quality_priority = match options.quality_priority.as_deref() {
            Some(spec) => validate_quality_priority(spec)?,
            None => Vec::new(),
        };
        let url_list: Vec<String> = urls
            .iter()
            .map(|url| url.trim().to_owned())
            .filter(|url| !url.is_empty())
            .collect();
        if url_list.is_empty() {
            return Err(Error::new(
                "at least one URL is required for batch run",
            ));
        }

        let mut failed: Vec<Value> = Vec::new();
        let mut collections: Vec<Value> = Vec::new();
        let mut station_links: Vec<StoreLink> = Vec::new();
        let mut queue: Vec<InspectItem> = Vec::new();
        let mut is_collection_or_batch = batch_mode;

        let first_link = if batch_mode {
            None
        } else {
            let link = parse_link(&url_list[0])?;
            if link.kind == "station" {
                return Err(Error::new(
                    "radio/station playback is not implemented yet (deferred as optional work)",
                ));
            }
            Some(link)
        };

        let mut ctx = self.prepare_run_context(&PrepareRunContextOptions {
            store_state: options.store_state.as_deref(),
            source: &options.source,
            session_path: options.session_path.as_deref(),
            cert_path: options.cert_path.as_deref(),
            relogin: options.relogin,
            email: options.email.as_deref(),
            password_file: options.password_file.as_deref(),
            password_provider: None,
            two_factor: options.two_factor.as_deref(),
            skip_precheck: options.skip_precheck,
            lease: options.lease,
        })?;
        ctx.quality_priority = quality_priority.clone();
        ctx.save_playlist = options.save_playlist;
        if let Some(token) = &options.media_user_token {
            let mut core = crate::run_context::lock_mutex(&ctx.session_core);
            core.media_user_token = Some(token.clone());
            core.media_user_token_source = Some("explicit".to_owned());
        }

        if let Some(link) = first_link {
            self.run_subscription_precheck(&mut ctx)
                .map_err(|error| Error::new(error.to_string()))?;
            if is_collection_link(&link) {
                is_collection_or_batch = true;
                let collection = self.resolve_catalog(&mut ctx, &link)?;
                let selected = reprise_net::urls::select_tracks(
                    &collection.tracks,
                    options.tracks.as_deref(),
                )?;
                let mut collection_dict = collection.to_dict();
                collection_dict.insert("selected_tracks".to_owned(), json!(selected.len()));
                collections.push(Value::Object(collection_dict));
                let col_idx = (collections.len() - 1) as i64;
                queue_collection(&mut queue, &collection, &link, selected, col_idx);
            } else {
                let adam_id = link
                    .track_id
                    .clone()
                    .unwrap_or_else(|| link.resource_id.clone());
                let single_kind = if matches!(link.kind.as_str(), "music-video" | "music-videos") {
                    "music-video"
                } else {
                    "song"
                };
                if let Some(tracks) = options.tracks.as_deref() {
                    reprise_net::urls::select_tracks(&[adam_id.clone()], Some(tracks))?;
                }
                let single_meta = self.resolve_song_meta(&ctx, &link, &adam_id);
                queue.push(InspectItem {
                    link: link.clone(),
                    adam_id,
                    track_meta: single_meta,
                    kind: link.kind.clone(),
                    collection_kind: single_kind.to_owned(),
                    playlist_name: None,
                    playlist_index: None,
                    collection_index: None,
                    collection_id: String::new(),
                });
            }
        } else {
            let mut parsed_links: Vec<StoreLink> = Vec::new();
            for raw_url in &url_list {
                match parse_link(raw_url) {
                    Ok(link) => parsed_links.push(link),
                    Err(error) => {
                        log.error(&format!(
                            "batch input invalid ({}): {}",
                            sanitize_url(raw_url),
                            error
                        ));
                        failed.push(failed_entry(
                            raw_url,
                            None,
                            "",
                            "Error",
                            &error.to_string(),
                        ));
                    }
                }
            }
            let all_stations = !parsed_links.is_empty()
                && parsed_links.iter().all(|link| link.kind == "station")
                && failed.is_empty();
            if !all_stations {
                self.run_subscription_precheck(&mut ctx)
                    .map_err(|error| Error::new(error.to_string()))?;
            }
            for link in parsed_links {
                if link.kind == "station" {
                    station_links.push(link);
                    continue;
                }
                if is_collection_link(&link) {
                    let collection = match self.resolve_catalog(&mut ctx, &link) {
                        Ok(collection) => collection,
                        Err(error) => {
                            log.error(&format!(
                                "catalog resolution failed ({} {}): {}",
                                link.kind, link.resource_id, error
                            ));
                            failed.push(failed_entry(
                                &link.url,
                                Some(&link.resource_id),
                                "",
                                "Error",
                                &error.to_string(),
                            ));
                            continue;
                        }
                    };
                    let selected = match reprise_net::urls::select_tracks(
                        &collection.tracks,
                        options.tracks.as_deref(),
                    ) {
                        Ok(selected) => selected,
                        Err(error) => {
                            log.error(&format!(
                                "catalog resolution failed ({} {}): {}",
                                link.kind, link.resource_id, error
                            ));
                            failed.push(failed_entry(
                                &link.url,
                                Some(&link.resource_id),
                                "",
                                "Error",
                                &error.to_string(),
                            ));
                            continue;
                        }
                    };
                    let mut collection_dict = collection.to_dict();
                    collection_dict
                        .insert("selected_tracks".to_owned(), json!(selected.len()));
                    collections.push(Value::Object(collection_dict));
                    let col_idx = (collections.len() - 1) as i64;
                    queue_collection(&mut queue, &collection, &link, selected, col_idx);
                } else {
                    let adam_id = link
                        .track_id
                        .clone()
                        .unwrap_or_else(|| link.resource_id.clone());
                    let single_kind =
                        if matches!(link.kind.as_str(), "music-video" | "music-videos") {
                            "music-video"
                        } else {
                            "song"
                        };
                    let single_meta = self.resolve_song_meta(&ctx, &link, &adam_id);
                    let kind = link.kind.clone();
                    queue.push(InspectItem {
                        link,
                        adam_id,
                        track_meta: single_meta,
                        kind,
                        collection_kind: single_kind.to_owned(),
                        playlist_name: None,
                        playlist_index: None,
                        collection_index: None,
                        collection_id: String::new(),
                    });
                }
            }
        }

        let out_dir: Option<PathBuf> = if is_collection_or_batch {
            Some(plan_batch_output_dir(options.out.as_deref())?)
        } else {
            None
        };

        let total_queue = queue.len();
        let mut resolved: Vec<ResolvedItem> = Vec::new();
        for (pos, item) in queue.into_iter().enumerate() {
            let position = pos + 1;
            let prefetch = self.prefetch_track_stream(
                &ctx,
                &PrefetchTrackOptions {
                    link: &item.link,
                    adam_id: &item.adam_id,
                    quality: &quality,
                    quality_priority: &quality_priority,
                    video_quality: &video_quality,
                },
            );
            let stream = match prefetch {
                Ok(stream) => stream,
                Err(error) => {
                    if !is_collection_or_batch {
                        return Err(Error::new(error.to_string()));
                    }
                    let error_type = match &error {
                        TrackError::Session(_) => "SessionExpired",
                        TrackError::Net(_) => "Error",
                    };
                    log.error(&format!(
                        "track {}/{} inspect failed (id={}): {}",
                        position, total_queue, item.adam_id, error
                    ));
                    failed.push(json!({
                        "index": position,
                        "url": item.link.url,
                        "adam_id": item.adam_id,
                        "title": item.track_meta.as_ref().map(|track| track.title.clone()).unwrap_or_default(),
                        "error_type": error_type,
                        "error": error.to_string(),
                    }));
                    continue;
                }
            };
            let dispatch_meta = stream
                .doc
                .as_ref()
                .and_then(|doc| extract_dispatch_metadata(Some(&plist_to_json(doc)), &item.adam_id));
            let merged = crate::song_meta::merge_catalog_tracks(
                item.track_meta.as_ref(),
                dispatch_meta.as_ref(),
            );
            let mut title = merged.as_ref().map(|track| track.title.clone()).unwrap_or_default();
            let mut artist = merged.as_ref().map(|track| track.artist.clone()).unwrap_or_default();
            let album = merged.as_ref().map(|track| track.album.clone()).unwrap_or_default();
            let item_kind = item.collection_kind.clone();
            let playlist_name = if item_kind == "playlist" {
                item.playlist_name.clone()
            } else {
                None
            };
            let group_key = dir_group_key(
                merged.as_ref(),
                &item_kind,
                item.collection_index,
                &item.collection_id,
                playlist_name.as_deref(),
            );
            let protocol = match stream.variant.clone() {
                Some(variant) => ResolvedProtocol::Hls {
                    variant,
                    effective_quality: stream.quality.clone(),
                },
                None => {
                    let assets = stream
                        .doc
                        .as_ref()
                        .map(extract_classic_assets)
                        .unwrap_or_default();
                    let prefer_video =
                        matches!(item.kind.as_str(), "music-video" | "music-videos")
                            || assets.iter().any(|asset| asset.is_video());
                    let asset = match select_classic_asset(
                        &assets,
                        Some(&video_quality),
                        prefer_video,
                    ) {
                        Ok(asset) => asset,
                        Err(error) => {
                            if !is_collection_or_batch {
                                return Err(Error::new(error.to_string()));
                            }
                            log.error(&format!(
                                "track {}/{} inspect failed (id={}): {}",
                                position, total_queue, item.adam_id, error
                            ));
                            failed.push(json!({
                                "index": position,
                                "url": item.link.url,
                                "adam_id": item.adam_id,
                                "title": item.track_meta.as_ref().map(|track| track.title.clone()).unwrap_or_default(),
                                "error_type": "Error",
                                "error": error.to_string(),
                            }));
                            continue;
                        }
                    };
                    if title.is_empty() {
                        if let Some(value) = asset.metadata.get("itemName") {
                            title = value.clone();
                        }
                    }
                    if artist.is_empty() {
                        if let Some(value) = asset.metadata.get("artistName") {
                            artist = value.clone();
                        }
                    }
                    ResolvedProtocol::Classic {
                        selected_asset: serialize_classic_asset(asset),
                    }
                }
            };
            resolved.push(ResolvedItem {
                link: item.link,
                adam_id: item.adam_id,
                kind: item.kind,
                collection_kind: item.collection_kind,
                playlist_name: item.playlist_name,
                playlist_index: item.playlist_index,
                merged,
                title,
                artist,
                album,
                codec_tag: stream.codec_tag,
                quality_tag: stream.quality_tag,
                rank: stream.rank,
                group_key,
                protocol,
            });
        }

        // 目录组共享 (codec, quality) 标签（hiro dry-run 预计算）。
        let mut group_candidates: HashMap<String, Vec<(Vec<i64>, String, String)>> = HashMap::new();
        for item in &resolved {
            if let Some(key) = &item.group_key {
                group_candidates
                    .entry(key.clone())
                    .or_default()
                    .push((
                        item.rank.clone(),
                        item.codec_tag.clone(),
                        item.quality_tag.clone(),
                    ));
            }
        }
        let mut group_tags: HashMap<String, (String, String)> = HashMap::new();
        for (key, candidates) in group_candidates {
            let tags = select_collection_stream_tags(candidates);
            if !tags.0.is_empty() || !tags.1.is_empty() {
                group_tags.insert(key, tags);
            }
        }

        let mut entries: Vec<Value> = Vec::new();
        let mut used_names: HashSet<String> = HashSet::new();
        let mut planned_dirs: Vec<PathBuf> = Vec::new();
        for (idx, item) in resolved.into_iter().enumerate() {
            let position = idx + 1;
            let (dir_codec, dir_quality) = item
                .group_key
                .as_deref()
                .and_then(|key| group_tags.get(key))
                .map(|(codec, quality)| (codec.as_str(), quality.as_str()))
                .unwrap_or((item.codec_tag.as_str(), item.quality_tag.as_str()));
            let target: PathBuf = if is_collection_or_batch {
                let naming_track = batch_naming_track(
                    item.merged.as_ref(),
                    &item.adam_id,
                    &item.kind,
                );
                let out_dir_ref = out_dir.as_ref().expect("collection output dir");
                let item_playlist = item.collection_kind == "playlist";
                let item_playlist_name = if item_playlist {
                    item.playlist_name.as_deref()
                } else {
                    None
                };
                let item_template = if item_playlist && options.name_template.is_none() {
                    options
                        .playlist_name_template
                        .as_deref()
                        .unwrap_or(DEFAULT_PLAYLIST_NAME_TEMPLATE)
                } else {
                    effective_template.as_str()
                };
                let item_dir = track_output_dir(
                    out_dir_ref,
                    &naming_track,
                    &item.collection_kind,
                    &TrackDirOptions {
                        is_default: options.default_dir_layout.unwrap_or(options.out.is_none()),
                        dir_template: options.dir_template.as_deref(),
                        playlist_dir_template: options.playlist_dir_template.as_deref(),
                        disc_dir_template: disc_dir_template.as_deref(),
                        playlist_name: item_playlist_name,
                        playlist_artist: None,
                        codec: Some(dir_codec),
                        quality: Some(dir_quality),
                        explicit_tag: &explicit_tag,
                        clean_tag: &clean_tag,
                        apple_master_tag: &apple_master_tag,
                    },
                )?;
                planned_dirs.push(item_dir.clone());
                unique_batch_target(
                    &item_dir,
                    &naming_track,
                    item_template,
                    &mut used_names,
                    &BatchTargetOptions {
                        playlist_index: if item_playlist {
                            item.playlist_index
                        } else {
                            None
                        },
                        playlist_name: item_playlist_name,
                        playlist_artist: None,
                        codec: Some(&item.codec_tag),
                        quality: Some(&item.quality_tag),
                        explicit_tag: &explicit_tag,
                        clean_tag: &clean_tag,
                        apple_master_tag: &apple_master_tag,
                    },
                )?
            } else {
                let out_raw = options.out.as_deref();
                let out_is_dir = is_directory_output(out_raw)
                    || (options.default_dir_layout == Some(true)
                        && out_raw.is_some()
                        && expanduser(out_raw.unwrap_or("")).extension().is_none());
                let use_name_template =
                    out_raw.is_none() || out_is_dir || options.name_template.is_some();
                plan_single_output(
                    out_raw,
                    &item.adam_id,
                    &item.link.kind,
                    &SingleOutputOptions {
                        track: item.merged.as_ref(),
                        name_template: if use_name_template {
                            Some(effective_template.as_str())
                        } else {
                            None
                        },
                        dir_template: options.dir_template.as_deref(),
                        disc_dir_template: disc_dir_template.as_deref(),
                        default_dir_layout: options.default_dir_layout,
                        codec: Some(&item.codec_tag),
                        quality: Some(&item.quality_tag),
                        explicit_tag: &explicit_tag,
                        clean_tag: &clean_tag,
                        apple_master_tag: &apple_master_tag,
                    },
                )?
            };
            let output = target.to_string_lossy().into_owned();
            match item.protocol {
                ResolvedProtocol::Classic { selected_asset } => {
                    log.info(&format!(
                        "dry-run: {}/{} id={}{} classic -> {}",
                        position,
                        total_queue,
                        item.adam_id,
                        if item.title.is_empty() {
                            String::new()
                        } else {
                            format!(" title={:?}", item.title)
                        },
                        output
                    ));
                    entries.push(json!({
                        "index": position,
                        "url": item.link.url,
                        "adam_id": item.adam_id,
                        "kind": item.kind,
                        "protocol": "classic",
                        "title": item.title,
                        "artist": item.artist,
                        "album": item.album,
                        "output": output,
                        "video_quality": video_quality,
                        "selected_asset": selected_asset,
                    }));
                }
                ResolvedProtocol::Hls {
                    variant,
                    effective_quality,
                } => {
                    log.info(&format!(
                        "dry-run: {}/{} id={}{} quality={} ({}) -> {}",
                        position,
                        total_queue,
                        item.adam_id,
                        if item.title.is_empty() {
                            String::new()
                        } else {
                            format!(" title={:?}", item.title)
                        },
                        effective_quality,
                        if variant.audio.is_empty() {
                            variant.codecs.as_str()
                        } else {
                            variant.audio.as_str()
                        },
                        output
                    ));
                    entries.push(json!({
                        "index": position,
                        "url": item.link.url,
                        "adam_id": item.adam_id,
                        "kind": item.kind,
                        "title": item.title,
                        "artist": item.artist,
                        "album": item.album,
                        "track_number": item.merged.as_ref().and_then(|track| track.track_number),
                        "disc_number": item.merged.as_ref().and_then(|track| track.disc_number),
                        "duration_ms": item.merged.as_ref().and_then(|track| track.duration_ms),
                        "output": output,
                        "quality": effective_quality,
                        "selected_variant": serialize_variant(&variant),
                    }));
                }
            }
        }

        for station_link in station_links {
            log.error(&format!(
                "station inspect failed ({}): radio/station playback is not implemented yet",
                station_link.resource_id
            ));
            failed.push(failed_entry(
                &station_link.url,
                Some(&station_link.resource_id),
                "",
                "NotImplemented",
                "radio/station playback is not implemented yet (deferred as optional work)",
            ));
        }

        let summary_out_dir: Option<PathBuf> = match &out_dir {
            Some(dir) if !batch_mode && !planned_dirs.is_empty() => {
                let mut unique: Vec<&PathBuf> = Vec::new();
                for planned in &planned_dirs {
                    if !unique.contains(&planned) {
                        unique.push(planned);
                    }
                }
                if unique.len() == 1 {
                    Some(unique[0].clone())
                } else {
                    Some(dir.clone())
                }
            }
            other => other.clone(),
        };
        let control_requests: Vec<Value> = ctx
            .traced_http
            .control_requests()
            .iter()
            .map(|request| {
                json!({
                    "method": request.method,
                    "host": request.host,
                    "path": request.path,
                    "status": request.status,
                })
            })
            .collect();
        let mut summary = Map::new();
        summary.insert("mode".to_owned(), json!("dry-run"));
        summary.insert("dry_run".to_owned(), json!(true));
        summary.insert(
            "source".to_owned(),
            json!(ctx.normalized_source.as_str()),
        );
        summary.insert("inputs".to_owned(), json!(url_list));
        summary.insert("collections".to_owned(), json!(collections));
        summary.insert("quality".to_owned(), json!(quality));
        summary.insert("name_template".to_owned(), json!(effective_template));
        summary.insert(
            "output_dir".to_owned(),
            summary_out_dir
                .as_ref()
                .map(|dir| json!(dir.to_string_lossy()))
                .unwrap_or(Value::Null),
        );
        summary.insert(
            "total".to_owned(),
            json!(entries.len() + failed.len()),
        );
        summary.insert("planned_count".to_owned(), json!(entries.len()));
        summary.insert("failed_count".to_owned(), json!(failed.len()));
        summary.insert("tracks".to_owned(), json!(entries));
        summary.insert("failed".to_owned(), json!(failed));
        summary.insert(
            "precheck".to_owned(),
            ctx.precheck.clone().unwrap_or(Value::Null),
        );
        summary.insert("control_requests".to_owned(), json!(control_requests));
        summary.insert(
            "media_request_count".to_owned(),
            json!(ctx.traced_http.media_request_count()),
        );
        Ok(Value::Object(summary))
    }
}

fn validate_artwork_format_if_present(options: &RunOptions) -> Result<()> {
    reprise_auth::live::artwork::validate_artwork_format(&options.artwork_format)
        .map(|_| ())
        .map_err(|error| Error::new(error.to_string()))
}
