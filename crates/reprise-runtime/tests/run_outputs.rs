//! 对照 hiro `runtime.py` 的 `_write_batch_playlist` / `_write_collection_cover`。
//!
//! B3a：playlist 导出与集合封面 sidecar 的写出行为（相对路径/文件名回退、
//! title→stem 回退、xb 保留旧文件、artwork 门禁）。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use reprise_auth::adi_state::{StateBody, PROFILE_STORE};
use reprise_auth::live::catalog::CatalogCollection;
use reprise_auth::profile::DeviceProfile;
use reprise_auth::store::{StoreClient, StoreSession};
use reprise_net::http::{HttpAll, HttpError, HttpGet, HttpPost, HttpResponse, HttpStream};
use reprise_net::net::Clock;
use reprise_runtime::media_outputs::MediaOutputs;
use reprise_runtime::run::{write_batch_playlist, write_collection_cover};
use reprise_runtime::run_context::{ReloginOptions, RunContext, RunSource, SessionCore};
use reprise_runtime::traced_http::TracedHttp;
use serde_json::json;

const GUID: &str = "3b28f739c3319708347dde1836c1ab6eb66a";
const FAKE_PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0";

static SEQ: AtomicUsize = AtomicUsize::new(0);

fn temp_dir(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "reprise_run_outputs_{}_{}_{}",
        std::process::id(),
        n,
        tag
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

// ---- URL 路由 mock（与 prefetch 测试同款） ----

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
        self.routes.lock().unwrap().push((substr.to_owned(), responses));
        Arc::clone(self)
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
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
                    let body = body.clone();
                    return HttpResponse {
                        status: *status,
                        body,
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

// ---- fixture 构造 ----

fn test_profile() -> DeviceProfile {
    DeviceProfile::new(
        "android",
        GUID,
        StateBody {
            profile: PROFILE_STORE,
            profile_data: vec![7u8; 60],
            secondary: vec![0u8; 272],
            encrypted_seed: vec![0u8; 32],
            extra_data: vec![0u8; 8],
            option: None,
        },
    )
}

fn run_ctx(state_dir: &Path, http: Arc<RouteMock>) -> RunContext {
    let clock = Arc::new(Clock::new(0.0));
    let all: Arc<dyn HttpAll> = http;
    let traced = TracedHttp::new(all, Arc::clone(&clock), false);
    let profile = test_profile();
    let client = StoreClient::from_profile(
        traced.clone(),
        profile.clone(),
        None,
        Some(Box::new(move || clock.now()) as Box<dyn Fn() -> f64 + Send + Sync>),
    )
    .unwrap();
    RunContext {
        normalized_source: RunSource::Subplayback,
        store_profile: profile,
        store_state: None,
        session_path: Some(state_dir.join("session.json").to_string_lossy().into_owned()),
        traced_http: traced,
        client,
        session_core: Mutex::new(SessionCore {
            session: Arc::new(StoreSession {
                guid: "session-guid".to_owned(),
                user_agent: "session-ua".to_owned(),
                machine_id: String::new(),
                storefront: "143441-1,29".to_owned(),
                cookies: Default::default(),
                account: json!({"dsPersonId": "123"}),
            }),
            session_file_path: None,
            certificate: Some(vec![0x30, 0x82, 0x01, 0x0a]),
            cert_info: Some(json!({"source": "test"})),
            developer_token: None,
            api_token: None,
            media_user_token: None,
            media_user_token_source: None,
            amp_token_attempted: false,
            amp_token_error: None,
            relogin_attempted: false,
            relogged_in: false,
            generation: 0,
        }),
        relogin_gate: Mutex::new(()),
        token_gate: Mutex::new(()),
        cert_path: None,
        artwork_cache: Default::default(),
        meta_cache: Default::default(),
        lyrics_format: "plain".to_owned(),
        alac_repair: false,
        ffmpeg_verify: false,
        save_sidecars: true,
        cover_positions: Default::default(),
        written_cover_positions: Default::default(),
        quality_priority: Vec::new(),
        save_playlist: true,
        muxer: "none".to_owned(),
        progressive: true,
        resume: true,
        fsync: false,
        segment_progress: None,
        relogin_options: ReloginOptions {
            enabled: false,
            email: None,
            password_file: None,
            password_provider: None,
            two_factor: None,
        },
        skip_precheck: false,
        precheck: None,
        lease_enabled: false,
        lease_state: None,
        lease_summary: None,
        lease_renew_buffer: 0.0,
    }
}

fn collection(artwork_url: &str) -> CatalogCollection {
    CatalogCollection {
        kind: "playlist".to_owned(),
        resource_id: "pl-1".to_owned(),
        storefront: "143441-1,29".to_owned(),
        title: "Test Mix".to_owned(),
        tracks: Vec::new(),
        source: "test".to_owned(),
        artwork_url: artwork_url.to_owned(),
        artwork_width: 0,
        artwork_height: 0,
    }
}

// ---- _write_batch_playlist ----

#[test]
fn write_batch_playlist_writes_m3u8() {
    let dir = temp_dir("playlist");
    let http = RouteMock::new();
    let ctx = run_ctx(&dir, http);
    let sub = dir.join("sub");
    fs::create_dir_all(&sub).unwrap();
    let succeeded = vec![
        json!({"output": sub.join("a.m4a").to_string_lossy(), "title": "Song A"}),
        json!({"output": dir.join("b.m4a").to_string_lossy()}),
    ];
    let playlist = write_batch_playlist(&dir, &succeeded, &ctx).unwrap();
    assert_eq!(playlist, dir.join("playlist.m3u8"));
    let text = fs::read_to_string(&playlist).unwrap();
    // 相对 out_dir 路径 + title 缺失回退 stem。
    assert_eq!(
        text,
        "#EXTM3U\n#EXTINF:-1,Song A\nsub/a.m4a\n#EXTINF:-1,b\nb.m4a\n"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn write_batch_playlist_skipped_without_flag() {
    let dir = temp_dir("no-flag");
    let http = RouteMock::new();
    let mut ctx = run_ctx(&dir, http);
    ctx.save_playlist = false;
    let succeeded = vec![json!({"output": dir.join("a.m4a").to_string_lossy()})];
    assert!(write_batch_playlist(&dir, &succeeded, &ctx).is_none());
    assert!(!dir.join("playlist.m3u8").exists());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn write_batch_playlist_outside_dir_falls_back_to_filename() {
    let dir = temp_dir("outside");
    let elsewhere = temp_dir("outside-src");
    let http = RouteMock::new();
    let ctx = run_ctx(&dir, http);
    let succeeded = vec![json!({"output": elsewhere.join("x.m4a").to_string_lossy()})];
    let playlist = write_batch_playlist(&dir, &succeeded, &ctx).unwrap();
    let text = fs::read_to_string(playlist).unwrap();
    // 解析不出相对路径 → 只保留文件名。
    assert_eq!(text, "#EXTM3U\n#EXTINF:-1,x\nx.m4a\n");
    let _ = fs::remove_dir_all(&dir);
    let _ = fs::remove_dir_all(&elsewhere);
}

#[test]
fn write_batch_playlist_empty_succeeded_returns_none() {
    let dir = temp_dir("empty");
    let http = RouteMock::new();
    let ctx = run_ctx(&dir, http);
    assert!(write_batch_playlist(&dir, &[], &ctx).is_none());
    assert!(!dir.join("playlist.m3u8").exists());
    let _ = fs::remove_dir_all(&dir);
}

// ---- _write_collection_cover ----

#[test]
fn write_collection_cover_writes_sidecar() {
    let dir = temp_dir("cover");
    let http = RouteMock::new().route(
        "artwork.example",
        vec![(200, FAKE_PNG.to_vec())],
    );
    let ctx = run_ctx(&dir, http);
    let cover_dir = dir.join("PL");
    let written = write_collection_cover(
        &cover_dir,
        &collection("https://artwork.example/cover"),
        &ctx,
        MediaOutputs::default(),
        5000,
        "jpg",
        false,
    )
    .unwrap();
    // PNG 魔数 → cover.png。
    assert_eq!(written, cover_dir.join("cover.png"));
    assert_eq!(fs::read(&written).unwrap(), FAKE_PNG);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn write_collection_cover_skipped_without_artwork() {
    let dir = temp_dir("cover-noart");
    let http = RouteMock::new();
    let ctx = run_ctx(&dir, http);
    let written = write_collection_cover(
        &dir,
        &collection(""),
        &ctx,
        MediaOutputs::default(),
        5000,
        "jpg",
        false,
    );
    assert!(written.is_none());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn write_collection_cover_keeps_existing_file() {
    let dir = temp_dir("cover-exists");
    let http = RouteMock::new().route(
        "artwork.example",
        vec![(200, FAKE_PNG.to_vec())],
    );
    let ctx = run_ctx(&dir, http);
    let cover_dir = dir.join("PL");
    fs::create_dir_all(&cover_dir).unwrap();
    let sidecar = cover_dir.join("cover.png");
    fs::write(&sidecar, b"old").unwrap();
    // overwrite=false → 'xb' 语义：保留旧文件并返回 None。
    let written = write_collection_cover(
        &cover_dir,
        &collection("https://artwork.example/cover"),
        &ctx,
        MediaOutputs::default(),
        5000,
        "jpg",
        false,
    );
    assert!(written.is_none());
    assert_eq!(fs::read(&sidecar).unwrap(), b"old");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn write_collection_cover_overwrite_replaces() {
    let dir = temp_dir("cover-overwrite");
    let http = RouteMock::new().route(
        "artwork.example",
        vec![(200, FAKE_PNG.to_vec())],
    );
    let ctx = run_ctx(&dir, http);
    let cover_dir = dir.join("PL");
    fs::create_dir_all(&cover_dir).unwrap();
    let sidecar = cover_dir.join("cover.png");
    fs::write(&sidecar, b"old").unwrap();
    let written = write_collection_cover(
        &cover_dir,
        &collection("https://artwork.example/cover"),
        &ctx,
        MediaOutputs::default(),
        5000,
        "jpg",
        true,
    )
    .unwrap();
    assert_eq!(written, sidecar);
    assert_eq!(fs::read(&sidecar).unwrap(), FAKE_PNG);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn write_collection_cover_sidecar_gate() {
    let dir = temp_dir("cover-gate");
    let http = RouteMock::new().route(
        "artwork.example",
        vec![(200, FAKE_PNG.to_vec())],
    );
    let ctx = run_ctx(&dir, http.clone());
    let outputs = MediaOutputs {
        artwork_sidecar: false,
        ..MediaOutputs::default()
    };
    // artwork_sidecar 门禁关闭 → 不取图不写盘。
    let written = write_collection_cover(
        &dir,
        &collection("https://artwork.example/cover"),
        &ctx,
        outputs,
        5000,
        "jpg",
        false,
    );
    assert!(written.is_none());
    assert_eq!(http.calls().len(), 0);
    let _ = fs::remove_dir_all(&dir);
}