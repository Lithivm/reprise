//! `run --dry-run` 对照测试（hiro `cli.py` `_run_inspect` dry-run 路径）。
//! 规划只走 dispatch + master playlist，不拉媒体段、不创建目录/文件。

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use plist::Value as PlistValue;
use reprise_auth::adi_state::PROFILE_STORE;
use reprise_crypto::classic_seed::ClassicSeedContext;
use reprise_net::http::{HttpAll, HttpError, HttpGet, HttpPost, HttpResponse, HttpStream};
use reprise_net::net::Clock;
use reprise_runtime::run::RunOptions;
use reprise_runtime::runtime::Runtime;
use serde_json::json;

const MASTER_URL: &str = "https://cdn.example/master.m3u8";
const MASTER_PLAYLIST: &str = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=128000,CODECS=\"mp4a.40.2,alac\",AUDIO=\"audio-44100\"\nhttps://cdn.example/variant.m3u8\n";

static SEQ: AtomicUsize = AtomicUsize::new(0);

fn temp_dir(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "reprise_dry_run_{}_{}_{}",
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

fn provisioned_dir(tag: &str) -> PathBuf {
    let dir = temp_dir(tag);
    let device = json!({
        "android_id": "test-android",
        "guid": "3b28f739c3319708347dde1836c1ab6eb66a",
        "state": {
            "profile": PROFILE_STORE,
            "profile_data": hex(&vec![0u8; 60]),
            "secondary": hex(&vec![0u8; 272]),
            "encrypted_seed": hex(&vec![0u8; 32]),
            "extra_data": hex(&vec![0u8; 8]),
            "option": null
        },
        "storefront": "143441-1,29",
        "platform_name": "store"
    });
    fs::write(
        dir.join("device.json"),
        serde_json::to_string_pretty(&device).unwrap(),
    )
    .unwrap();
    fs::write(
        dir.join("store.json"),
        serde_json::to_string_pretty(&json!({
            "dsid": "12345678901",
            "passwordToken": "test-token",
            "guid": "3b28f739c3319708347dde1836c1ab6eb66a",
            "storefront": "143441",
            "machine_id": "0123456789abcdef01"
        }))
        .unwrap(),
    )
    .unwrap();
    dir
}

struct RouteMock {
    routes: Mutex<Vec<(String, Vec<(u16, Vec<u8>)>)>>,
    calls: Mutex<Vec<String>>,
}

impl RouteMock {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            routes: Mutex::new(Vec::new()),
            calls: Mutex::new(Vec::new()),
        })
    }

    fn route(self: &Arc<Self>, substr: &str, responses: Vec<(u16, Vec<u8>)>) -> Arc<Self> {
        self.routes
            .lock()
            .unwrap()
            .push((substr.to_owned(), responses));
        Arc::clone(self)
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }

    fn call_count(&self, substr: &str) -> usize {
        self.calls()
            .iter()
            .filter(|url| url.contains(substr))
            .count()
    }

    fn respond(&self, url: &str) -> HttpResponse {
        self.calls.lock().unwrap().push(url.to_owned());
        let mut routes = self.routes.lock().unwrap();
        for (substr, queue) in routes.iter_mut() {
            if url.contains(substr.as_str()) {
                if queue.len() > 1 {
                    let (status, body) = queue.remove(0);
                    return HttpResponse {
                        status,
                        body,
                        headers: Vec::new(),
                    };
                }
                if let Some((status, body)) = queue.first() {
                    return HttpResponse {
                        status: *status,
                        body: body.clone(),
                        headers: Vec::new(),
                    };
                }
            }
        }
        HttpResponse {
            status: 404,
            body: Vec::new(),
            headers: Vec::new(),
        }
    }
}

impl HttpGet for RouteMock {
    fn get(
        &self,
        url: &str,
        _headers: &BTreeMap<String, String>,
        _range: Option<(u64, u64)>,
    ) -> std::result::Result<HttpResponse, HttpError> {
        Ok(self.respond(url))
    }
}

impl HttpPost for RouteMock {
    fn post(
        &self,
        url: &str,
        _headers: &BTreeMap<String, String>,
        _body: &[u8],
    ) -> std::result::Result<HttpResponse, HttpError> {
        Ok(self.respond(url))
    }
}

