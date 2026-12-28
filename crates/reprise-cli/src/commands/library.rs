//! `reprise library`：本地资料库命令（与 GUI 共用 `reprise-runtime::library`）。
//!
//! 薄壳：参数解析、DB 打开、JSON 渲染；扫描/编辑/封面/响度/MusicBrainz 逻辑
//! 全在 `reprise-runtime/src/library`。配置根目录走 `[library].roots`，不消费
//! CLI 的 `[defaults]` 等键（与 GUI 配置不互通）。

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde_json::json;
use serde_json::Value;

use reprise_net::error::{Error, Result};
use reprise_net::UreqClient;
use reprise_runtime::library::{
    self, AlbumDetail, AlbumSort, AlbumSummary, FieldPatch, LibraryConfig, LibraryDb, ReplayGainTags,
    ScanReport, TagPatch, TrackRow,
};

use crate::cli::{LibraryCommand, TagPatchArgs};
use crate::output::{emit_action_output, emit_action_result, exit_codes};

pub fn execute(
    args: &crate::cli::LibraryArgs,
    config: Option<&str>,
    json: bool,
    quiet: bool,
) -> Result<i32> {
    let config_path = resolve_config_path(config);
    match &args.command {
        LibraryCommand::Roots(a) => roots(a, &config_path, json, quiet),
        LibraryCommand::Scan(a) => scan(a, &config_path, json, quiet),
        LibraryCommand::List(a) => list(a, json, quiet),
        LibraryCommand::Show(a) => show(a, json, quiet),
        LibraryCommand::Search(a) => search(a, json, quiet),
        LibraryCommand::Edit(a) => edit(a, &config_path, json, quiet),
        LibraryCommand::BatchEdit(a) => batch_edit(a, &config_path, json, quiet),
        LibraryCommand::Cover(a) => cover(a, &config_path, json, quiet),
        LibraryCommand::Mb(a) => mb(a, json, quiet),
        LibraryCommand::MbApply(a) => mb_apply(a, &config_path, json, quiet),
        LibraryCommand::Loudness(a) => loudness(a, &config_path, json, quiet),
        LibraryCommand::Delete(a) => delete(a, &config_path, json, quiet),
    }
}

fn resolve_config_path(explicit: Option<&str>) -> PathBuf {
    let cwd = std::env::current_dir().unwrap_or_default();
    match explicit {
        Some(raw) => {
            let path = Path::new(raw);
            if path.is_absolute() {
                path.to_path_buf()
            } else {
                cwd.join(path)
            }
        }
        None => cwd.join("reprise.toml"),
    }
}

pub(crate) fn read_lines(path: &str) -> Result<Vec<String>> {
    let text = if path == "-" {
        use std::io::Read;
        let mut buf = String::new();
        std::io::stdin()
            .read_to_string(&mut buf)
            .map_err(|e| Error::new(format!("read stdin: {e}")))?;
        buf
    } else {
        std::fs::read_to_string(path)
            .map_err(|e| Error::new(format!("read {path}: {e}")))?
    };
    Ok(text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(str::to_owned)
        .collect())
}

fn open_db(state: &str) -> Result<LibraryDb> {
    LibraryDb::open(&Path::new(state).join("library.db"))
}

fn rescan(config_path: &Path, state: &str) -> Result<ScanReport> {
    let roots = LibraryConfig::load(config_path).roots;
    let mut db = open_db(state)?;
    library::scan(&mut db, &roots, &library::ScanOptions::default())
}

fn finish(json: bool, quiet: bool, payload: &Value, summary: &str) -> Result<i32> {
    emit_action_output(json, quiet, payload, summary);
    Ok(exit_codes::OK)
}

fn album_json(a: &AlbumSummary) -> Value {
    json!({
        "key": a.key,
        "title": a.title,
        "album_artist": a.album_artist,
        "year": a.year,
        "cover_path": a.cover_path,
        "track_count": a.track_count,
        "duration_ms": a.duration_ms,
    })
}

