//! 对照 hiro `runtime.py` `_execute_single_track` 的主路径分支。
//!
//! 用 URL 路由 mock 驱动到「media playlist 无 key URI」为止（下载段需要真实
//! CKC/CDN，不在本文件范围）：覆盖 subplayback 与 enhanced-hls 两条分支、
//! 预取流复用/忽略、AMD clock 重试、dispatch 失败消息格式化。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use plist::Value as PlistValue;
use reprise_auth::adi_state::{StateBody, PROFILE_STORE};
use reprise_auth::profile::DeviceProfile;
use reprise_auth::store::{StoreClient, StoreSession};
use reprise_crypto::classic_seed::ClassicSeedContext;
use reprise_net::http::{HttpAll, HttpGet, HttpPost, HttpResponse, HttpStream, HttpError};
use reprise_net::net::Clock;
use reprise_runtime::run_context::{ReloginOptions, RunContext, RunSource, SessionCore};
use reprise_runtime::runtime::Runtime;
use reprise_runtime::single_track::{ExecuteTrackOptions, PrefetchedTrack, TrackError};
use reprise_runtime::traced_http::TracedHttp;
use serde_json::json;

const GUID: &str = "3b28f739c3319708347dde1836c1ab6eb66a";
const MASTER_URL: &str = "https://cdn.example/master.m3u8";

static SEQ: AtomicUsize = AtomicUsize::new(0);

fn temp_dir(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "reprise_single_track_{}_{}_{}",
        std::process::id(),
        n,
        tag
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

// ---- URL 路由 mock ----

/// 按 URL 子串路由的 mock；同一 URL 的响应按队列顺序消耗，耗尽后 404。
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

fn dispatch_doc_amd_refusal() -> PlistValue {
    let mut document = plist::Dictionary::new();
    document.insert("m-allowed".to_owned(), PlistValue::Boolean(false));
    document.insert(
        "customerMessage".to_owned(),
        PlistValue::String("AMD-Action:subPlaybackDispatch:SM refused".to_owned()),
    );
    PlistValue::Dictionary(document)
}

fn dispatch_doc_no_playlist_with_codes() -> PlistValue {
    let item = plist::Dictionary::new();
    let mut document = plist::Dictionary::new();
    document.insert(
        "songList".to_owned(),
        PlistValue::Array(vec![PlistValue::Dictionary(item)]),
    );
    document.insert(
        "failureType".to_owned(),
        PlistValue::String("SMPlaybackDenied".to_owned()),
    );
    document.insert(
        "errorCode".to_owned(),
        PlistValue::String("5113".to_owned()),
    );
    PlistValue::Dictionary(document)
}

const MASTER_PLAYLIST: &str = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=128000,CODECS=\"mp4a.40.2,alac\",AUDIO=\"audio-44100\"\nhttps://cdn.example/variant.m3u8\n";

const MEDIA_PLAYLIST_NO_KEY: &str =
    "#EXTM3U\n#EXTINF:10.0,\nseg1.m4a\n#EXTINF:10.0,\nseg2.m4a\n";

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

fn run_ctx(state_dir: &Path, source: RunSource, http: Arc<RouteMock>) -> RunContext {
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
        normalized_source: source,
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
        save_sidecars: false,
        cover_positions: Default::default(),
        written_cover_positions: Default::default(),
        quality_priority: Vec::new(),
        save_playlist: false,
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

fn store_link() -> reprise_net::urls::StoreLink {
    reprise_net::urls::StoreLink {
        kind: "song".to_owned(),
        resource_id: "123".to_owned(),
        storefront: Some("143441-1,29".to_owned()),
        url: "https://music.apple.com/us/song/123".to_owned(),
        track_id: None,
    }
}

fn execute_options<'a>(
    link: &'a reprise_net::urls::StoreLink,
    target: &'a Path,
    prefetched: Option<&'a PrefetchedTrack>,
) -> ExecuteTrackOptions<'a> {
    ExecuteTrackOptions {
        link,
        adam_id: "123",
        target,
        quality: "alac",
        overwrite: true,
        track_meta: None,
        embed_metadata: false,
        outputs: None,
        artwork_size: 600,
        artwork_format: "jpeg",
        faststart: false,
        concurrency: 2,
        video_quality: None,
        write_track_cover: true,
        target_resolver: None,
        prefetched,
        cover_position: None,
        segment_progress: None,
        byte_progress: None,
    }
}

// ---- 测试 ----

