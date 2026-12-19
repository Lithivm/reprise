//! 对照 hiro `runtime.py` `run_batch`（B3c 顺序版）的早退路径、station 降级
//! 与队列辅助函数。完整队列执行（catalog/dispatch mock）随 WP8 E2E 落地。

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use reprise_auth::adi_state::PROFILE_STORE;
use reprise_runtime::run::{
    assign_playlist_cover, batch_naming_track, batch_success_payload, RunOptions,
};
use reprise_runtime::runtime::Runtime;
use serde_json::{json, Value};

static SEQ: AtomicUsize = AtomicUsize::new(0);

fn temp_dir(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "reprise_run_batch_{}_{}_{}",
        std::process::id(),
        n,
        tag
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn valid_device_json(profile: u64) -> Value {
    json!({
        "android_id": "test-android",
        "guid": "store-guid",
        "state": {
            "profile": profile,
            "profile_data": hex(&vec![0u8; 60]),
            "secondary": hex(&vec![0u8; 272]),
            "encrypted_seed": hex(&vec![0u8; 32]),
            "extra_data": hex(&vec![0u8; 8]),
            "option": null
        },
        "storefront": "143441-1,29",
        "platform_name": "store"
    })
}

/// 带 store 设备 profile + session 的 state dir（与 run_context 测试同款）。
fn provisioned_dir(tag: &str, session_guid: &str) -> PathBuf {
    let dir = temp_dir(tag);
    fs::write(
        dir.join("device.json"),
        serde_json::to_string_pretty(&valid_device_json(PROFILE_STORE)).unwrap(),
    )
    .unwrap();
    fs::write(
        dir.join("store.json"),
        serde_json::to_string_pretty(&json!({"guid": session_guid})).unwrap(),
    )
    .unwrap();
    dir
}

/// 最小合法 DER（与 fps_cert 测试同款）→ 证书走缓存、零 HTTP。
fn valid_der() -> Vec<u8> {
    vec![0x30, 0x03, 0x02, 0x01, 0x00]
}

fn station_url() -> String {
    "https://music.apple.com/us/station/test-station/654321".to_owned()
}

// ---- 早退路径 ----

#[test]
fn run_batch_empty_urls_rejected() {
    let dir = temp_dir("empty");
    let mut runtime = Runtime::create(&dir.to_string_lossy()).unwrap();
    let options = RunOptions::default();
    let error = runtime.run_batch(&[], &options).unwrap_err().to_string();
    assert!(
        error.contains("at least one URL is required for batch run"),
        "{error}"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn run_batch_invalid_quality_rejected() {
    let dir = temp_dir("quality");
    let mut runtime = Runtime::create(&dir.to_string_lossy()).unwrap();
    let options = RunOptions {
        quality: "bogus".to_owned(),
        ..Default::default()
    };
    let error = runtime
        .run_batch(&["https://music.apple.com/us/song/1".to_owned()], &options)
        .unwrap_err()
        .to_string();
    assert!(!error.is_empty());
    let _ = fs::remove_dir_all(&dir);
}

// ---- station 降级 ----

#[test]
fn run_batch_all_stations_recorded_as_failed() {
    let dir = provisioned_dir("stations", "session-guid");
    let mut runtime = Runtime::create(&dir.to_string_lossy()).unwrap();
    let options = RunOptions {
        store_state: Some(dir.to_string_lossy().into_owned()),
        ..Default::default()
    };
    // 全 station 批次：跳过预检/证书（hiro `all_stations`）；radio 降级 →
    // station 记 NotImplemented 失败而非中止整批。
    let summary = runtime
        .run_batch(&[station_url()], &options)
        .expect("station-only batch should not abort");
    assert_eq!(summary["mode"], "batch");
    assert_eq!(summary["inputs"], json!([station_url()]));
    assert_eq!(summary["collections"], json!([]));
    assert_eq!(summary["total"], 1);
    assert_eq!(summary["succeeded_count"], 0);
    assert_eq!(summary["failed_count"], 1);
    let failed = summary["failed"].as_array().unwrap();
    assert_eq!(failed[0]["error_type"], "NotImplemented");
    assert!(failed[0]["error"]
        .as_str()
        .unwrap()
        .contains("not implemented yet"));
    assert_eq!(failed[0]["url"], station_url());
    // parse_link 对 station 归一化 id（加 `ra.` 前缀）。
    assert_eq!(failed[0]["adam_id"], "ra.654321");
    assert_eq!(summary["song_concurrency"], 1);
    assert!(summary["playlist"].is_null());
    let _ = fs::remove_dir_all(&dir);
}

// ---- 解析失败进 failed ----

#[test]
fn run_batch_invalid_url_recorded_as_failed() {
    let dir = provisioned_dir("invalid", "session-guid");
    // 证书缓存 → ensure_run_certificate 零 HTTP。
    fs::write(dir.join("fps_cert.der"), valid_der()).unwrap();
    let mut runtime = Runtime::create(&dir.to_string_lossy()).unwrap();
    let options = RunOptions {
        store_state: Some(dir.to_string_lossy().into_owned()),
        skip_precheck: true,
        ..Default::default()
    };
    let summary = runtime
        .run_batch(&["https://example.com/not-music".to_owned()], &options)
        .expect("invalid URL should fail softly");
    assert_eq!(summary["total"], 1);
    assert_eq!(summary["succeeded_count"], 0);
    assert_eq!(summary["failed_count"], 1);
    let failed = summary["failed"].as_array().unwrap();
    assert_eq!(failed[0]["error_type"], "Error");
    assert_eq!(failed[0]["url"], "https://example.com/not-music");
    assert!(failed[0]["adam_id"].is_null());
    // 预检被跳过 → 摘要带 skipped 状态。
    assert_eq!(summary["precheck"]["state"], "skipped");
    let _ = fs::remove_dir_all(&dir);
}

// ---- 队列辅助函数 ----

#[test]
fn batch_naming_track_cases() {
    use reprise_auth::live::catalog::CatalogTrack;
    // 无元数据 → 按 kind 构造。
    let made = batch_naming_track(None, "123", "song");
    assert_eq!(made.adam_id, "123");
    assert_eq!(made.kind, "song");
    // music-video 链接 + 元数据 kind 不符 → 替换 kind。
    let mut track = CatalogTrack::new("123");
    track.kind = "music-videos".to_owned();
    let renamed = batch_naming_track(Some(&track), "123", "music-video");
    assert_eq!(renamed.kind, "music-video");
    // kind 相符 → 原样返回。
    let same = batch_naming_track(Some(&track), "123", "music-videos");
    assert_eq!(same.kind, "music-videos");
}

#[test]
fn batch_success_payload_includes_url() {
    let result = json!({"output": "/tmp/a.m4a", "bytes": 100, "variant": "alac"});
    let payload = batch_success_payload(3, "https://music.apple.com/us/song/1", "1", "A", &result);
    assert_eq!(payload["index"], 3);
    assert_eq!(payload["url"], "https://music.apple.com/us/song/1");
    assert_eq!(payload["adam_id"], "1");
    assert_eq!(payload["title"], "A");
    assert_eq!(payload["output"], "/tmp/a.m4a");
    assert_eq!(payload["bytes"], 100);
}

#[test]
fn assign_playlist_cover_dedups_earlier_collections() {
    let mut collections = vec![
        json!({"title": "A", "artwork_sidecar": "x"}),
        json!({"title": "B", "artwork_sidecar": "x"}),
        json!({"title": "C"}),
    ];
    // 当前集合（C）写封面 → 更早集合移除同一封面，C 记上新封面。
    assign_playlist_cover(&mut collections, 2, "x");
    assert!(collections[0].get("artwork_sidecar").is_none());
    assert!(collections[1].get("artwork_sidecar").is_none());
    assert_eq!(collections[2]["artwork_sidecar"], "x");
}