fn track_json(t: &TrackRow) -> Value {
    json!({
        "id": t.id,
        "album_key": t.album_key,
        "path": t.path,
        "file_size": t.file_size,
        "title": t.title,
        "artist": t.artist,
        "album_artist": t.album_artist,
        "album": t.album,
        "disc_no": t.disc_no,
        "track_no": t.track_no,
        "year": t.year,
        "genre": t.genre,
        "duration_ms": t.duration_ms,
        "format": t.format,
        "bitrate": t.bitrate,
        "sample_rate": t.sample_rate,
        "bits_per_sample": t.bits_per_sample,
        "cover_path": t.cover_path,
        "lyrics_path": t.lyrics_path,
    })
}

fn editable_json(t: &library::EditableTags, path: &str, meta: Option<&library::TrackMeta>) -> Value {
    let mut out = json!({
        "path": path,
        "title": t.title,
        "artist": t.artist,
        "album_artist": t.album_artist,
        "album": t.album,
        "year": t.year,
        "genre": t.genre,
        "track_no": t.track_no,
        "disc_no": t.disc_no,
    });
    if let Some(meta) = meta {
        out["format"] = json!(meta.format);
        out["duration_ms"] = json!(meta.duration_ms);
        out["bitrate"] = json!(meta.bitrate);
        out["sample_rate"] = json!(meta.sample_rate);
        out["bits_per_sample"] = json!(meta.bits_per_sample);
        out["has_embedded_cover"] = json!(meta.has_embedded_cover);
    }
    out
}

fn album_detail_or_err(db: &LibraryDb, key: &str) -> Result<AlbumDetail> {
    library::album_detail(db, key)?
        .ok_or_else(|| Error::new(format!("album not found: {key}")))
}

fn album_paths(db: &LibraryDb, key: &str) -> Result<Vec<String>> {
    Ok(album_detail_or_err(db, key)?
        .tracks
        .into_iter()
        .map(|t| t.path)
        .collect())
}

fn roots(
    args: &crate::cli::LibraryRootsArgs,
    config_path: &Path,
    json: bool,
    quiet: bool,
) -> Result<i32> {
    let mut cfg = LibraryConfig::load(config_path);
    let changed = if let Some(raw) = args.add.as_deref() {
        let path = library::config::absolute_path(raw);
        let added = cfg.add_root(path.clone());
        if added {
            cfg.save(config_path)?;
        }
        Some(json!({ "action": "add", "path": path, "added": added }))
    } else if let Some(raw) = args.remove.as_deref() {
        let path = library::config::absolute_path(raw);
        let removed = cfg.remove_root(&path);
        if removed {
            cfg.save(config_path)?;
        }
        Some(json!({ "action": "remove", "path": path, "removed": removed }))
    } else {
        None
    };
    let db = open_db(&args.common.state)?;
    let roots = library::list_roots(&db)?;
    let payload = json!({
        "config_path": config_path,
        "state_path": library::config::absolute_path(&args.common.state),
        "config": cfg.roots.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>(),
        "roots": roots.iter().map(|r| json!({
            "path": r.path,
            "offline": r.offline,
            "last_scan_at": r.last_scan_at,
        })).collect::<Vec<_>>(),
        "change": changed,
    });
    let summary = format!("library roots: {} configured", cfg.roots.len());
    finish(json, quiet, &payload, &summary)
}

fn scan(
    args: &crate::cli::LibraryCommon,
    config_path: &Path,
    json: bool,
    quiet: bool,
) -> Result<i32> {
    let roots = LibraryConfig::load(config_path).roots;
    let mut db = open_db(&args.state)?;
    let report = library::scan(&mut db, &roots, &library::ScanOptions::default())?;
    let payload = json!({
        "config_path": config_path,
        "state_path": library::config::absolute_path(&args.state),
        "roots": roots.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>(),
        "tracks_seen": report.tracks_seen,
        "processed": report.processed,
        "skipped": report.skipped,
        "missing_marked": report.missing_marked,
        "offline_roots": report.offline_roots,
        "errors": report.errors.iter().map(|e| json!({"path": e.path, "message": e.message})).collect::<Vec<_>>(),
        "cancelled": report.cancelled,
    });
    let summary = format!(
        "library scan: seen={} processed={} skipped={} missing={} errors={}",
        report.tracks_seen,
        report.processed,
        report.skipped,
        report.missing_marked,
        report.errors.len()
    );
    finish(json, quiet, &payload, &summary)
}

