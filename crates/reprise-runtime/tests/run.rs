//! 对照 hiro `runtime.py` 的 run 编排辅助函数（目标规划/质量回退/早退路径）。
//!
//! B1 阶段：纯函数对照 + `run()` 的早退分支；完整集合/单曲下载编排的
//! mock 集成测试随 B2/B3 预取与并发落地。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use reprise_auth::live::catalog::CatalogTrack;
use reprise_net::urls::{StoreLink, DEFAULT_DIR_TEMPLATE, DEFAULT_PLAYLIST_DIR_TEMPLATE};
use reprise_runtime::run::{
    effective_dir_template, is_collection_link, is_directory_output, lossless_mismatch_warning,
    resolve_batch_output_dir, resolve_single_output, track_output_dir, unique_batch_target,
    BatchTargetOptions, RunOptions, SingleOutputOptions, TrackDirOptions,
};
use reprise_runtime::runtime::Runtime;

static SEQ: AtomicUsize = AtomicUsize::new(0);

fn temp_dir(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "reprise_run_{}_{}_{}",
        std::process::id(),
        n,
        tag
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn track(adam_id: &str, title: &str) -> CatalogTrack {
    CatalogTrack {
        adam_id: adam_id.to_owned(),
        title: title.to_owned(),
        kind: "songs".to_owned(),
        artist: "Artist".to_owned(),
        album: "Album".to_owned(),
        album_artist: "Album Artist".to_owned(),
        ..CatalogTrack::default()
    }
}

fn str_field(value: &serde_json::Value, key: &str) -> String {
    value
        .get(key)
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .to_owned()
}

// ---- is_collection_link ----

#[test]
fn collection_link_kinds() {
    let album_no_track = StoreLink {
        kind: "album".to_owned(),
        resource_id: "123".to_owned(),
        storefront: None,
        url: String::new(),
        track_id: None,
    };
    assert!(is_collection_link(&album_no_track));
    let album_with_track = StoreLink {
        track_id: Some("456".to_owned()),
        ..album_no_track.clone()
    };
    assert!(!is_collection_link(&album_with_track));
    for kind in ["playlist", "artist", "isrc"] {
        let link = StoreLink {
            kind: kind.to_owned(),
            ..album_no_track.clone()
        };
        assert!(is_collection_link(&link), "{kind}");
    }
    let song = StoreLink {
        kind: "song".to_owned(),
        ..album_no_track
    };
    assert!(!is_collection_link(&song));
}

// ---- effective_dir_template ----

#[test]
fn effective_dir_template_cases() {
    // 默认 album → 默认模板。
    assert_eq!(
        effective_dir_template("album", true, None, None, None),
        Some(DEFAULT_DIR_TEMPLATE.to_owned())
    );
    // 默认 playlist 有名 → 默认 playlist 模板。
    assert_eq!(
        effective_dir_template("playlist", true, None, None, Some("Mix")),
        Some(DEFAULT_PLAYLIST_DIR_TEMPLATE.to_owned())
    );
    // 显式输出目录 + 无模板 → 专辑仍按默认模板建专辑子目录。
    assert_eq!(
        effective_dir_template("album", false, None, None, None),
        Some(DEFAULT_DIR_TEMPLATE.to_owned())
    );
    // 单曲无模板 → 平铺。
    assert_eq!(effective_dir_template("song", false, None, None, None), None);
    // 默认 music-video → None。
    assert_eq!(
        effective_dir_template("music-video", true, None, None, None),
        None
    );
    // playlist 默认 + 含 {playlist} 的 dir_template → 采用。
    assert_eq!(
        effective_dir_template("playlist", true, Some("{playlist}"), None, None),
        Some("{playlist}".to_owned())
    );
    // 显式 playlist_dir_template 优先。
    assert_eq!(
        effective_dir_template("playlist", true, Some("{album}"), Some("pl/{playlist}"), Some("M")),
        Some("pl/{playlist}".to_owned())
    );
}

// ---- track_output_dir ----

#[test]
fn track_output_dir_default_album_layout() {
    let dir = temp_dir("track-dir");
    let t = track("1", "Song");
    let out = track_output_dir(
        &dir,
        &t,
        "album",
        &TrackDirOptions {
            is_default: true,
            dir_template: None,
            playlist_dir_template: None,
            disc_dir_template: None,
            playlist_name: None,
            playlist_artist: None,
            codec: None,
            quality: None,
            explicit_tag: "[E]",
            clean_tag: "[C]",
            apple_master_tag: "[M]",
        },
    )
    .unwrap();
    assert_eq!(out, dir.join("Album"));
}

#[test]
fn track_output_dir_explicit_no_templates_is_base() {
    let dir = temp_dir("track-dir-base");
    let t = track("1", "Song");
    let out = track_output_dir(
        &dir,
        &t,
        "album",
        &TrackDirOptions {
            is_default: false,
            dir_template: None,
            playlist_dir_template: None,
            disc_dir_template: None,
            playlist_name: None,
            playlist_artist: None,
            codec: None,
            quality: None,
            explicit_tag: "[E]",
            clean_tag: "[C]",
            apple_master_tag: "[M]",
        },
    )
    .unwrap();
    assert_eq!(out, dir.join("Album"));
}

// ---- unique_batch_target ----

#[test]
fn unique_batch_target_dedup() {
    let dir = temp_dir("unique-target");
    let t = track("123", "Song");
    let mut used = std::collections::HashSet::new();
    let opts = BatchTargetOptions {
        playlist_index: None,
        playlist_name: None,
        playlist_artist: None,
        codec: None,
        quality: None,
        explicit_tag: "[E]",
        clean_tag: "[C]",
        apple_master_tag: "[M]",
    };
    let first = unique_batch_target(&dir, &t, "{title}", &mut used, &opts).unwrap();
    assert_eq!(first, dir.join("Song.m4a"));
    // 同名重复 → 附加 adam_id。
    let second = unique_batch_target(&dir, &t, "{title}", &mut used, &opts).unwrap();
    assert_eq!(second, dir.join("Song (123).m4a"));
    // 再重复 → 递增后缀。
    let third = unique_batch_target(&dir, &t, "{title}", &mut used, &opts).unwrap();
    assert_eq!(third, dir.join("Song (123-2).m4a"));
}

// ---- resolve_single_output ----

#[test]
fn resolve_single_output_default_downloads() {
    // out=None → downloads/{adam_id}.m4a（无模板）。
    let out = resolve_single_output(
        None,
        "123",
        "song",
        &SingleOutputOptions {
            track: None,
            name_template: None,
            dir_template: None,
            disc_dir_template: None,
            default_dir_layout: None,
            codec: None,
            quality: None,
            explicit_tag: "[E]",
            clean_tag: "[C]",
            apple_master_tag: "[M]",
        },
    )
    .unwrap();
    assert_eq!(out, Path::new("downloads").join("123.m4a"));
}

#[test]
fn resolve_single_output_explicit_file() {
    let dir = temp_dir("single-file");
    let target = dir.join("out.m4a");
    let out = resolve_single_output(
        Some(target.to_str().unwrap()),
        "123",
        "song",
        &SingleOutputOptions {
            track: None,
            name_template: None,
            dir_template: None,
            disc_dir_template: None,
            default_dir_layout: None,
            codec: None,
            quality: None,
            explicit_tag: "[E]",
            clean_tag: "[C]",
            apple_master_tag: "[M]",
        },
    )
    .unwrap();
    assert_eq!(out, target);
}

#[test]
fn resolve_single_output_music_video_default() {
    let out = resolve_single_output(
        None,
        "123",
        "music-video",
        &SingleOutputOptions {
            track: None,
            name_template: None,
            dir_template: None,
            disc_dir_template: None,
            default_dir_layout: None,
            codec: None,
            quality: None,
            explicit_tag: "[E]",
            clean_tag: "[C]",
            apple_master_tag: "[M]",
        },
    )
    .unwrap();
    assert_eq!(out, Path::new("downloads").join("music-videos").join("123.mp4"));
}

// ---- resolve_batch_output_dir / is_directory_output ----

#[test]
fn resolve_batch_output_dir_creates_and_rejects_file() {
    let dir = temp_dir("batch-dir");
    let target = dir.join("sub");
    let out = resolve_batch_output_dir(Some(target.to_str().unwrap())).unwrap();
    assert!(out.is_dir());
    // 已存在的文件 → 报错。
    let file = dir.join("file.txt");
    fs::write(&file, "x").unwrap();
    let error = resolve_batch_output_dir(Some(file.to_str().unwrap()))
        .unwrap_err()
        .to_string();
    assert!(error.contains("must be a directory"), "{error}");
}

#[test]
fn is_directory_output_cases() {
    let dir = temp_dir("dir-output");
    assert!(!is_directory_output(None));
    assert!(is_directory_output(Some("downloads/")));
    assert!(is_directory_output(Some(dir.to_str().unwrap())));
    let file = dir.join("f.txt");
    fs::write(&file, "x").unwrap();
    assert!(!is_directory_output(Some(file.to_str().unwrap())));
}

// ---- lossless_mismatch_warning ----

#[test]
fn lossless_mismatch_warning_cases() {
    assert!(lossless_mismatch_warning("alac", Some("aac")).is_some());
    assert!(lossless_mismatch_warning("hi-res", Some("ALAC")).is_none());
    assert!(lossless_mismatch_warning("alac", Some("alac")).is_none());
    assert!(lossless_mismatch_warning("aac", Some("aac")).is_none());
    assert!(lossless_mismatch_warning("alac", None).is_none());
}

// ---- run() 早退路径 ----

fn album_url() -> String {
    "https://music.apple.com/us/album/test-album/123456".to_owned()
}

fn station_url() -> String {
    "https://music.apple.com/us/station/test-station/654321".to_owned()
}

#[test]
fn run_station_is_deferred() {
    let dir = temp_dir("run-station");
    let runtime = Runtime::create(&dir.to_string_lossy()).unwrap();
    let options = RunOptions {
        url: station_url(),
        ..Default::default()
    };
    let error = runtime.run(&options).unwrap_err().to_string();
    assert!(error.contains("not implemented yet"), "{error}");
}

#[test]
fn run_rejects_invalid_quality() {
    let dir = temp_dir("run-quality");
    let runtime = Runtime::create(&dir.to_string_lossy()).unwrap();
    let options = RunOptions {
        url: album_url(),
        quality: "bogus".to_owned(),
        ..Default::default()
    };
    let error = runtime.run(&options).unwrap_err().to_string();
    assert!(!error.is_empty());
}

#[test]
fn run_rejects_invalid_name_template() {
    let dir = temp_dir("run-template");
    let runtime = Runtime::create(&dir.to_string_lossy()).unwrap();
    let options = RunOptions {
        url: album_url(),
        name_template: Some("{bogus_field}".to_owned()),
        ..Default::default()
    };
    let error = runtime.run(&options).unwrap_err().to_string();
    assert!(!error.is_empty());
}

#[test]
fn run_rejects_bad_url() {
    let dir = temp_dir("run-url");
    let runtime = Runtime::create(&dir.to_string_lossy()).unwrap();
    let options = RunOptions {
        url: "not-a-link".to_owned(),
        ..Default::default()
    };
    let error = runtime.run(&options).unwrap_err().to_string();
    assert!(error.contains("http"), "{error}");
}

// ---- RunOptions 默认值对照 hiro 签名 ----

#[test]
fn run_options_defaults_match_hiro() {
    let options = RunOptions::default();
    assert_eq!(options.quality, "alac");
    assert_eq!(options.source, "subplayback");
    assert_eq!(options.explicit_tag, "[E]");
    assert_eq!(options.clean_tag, "[C]");
    assert_eq!(options.apple_master_tag, "[M]");
    assert_eq!(options.artwork_size, 5000);
    assert_eq!(options.artwork_format, "jpg");
    assert_eq!(options.concurrency, 4);
    assert_eq!(options.video_quality, "best");
    assert_eq!(options.lyrics_format, "lrc");
    assert_eq!(options.muxer, "none");
    assert!(options.embed_metadata && options.embed_artwork && options.fetch_lyrics);
    assert!(options.save_sidecars && options.alac_repair && options.faststart);
    assert!(options.progressive && options.resume && options.fsync);
    assert!(!options.ffmpeg_verify && !options.save_playlist && !options.lease);
    assert!(!options.overwrite && !options.relogin && !options.skip_precheck);
}