impl HttpStream for RouteMock {
    fn stream_from(
        &self,
        url: &str,
        _headers: &BTreeMap<String, String>,
        _start: u64,
        _writer: &mut dyn std::io::Write,
    ) -> std::result::Result<u64, HttpError> {
        self.respond(url);
        Ok(0)
    }
}

fn plist_bytes(document: &PlistValue) -> Vec<u8> {
    let mut out = Vec::new();
    document.to_writer_xml(&mut out).unwrap();
    out
}

fn dispatch_doc_with_playlist() -> PlistValue {
    let mut item = plist::Dictionary::new();
    item.insert(
        "mp-hls-playlist-url".to_owned(),
        PlistValue::String(MASTER_URL.to_owned()),
    );
    let mut document = plist::Dictionary::new();
    document.insert(
        "songList".to_owned(),
        PlistValue::Array(vec![PlistValue::Dictionary(item)]),
    );
    PlistValue::Dictionary(document)
}

fn dispatch_doc_classic() -> PlistValue {
    let mut sinf = plist::Dictionary::new();
    sinf.insert("id".to_owned(), PlistValue::Integer(1i64.into()));
    sinf.insert(
        "sinf2".to_owned(),
        PlistValue::Data(vec![0x01, 0x02, 0x03, 0x04]),
    );
    let mut meta = plist::Dictionary::new();
    meta.insert("kind".to_owned(), PlistValue::String("song".to_owned()));
    meta.insert(
        "fileExtension".to_owned(),
        PlistValue::String("m4a".to_owned()),
    );
    let mut asset = plist::Dictionary::new();
    asset.insert(
        "URL".to_owned(),
        PlistValue::String("https://cdn.example/classic.m4a".to_owned()),
    );
    asset.insert(
        "sinfs".to_owned(),
        PlistValue::Array(vec![PlistValue::Dictionary(sinf)]),
    );
    asset.insert("metadata".to_owned(), PlistValue::Dictionary(meta));
    let mut item = plist::Dictionary::new();
    item.insert(
        "assets".to_owned(),
        PlistValue::Array(vec![PlistValue::Dictionary(asset)]),
    );
    let mut document = plist::Dictionary::new();
    document.insert(
        "songList".to_owned(),
        PlistValue::Array(vec![PlistValue::Dictionary(item)]),
    );
    PlistValue::Dictionary(document)
}

fn test_runtime(state_dir: PathBuf, http: Arc<RouteMock>) -> Runtime {
    let all: Arc<dyn HttpAll> = http;
    Runtime {
        state_dir,
        http: all,
        clock: Arc::new(Clock::new(0.0)),
        user_agent: "reprise-test".to_owned(),
        store_state_dir: None,
        backend_name: "port".to_owned(),
        classic_seed_ctx: std::sync::Mutex::new(ClassicSeedContext::new()),
    }
}

fn base_options(dir: &PathBuf) -> RunOptions {
    RunOptions {
        store_state: Some(dir.to_string_lossy().into_owned()),
        skip_precheck: true,
        quality: "alac".to_owned(),
        ..Default::default()
    }
}