#[test]
fn subplayback_without_key_uri_reports_error() {
    let dir = temp_dir("no-key");
    let http = RouteMock::new()
        .route(
            "subPlaybackDispatch",
            vec![(200, plist_bytes(&dispatch_doc_with_playlist()))],
        )
        .route("cdn.example/master", vec![(200, MASTER_PLAYLIST.as_bytes().to_vec())])
        .route(
            "cdn.example/variant",
            vec![(200, MEDIA_PLAYLIST_NO_KEY.as_bytes().to_vec())],
        );
    let runtime = test_runtime(dir.clone(), Arc::clone(&http));
    let mut ctx = run_ctx(&dir, RunSource::Subplayback, Arc::clone(&http));
    let link = store_link();
    let target = dir.join("out.m4a");
    let options = execute_options(&link, &target, None);
    let err = runtime
        .execute_single_track(&mut ctx, options)
        .unwrap_err();
    match err {
        TrackError::Net(error) => assert_eq!(
            error.to_string(),
            "media playlist has no key URI"
        ),
        other => panic!("unexpected error: {other}"),
    }
    assert_eq!(http.call_count("subPlaybackDispatch"), 1);
    assert_eq!(http.call_count("cdn.example/master"), 1);
    assert_eq!(http.call_count("cdn.example/variant"), 1);
}

#[test]
fn subplayback_amd_refusal_retries_once_with_synced_clock() {
    let dir = temp_dir("amd-retry");
    let http = RouteMock::new()
        .route(
            "subPlaybackDispatch",
            vec![
                (200, plist_bytes(&dispatch_doc_amd_refusal())),
                (200, plist_bytes(&dispatch_doc_with_playlist())),
            ],
        )
        .route("cdn.example/master", vec![(200, MASTER_PLAYLIST.as_bytes().to_vec())])
        .route(
            "cdn.example/variant",
            vec![(200, MEDIA_PLAYLIST_NO_KEY.as_bytes().to_vec())],
        );
    let runtime = test_runtime(dir.clone(), Arc::clone(&http));
    let mut ctx = run_ctx(&dir, RunSource::Subplayback, Arc::clone(&http));
    let link = store_link();
    let target = dir.join("out.m4a");
    let err = runtime
        .execute_single_track(&mut ctx, execute_options(&link, &target, None))
        .unwrap_err();
    assert!(err.to_string().contains("no key URI"), "{err}");
    // 第一次 AMD 拒绝 + 一次重试 = 2 次 dispatch。
    assert_eq!(http.call_count("subPlaybackDispatch"), 2);
}

#[test]
fn subplayback_prefetched_doc_skips_dispatch() {
    let dir = temp_dir("prefetch-reuse");
    let http = RouteMock::new()
        .route("cdn.example/master", vec![(200, MASTER_PLAYLIST.as_bytes().to_vec())])
        .route(
            "cdn.example/variant",
            vec![(200, MEDIA_PLAYLIST_NO_KEY.as_bytes().to_vec())],
        );
    let runtime = test_runtime(dir.clone(), Arc::clone(&http));
    let mut ctx = run_ctx(&dir, RunSource::Subplayback, Arc::clone(&http));
    let prefetched = PrefetchedTrack {
        quality: "alac".to_owned(),
        candidate_index: 0,
        codec_tag: String::new(),
        quality_tag: String::new(),
        rank: Vec::new(),
        source: "subplayback".to_owned(),
        doc: Some(dispatch_doc_with_playlist()),
        cdn_headers: BTreeMap::new(),
        master_url: String::new(),
        variant: None,
        variant_url: String::new(),
        sbsync_packet: None,
    };
    let link = store_link();
    let target = dir.join("out.m4a");
    let err = runtime
        .execute_single_track(&mut ctx, execute_options(&link, &target, Some(&prefetched)))
        .unwrap_err();
    assert!(err.to_string().contains("no key URI"), "{err}");
    // 预取 doc 被复用：不发 dispatch；master/variant 仍现场获取。
    assert_eq!(http.call_count("subPlaybackDispatch"), 0);
    assert_eq!(http.call_count("cdn.example/master"), 1);
}