fn list(args: &crate::cli::LibraryListArgs, json: bool, quiet: bool) -> Result<i32> {
    let sort = match args.sort.as_str() {
        "title-asc" => AlbumSort::TitleAsc,
        "title-desc" => AlbumSort::TitleDesc,
        "manual" => AlbumSort::TitleAsc,
        other => return Err(Error::new(format!("unknown --sort {other:?}; available: title-asc|title-desc|manual"))),
    };
    let db = open_db(&args.common.state)?;
    let albums = library::list_albums(&db, sort, args.filter.as_deref())?;
    let stats = library::stats(&db)?;
    let shown: Vec<_> = albums
        .iter()
        .skip(args.offset)
        .take(args.limit.unwrap_or(usize::MAX))
        .collect();
    let has_more = args.offset + shown.len() < albums.len();
    let payload = json!({
        "stats": {
            "albums": stats.albums,
            "tracks": stats.tracks,
            "duration_ms": stats.duration_ms,
        },
        "total": albums.len(),
        "offset": args.offset,
        "has_more": has_more,
        "albums": shown.iter().map(|a| album_json(a)).collect::<Vec<_>>(),
    });
    let summary = format!(
        "library: {} albums, {} tracks ({} shown)",
        stats.albums,
        stats.tracks,
        shown.len()
    );
    finish(json, quiet, &payload, &summary)
}

fn show(args: &crate::cli::LibraryShowArgs, json: bool, quiet: bool) -> Result<i32> {
    let db = open_db(&args.common.state)?;
    if let Some(detail) = library::album_detail(&db, &args.album)? {
        let payload = json!({
            "album": album_json(&detail.album),
            "tracks": detail.tracks.iter().map(track_json).collect::<Vec<_>>(),
        });
        let summary = format!("{}: {} tracks", detail.album.title, detail.tracks.len());
        return finish(json, quiet, &payload, &summary);
    }
    let path = Path::new(&args.album);
    if path.is_file() {
        let tags = library::read_editable(path)?;
        let meta = library::read_meta(path).ok();
        let payload = editable_json(&tags, &args.album, meta.as_ref());
        let summary = format!("{} — {}", tags.title, tags.artist);
        return finish(json, quiet, &payload, &summary);
    }
    Err(Error::new(format!("album or file not found: {}", args.album)))
}

fn search(args: &crate::cli::LibrarySearchArgs, json: bool, quiet: bool) -> Result<i32> {
    let db = open_db(&args.common.state)?;
    let found = library::search(&db, &args.query)?;
    let payload = json!({
        "query": args.query,
        "albums": found.albums.iter().map(album_json).collect::<Vec<_>>(),
        "tracks": found.tracks.iter().map(track_json).collect::<Vec<_>>(),
    });
    let summary = format!(
        "\"{}\": {} albums, {} tracks",
        args.query,
        found.albums.len(),
        found.tracks.len()
    );
    finish(json, quiet, &payload, &summary)
}

fn parse_patch(args: &TagPatchArgs) -> Result<TagPatch> {
    let text = |set: &Option<String>, clear: bool, name: &str| -> Result<FieldPatch<String>> {
        match (set, clear) {
            (Some(_), true) => Err(Error::new(format!("--{name} conflicts with --clear-{name}"))),
            (Some(v), false) => Ok(FieldPatch::Set(v.clone())),
            (None, true) => Ok(FieldPatch::Clear),
            (None, false) => Ok(FieldPatch::Keep),
        }
    };
    let num = |set: Option<i32>, clear: bool, name: &str| -> Result<FieldPatch<i32>> {
        match (set, clear) {
            (Some(_), true) => Err(Error::new(format!("--{name} conflicts with --clear-{name}"))),
            (Some(v), false) => Ok(FieldPatch::Set(v)),
            (None, true) => Ok(FieldPatch::Clear),
            (None, false) => Ok(FieldPatch::Keep),
        }
    };
    let u32_patch = |set: Option<u32>, clear: bool, name: &str| -> Result<FieldPatch<u32>> {
        match (set, clear) {
            (Some(_), true) => Err(Error::new(format!("--{name} conflicts with --clear-{name}"))),
            (Some(v), false) => Ok(FieldPatch::Set(v)),
            (None, true) => Ok(FieldPatch::Clear),
            (None, false) => Ok(FieldPatch::Keep),
        }
    };
    let patch = TagPatch {
        title: text(&args.title, args.clear_title, "title")?,
        artist: text(&args.artist, args.clear_artist, "artist")?,
        album_artist: text(&args.album_artist, args.clear_album_artist, "album-artist")?,
        album: text(&args.album, args.clear_album, "album")?,
        year: num(args.year, args.clear_year, "year")?,
        genre: text(&args.genre, args.clear_genre, "genre")?,
        track_no: u32_patch(args.track_no, args.clear_track_no, "track-no")?,
        disc_no: u32_patch(args.disc_no, args.clear_disc_no, "disc-no")?,
    };
    if patch.is_empty() {
        return Err(Error::new("no tag fields specified"));
    }
    Ok(patch)
}