#[test]
fn dry_run_single_plans_without_media_or_dirs() {
    let dir = provisioned_dir("single");
    let http = RouteMock::new()
        .route(
            "subPlaybackDispatch",
            vec![(200, plist_bytes(&dispatch_doc_with_playlist()))],
        )
        .route(MASTER_URL, vec![(200, MASTER_PLAYLIST.as_bytes().to_vec())]);
    let runtime = test_runtime(dir.clone(), http.clone());
    let planned_dir = dir.join("planned_out");
    let out_raw = format!("{}{}", planned_dir.to_string_lossy(), std::path::MAIN_SEPARATOR);
    let options = RunOptions {
        out: Some(out_raw),
        ..base_options(&dir)
    };
    let payload = runtime
        .dry_run(
            &["https://music.apple.com/us/song/test/123456".to_owned()],
            &options,
            false,
        )
        .unwrap();
    assert_eq!(payload["mode"], "dry-run");
    assert_eq!(payload["dry_run"], true);
    assert_eq!(payload["planned_count"], 1);
    assert_eq!(payload["failed_count"], 0);
    assert_eq!(payload["media_request_count"], 0);
    let tracks = payload["tracks"].as_array().unwrap();
    assert_eq!(tracks[0]["adam_id"], "123456");
    assert_eq!(tracks[0]["quality"], "alac");
    assert_eq!(tracks[0]["selected_variant"]["bitrate_kbps"], 128);
    assert_eq!(tracks[0]["selected_variant"]["quality_tier"], "alac");
    let output = tracks[0]["output"].as_str().unwrap();
    assert!(output.ends_with(".m4a"), "{output}");
    assert!(output.contains("planned_out"), "{output}");
    // 不创建目录、不拉媒体段。
    assert!(!planned_dir.exists());
    assert_eq!(http.call_count("subPlaybackDispatch"), 1);
    assert_eq!(http.call_count(MASTER_URL), 1);
    assert!(!http.calls().iter().any(|url| url.contains("variant.m3u8")));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn dry_run_classic_reports_selected_asset() {
    let dir = provisioned_dir("classic");
    let http = RouteMock::new().route(
        "subPlaybackDispatch",
        vec![(200, plist_bytes(&dispatch_doc_classic()))],
    );
    let runtime = test_runtime(dir.clone(), http.clone());
    let options = base_options(&dir);
    let payload = runtime
        .dry_run(
            &["https://music.apple.com/us/song/classic/444".to_owned()],
            &options,
            false,
        )
        .unwrap();
    assert_eq!(payload["planned_count"], 1);
    let track = &payload["tracks"][0];
    assert_eq!(track["protocol"], "classic");
    assert_eq!(track["selected_asset"]["flavor"], "");
    assert_eq!(track["video_quality"], "best");
    assert!(track["output"].as_str().unwrap().ends_with(".m4a"));
    assert_eq!(http.call_count(MASTER_URL), 0);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn dry_run_batch_plans_dedup_and_records_failures() {
    let dir = provisioned_dir("batch");
    let http = RouteMock::new()
        .route(
            "subPlaybackDispatch",
            vec![(200, plist_bytes(&dispatch_doc_with_playlist()))],
        )
        .route(MASTER_URL, vec![(200, MASTER_PLAYLIST.as_bytes().to_vec())]);
    let runtime = test_runtime(dir.clone(), http.clone());
    let out_dir = dir.join("batch_out");
    let options = RunOptions {
        out: Some(out_dir.to_string_lossy().into_owned()),
        ..base_options(&dir)
    };
    let payload = runtime
        .dry_run(
            &[
                "https://music.apple.com/us/song/a/123456".to_owned(),
                "https://music.apple.com/us/song/a/123456".to_owned(),
                "https://example.com/not-music".to_owned(),
            ],
            &options,
            true,
        )
        .unwrap();
    assert_eq!(payload["mode"], "dry-run");
    assert_eq!(payload["total"], 3);
    assert_eq!(payload["planned_count"], 2);
    assert_eq!(payload["failed_count"], 1);
    assert_eq!(payload["media_request_count"], 0);
    let tracks = payload["tracks"].as_array().unwrap();
    let first = tracks[0]["output"].as_str().unwrap();
    let second = tracks[1]["output"].as_str().unwrap();
    assert_ne!(first, second);
    assert!(second.contains("123456 ("), "{second}");
    let failed = payload["failed"].as_array().unwrap();
    assert_eq!(failed[0]["error_type"], "Error");
    assert_eq!(failed[0]["url"], "https://example.com/not-music");
    assert_eq!(payload["output_dir"], out_dir.to_string_lossy().to_string());
    assert!(!out_dir.exists());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn dry_run_single_invalid_url_errors() {
    let dir = provisioned_dir("invalid");
    let http = RouteMock::new();
    let runtime = test_runtime(dir.clone(), http);
    let options = base_options(&dir);
    let error = runtime
        .dry_run(&["https://example.com/not-music".to_owned()], &options, false)
        .unwrap_err()
        .to_string();
    assert!(!error.is_empty());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn dry_run_empty_urls_rejected() {
    let dir = temp_dir("empty");
    let runtime = Runtime::create(&dir.to_string_lossy()).unwrap();
    let error = runtime
        .dry_run(&[], &RunOptions::default(), true)
        .unwrap_err()
        .to_string();
    assert!(error.contains("at least one URL"), "{error}");
    let _ = fs::remove_dir_all(&dir);
}