#[test]
fn subplayback_prefetched_source_mismatch_is_ignored() {
    let dir = temp_dir("prefetch-mismatch");
    let http = RouteMock::new()
        .route(
            "subPlaybackDispatch",
            vec![(200, plist_bytes(&dispatch_doc_with_playlist()))],
        )
        .route("cdn.example/master", vec![(200, MASTER_PLAYLIST.as_bytes().to_vec())])
        .route(
            "cdn.example/variant",
            vec![(200, MEDIA_PLAYLIST_NO_KEY.as_bytes().to_vec())],
        );
    let runtime = test_runtime(dir.clone(), Arc::clone(&http));
    let mut ctx = run_ctx(&dir, RunSource::Subplayback, Arc::clone(&http));
    let prefetched = PrefetchedTrack {
        quality: "alac".to_owned(),
        candidate_index: 0,
        codec_tag: String::new(),
        quality_tag: String::new(),
        rank: Vec::new(),
        source: "enhanced-hls".to_owned(),
        doc: Some(dispatch_doc_with_playlist()),
        cdn_headers: BTreeMap::new(),
        master_url: String::new(),
        variant: None,
        variant_url: String::new(),
        sbsync_packet: None,
    };
    let link = store_link();
    let target = dir.join("out.m4a");
    let err = runtime
        .execute_single_track(&mut ctx, execute_options(&link, &target, Some(&prefetched)))
        .unwrap_err();
    assert!(err.to_string().contains("no key URI"), "{err}");
    // source 不一致 → 预取被忽略，走全新 dispatch。
    assert_eq!(http.call_count("subPlaybackDispatch"), 1);
}

#[test]
fn subplayback_dispatch_failure_message_includes_diagnosis() {
    let dir = temp_dir("dispatch-diagnosis");
    let http = RouteMock::new().route(
        "subPlaybackDispatch",
        vec![(200, plist_bytes(&dispatch_doc_no_playlist_with_codes()))],
    );
    let runtime = test_runtime(dir.clone(), Arc::clone(&http));
    let mut ctx = run_ctx(&dir, RunSource::Subplayback, Arc::clone(&http));
    let link = store_link();
    let target = dir.join("out.m4a");
    let err = runtime
        .execute_single_track(&mut ctx, execute_options(&link, &target, None))
        .unwrap_err();
    let message = err.to_string();
    assert!(
        message.contains("subPlaybackDispatch rejected")
            && message.contains("failureType=SMPlaybackDenied")
            && message.contains("errorCode=5113"),
        "{message}"
    );
}

#[test]
fn enhanced_hls_acquires_tokens_and_reports_missing_key() {
    let dir = temp_dir("enhanced-no-key");
    let http = RouteMock::new()
        .route(
            "createMusicToken",
            vec![(200, br#"{"token": "media-token"}"#.to_vec())],
        )
        .route(
            "webPlayback",
            vec![(
                200,
                br#"{"data": [{"attributes": {"hls": "https://cdn.example/master.m3u8"}}]}"#
                    .to_vec(),
            )],
        )
        .route("cdn.example/master", vec![(200, MASTER_PLAYLIST.as_bytes().to_vec())])
        .route(
            "cdn.example/variant",
            vec![(200, MEDIA_PLAYLIST_NO_KEY.as_bytes().to_vec())],
        );
    let runtime = test_runtime(dir.clone(), Arc::clone(&http));
    let mut ctx = run_ctx(&dir, RunSource::EnhancedHls, Arc::clone(&http));
    // 预置 developer token：跳过 apiToken 抓取路径。
    ctx.session_core.lock().unwrap().developer_token = Some("dev-token".to_owned());
    let link = store_link();
    let target = dir.join("out.m4a");
    let err = runtime
        .execute_single_track(&mut ctx, execute_options(&link, &target, None))
        .unwrap_err();
    assert!(err.to_string().contains("no key URI"), "{err}");
    assert_eq!(http.call_count("createMusicToken"), 1);
    assert_eq!(http.call_count("webPlayback"), 1);
    assert_eq!(http.call_count("cdn.example/master"), 1);
    assert_eq!(ctx.session_core.lock().unwrap().media_user_token.as_deref(), Some("media-token"));
}

#[test]
fn track_error_display_and_source_chain() {
    let net = TrackError::from(reprise_net::error::Error::new("boom"));
    assert_eq!(net.to_string(), "boom");
    assert!(std::error::Error::source(&net).is_some());

    let session = TrackError::from(reprise_runtime::resilience::SessionExpired {
        message: "expired".to_owned(),
        session_expired: true,
        relogin_exhausted: false,
        missing: vec!["email".to_owned()],
        source: None,
    });
    assert_eq!(session.to_string(), "expired");
}