fn edit(
    args: &crate::cli::LibraryEditArgs,
    config_path: &Path,
    json: bool,
    quiet: bool,
) -> Result<i32> {
    let patch = parse_patch(&args.patch)?;
    library::write_track_patch(Path::new(&args.path), &patch)?;
    rescan(config_path, &args.common.state)?;
    let payload = json!({ "path": args.path, "updated": true });
    let summary = format!("updated tags: {}", args.path);
    finish(json, quiet, &payload, &summary)
}

fn batch_edit(
    args: &crate::cli::LibraryBatchEditArgs,
    config_path: &Path,
    json: bool,
    quiet: bool,
) -> Result<i32> {
    let patch = parse_patch(&args.patch)?;
    let db = open_db(&args.common.state)?;
    let mut paths: Vec<String> = args.paths.clone();
    if let Some(key) = args.album_key.as_deref() {
        paths.extend(album_paths(&db, key)?);
    }
    let mut seen = HashSet::new();
    paths.retain(|p| seen.insert(p.clone()));
    if let Some(file) = args.paths_from.as_deref() {
        for line in read_lines(file)? {
            if seen.insert(line.clone()) {
                paths.push(line);
            }
        }
    }
    if paths.is_empty() {
        return Err(Error::new("no tracks selected (use --album, --path or --paths-from)"));
    }
    let report = library::edit_tracks(&paths, &patch, &library::BatchEditOptions::default());
    rescan(config_path, &args.common.state)?;
    let payload = json!({
        "total": paths.len(),
        "updated": report.updated,
        "failures": report.failures.iter().map(|(p, e)| json!({"path": p, "error": e})).collect::<Vec<_>>(),
        "cancelled": report.cancelled,
    });
    let summary = format!(
        "batch edit: updated={}/{} failures={}",
        report.updated,
        paths.len(),
        report.failures.len()
    );
    emit_action_result(
        json,
        quiet,
        &payload,
        &summary,
        report.failures.is_empty(),
    );
    Ok(if report.failures.is_empty() {
        exit_codes::OK
    } else {
        exit_codes::ACTION_FAILED
    })
}

fn cover(
    args: &crate::cli::LibraryCoverArgs,
    config_path: &Path,
    json: bool,
    quiet: bool,
) -> Result<i32> {
    let bytes = std::fs::read(&args.image)
        .map_err(|e| Error::new(format!("read {}: {e}", args.image)))?;
    let (target, failures) = if let Some(path) = args.path.as_deref() {
        library::write_track_cover(Path::new(path), &bytes)?;
        (path.to_owned(), Vec::new())
    } else {
        let key = args.album_key.as_deref().ok_or_else(|| Error::new("specify --path or --album-key"))?;
        let db = open_db(&args.common.state)?;
        let paths = album_paths(&db, key)?;
        let failures: Vec<(String, String)> = library::write_album_cover(&paths, &bytes)?
            .into_iter()
            .map(|(p, e)| (p, e.to_string()))
            .collect();
        (key.to_owned(), failures)
    };
    rescan(config_path, &args.common.state)?;
    let payload = json!({
        "target": target,
        "image": args.image,
        "failures": failures.iter().map(|(p, e)| json!({"path": p, "error": e})).collect::<Vec<_>>(),
    });
    let summary = format!("cover updated: {target} (failures={})", failures.len());
    emit_action_result(json, quiet, &payload, &summary, failures.is_empty());
    Ok(if failures.is_empty() {
        exit_codes::OK
    } else {
        exit_codes::ACTION_FAILED
    })
}

fn build_http(proxy: Option<&str>) -> Result<UreqClient> {
    match proxy {
        Some(url) => UreqClient::with_proxy_url(url),
        None => Ok(UreqClient::new()),
    }
}

fn mb(args: &crate::cli::LibraryMbArgs, json: bool, quiet: bool) -> Result<i32> {
    let http = build_http(args.proxy.as_deref())?;
    let candidates = library::search_recordings(&http, &args.title)?;
    let items: Vec<Value> = candidates
        .iter()
        .enumerate()
        .map(|(i, c)| {
            json!({
                "index": i + 1,
                "title": c.title,
                "artist": c.artist,
                "album_artist": c.album_artist,
                "album": c.album,
                "year": c.year,
                "track_no": c.track_no,
                "disc_no": c.disc_no,
                "score": c.score,
            })
        })
        .collect();
    let payload = json!({ "query": args.title, "candidates": items });
    let summary = format!("\"{}\": {} MusicBrainz candidates", args.title, candidates.len());
    finish(json, quiet, &payload, &summary)
}

fn mb_apply(
    args: &crate::cli::LibraryMbApplyArgs,
    config_path: &Path,
    json: bool,
    quiet: bool,
) -> Result<i32> {
    let path = Path::new(&args.path);
    let current = library::read_editable(path)?;
    let title = args.title.clone().unwrap_or_else(|| current.title.clone());
    let http = build_http(args.proxy.as_deref())?;
    let candidates = library::search_recordings(&http, &title)?;
    if args.index == 0 || args.index > candidates.len() {
        return Err(Error::new(format!(
            "candidate index {} out of range (1..={})",
            args.index,
            candidates.len()
        )));
    }
    let candidate = &candidates[args.index - 1];
    let mut tags = current;
    if !candidate.title.trim().is_empty() {
        tags.title = candidate.title.clone();
    }
    if !candidate.artist.trim().is_empty() {
        tags.artist = candidate.artist.clone();
    }
    if !candidate.album_artist.trim().is_empty() {
        tags.album_artist = candidate.album_artist.clone();
    }
    if !candidate.album.trim().is_empty() {
        tags.album = candidate.album.clone();
    }
    if candidate.year.is_some() {
        tags.year = candidate.year;
    }
    if candidate.track_no.is_some() {
        tags.track_no = candidate.track_no;
    }
    if candidate.disc_no.is_some() {
        tags.disc_no = candidate.disc_no;
    }
    library::write_track_tags(path, &tags)?;
    rescan(config_path, &args.common.state)?;
    let payload = json!({ "path": args.path, "candidate": candidate_index_json(candidate) });
    let summary = format!("applied MusicBrainz #{} to {}", args.index, args.path);
    finish(json, quiet, &payload, &summary)
}

fn candidate_index_json(c: &library::MbCandidate) -> Value {
    json!({
        "title": c.title,
        "artist": c.artist,
        "album_artist": c.album_artist,
        "album": c.album,
        "year": c.year,
        "track_no": c.track_no,
        "disc_no": c.disc_no,
    })
}

fn loudness(
    args: &crate::cli::LibraryLoudnessArgs,
    config_path: &Path,
    json: bool,
    quiet: bool,
) -> Result<i32> {
    if !library::loudness::TRUE_PEAK_OVERSAMPLE_CHOICES
        .contains(&args.oversample.parse::<u32>().unwrap_or(0))
    {
        return Err(Error::new("--oversample must be one of 1, 2, 4, 8"));
    }
    let oversample = args.oversample.parse::<u32>().unwrap_or(4);
    let db = open_db(&args.common.state)?;
    let detail = album_detail_or_err(&db, &args.album_key)?;
    let tracks: Vec<(String, String)> = detail
        .tracks
        .iter()
        .map(|t| (t.path.clone(), t.title.clone()))
        .collect();
    let result = library::measure_album(&tracks, oversample, None, None)?;
    let album_gain = result
        .integrated_lufs
        .map(|lufs| library::gain_db(args.reference_lufs, lufs));
    let album_peak = result.true_peak_dbfs.map(library::loudness::db_to_linear);
    let mut jobs: Vec<(String, ReplayGainTags)> = Vec::new();
    let mut track_items = Vec::new();
    for track in &result.tracks {
        let gain = track
            .integrated_lufs
            .map(|lufs| library::gain_db(args.reference_lufs, lufs));
        let peak = track
            .true_peak_dbfs
            .or(track.sample_peak_dbfs)
            .map(library::loudness::db_to_linear);
        track_items.push(json!({
            "path": track.path,
            "title": track.title,
            "integrated_lufs": track.integrated_lufs,
            "lra": track.lra,
            "true_peak_dbfs": track.true_peak_dbfs,
            "sample_peak_dbfs": track.sample_peak_dbfs,
            "gain_db": gain,
            "r128_track_gain_db": track.integrated_lufs.map(|l| -23.0 - l),
            "error": track.error,
        }));
        if args.apply {
            if let (Some(gain), Some(peak)) = (gain, peak) {
                jobs.push((
                    track.path.clone(),
                    ReplayGainTags {
                        track_gain_db: gain,
                        track_peak: peak,
                        album_gain_db: album_gain,
                        album_peak,
                        r128_track_gain_db: args.write_r128.then_some(-23.0 - track.integrated_lufs.unwrap_or(0.0)),
                        r128_album_gain_db: args.write_r128.then(|| result.integrated_lufs.map(|l| -23.0 - l)).flatten(),
                    },
                ));
            }
        }
    }
    let mut failures = Vec::new();
    if args.apply {
        if jobs.is_empty() {
            return Err(Error::new("no measurable tracks to write ReplayGain tags"));
        }
        for (path, tags) in &jobs {
            if let Err(error) = library::write_replaygain_tags(Path::new(path), tags) {
                failures.push(json!({ "path": path, "error": error.to_string() }));
            }
        }
        rescan(config_path, &args.common.state)?;
    }
    let payload = json!({
        "album": args.album_key,
        "integrated_lufs": result.integrated_lufs,
        "lra": result.lra,
        "true_peak_dbfs": result.true_peak_dbfs,
        "album_gain_db": album_gain,
        "reference_lufs": args.reference_lufs,
        "written": if args.apply { jobs.len() - failures.len() } else { 0 },
        "failures": failures,
        "tracks": track_items,
    });
    let summary = format!(
        "loudness {}: integrated={:?} LUFS, album_gain={:?} dB{}",
        args.album_key,
        result.integrated_lufs.map(|v| format!("{v:.1}")),
        album_gain.map(|v| format!("{v:+.1}")),
        if args.apply {
            format!(", written={}", jobs.len() - failures.len())
        } else {
            String::new()
        }
    );
    emit_action_result(json, quiet, &payload, &summary, failures.is_empty());
    Ok(if failures.is_empty() {
        exit_codes::OK
    } else {
        exit_codes::ACTION_FAILED
    })
}

fn delete(
    args: &crate::cli::LibraryDeleteArgs,
    config_path: &Path,
    json: bool,
    quiet: bool,
) -> Result<i32> {
    if !args.yes {
        return Err(Error::new("library delete is destructive; pass --yes to confirm"));
    }
    let db = open_db(&args.common.state)?;
    let mut paths = args.paths.clone();
    if let Some(key) = args.album_key.as_deref() {
        paths.extend(album_paths(&db, key)?);
    }
    let mut seen = HashSet::new();
    paths.retain(|p| seen.insert(p.clone()));
    if let Some(file) = args.paths_from.as_deref() {
        for line in read_lines(file)? {
            if seen.insert(line.clone()) {
                paths.push(line);
            }
        }
    }
    if paths.is_empty() {
        return Err(Error::new("no files selected (use --album-key, --path or --paths-from)"));
    }
    let mut deleted = Vec::new();
    let mut failures = Vec::new();
    for path in &paths {
        match std::fs::remove_file(path) {
            Ok(()) => deleted.push(path.clone()),
            Err(error) => failures.push(json!({ "path": path, "error": error.to_string() })),
        }
    }
    rescan(config_path, &args.common.state)?;
    let payload = json!({
        "deleted": deleted,
        "failures": failures,
    });
    let summary = format!("library delete: deleted={} failures={}", deleted.len(), failures.len());
    emit_action_result(json, quiet, &payload, &summary, failures.is_empty());
    Ok(if failures.is_empty() {
        exit_codes::OK
    } else {
        exit_codes::ACTION_FAILED
    })
}
