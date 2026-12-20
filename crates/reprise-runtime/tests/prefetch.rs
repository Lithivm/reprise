//! 对照 hiro `runtime.py` `_prefetch_track_stream` / `_prefetch_dir_group_tags`。
//!
//! 用 URL 路由 mock 驱动预取路径：subplayback dispatch → master/variant 选择、
//! AMD clock 重试、质量回退 candidate_index、classic 早退、目录组共享标签。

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
use reprise_net::http::{HttpAll, HttpError, HttpGet, HttpPost, HttpResponse, HttpStream};
use reprise_net::net::Clock;
use reprise_net::urls::StoreLink;
use reprise_runtime::prefetch::{dir_group_key, PrefetchGroupItem};
use reprise_runtime::run_context::{ReloginOptions, RunContext, RunSource, SessionCore};
use reprise_runtime::runtime::Runtime;
use reprise_runtime::traced_http::TracedHttp;
use serde_json::json;

const GUID: &str = "3b28f739c3319708347dde1836c1ab6eb66a";
const MASTER_URL: &str = "https://cdn.example/master.m3u8";

static SEQ: AtomicUsize = AtomicUsize::new(0);

fn temp_dir(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "reprise_prefetch_{}_{}_{}",
        std::process::id(),
        n,
        tag
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

// ---- URL 路由 mock（与 single_track 测试同款） ----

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

/// 带 classic 资产的 dispatch doc（无 hls url → 早退分支）。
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
    asset.insert(
        "metadata".to_owned(),
        PlistValue::Dictionary(meta),
    );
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

const MASTER_PLAYLIST: &str = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=128000,CODECS=\"mp4a.40.2,alac\",AUDIO=\"audio-44100\"\nhttps://cdn.example/variant.m3u8\n";

/// 仅 AAC 变体的 master（无 alac → 质量回退用）。
const MASTER_PLAYLIST_AAC: &str = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=128000,CODECS=\"mp4a.40.2\",AUDIO=\"audio-44100\"\nhttps://cdn.example/variant-aac.m3u8\n";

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

fn store_link(adam_id: &str) -> StoreLink {
    StoreLink {
        kind: "song".to_owned(),
        resource_id: adam_id.to_owned(),
        storefront: Some("143441-1,29".to_owned()),
        url: format!("https://music.apple.com/us/song/{adam_id}"),
        track_id: None,
    }
}

// ---- 测试 ----

#[test]
fn prefetch_subplayback_variant_path() {
    let dir = temp_dir("variant");
    let http = RouteMock::new()
        .route(
            "subPlaybackDispatch",
            vec![(200, plist_bytes(&dispatch_doc_with_playlist()))],
        )
        .route(
            MASTER_URL,
            vec![(200, MASTER_PLAYLIST.as_bytes().to_vec())],
        );
    let runtime = test_runtime(dir.clone(), http.clone());
    let mut ctx = run_ctx(&dir, RunSource::Subplayback, http.clone());
    let link = store_link("111");
    let options = reprise_runtime::prefetch::PrefetchTrackOptions {
        link: &link,
        adam_id: "111",
        quality: "alac",
        quality_priority: &[],
        video_quality: "best",
    };
    let stream = runtime.prefetch_track_stream(&mut ctx, &options).unwrap();
    assert_eq!(stream.source, "subplayback");
    assert_eq!(stream.quality, "alac");
    assert_eq!(stream.candidate_index, 0);
    assert_eq!(stream.master_url, MASTER_URL);
    assert!(stream.doc.is_some());
    assert!(stream.variant.is_some());
    assert!(!stream.codec_tag.is_empty());
    // rank 为 6 元组（hiro stream_template_rank：音频变体 [1, -idx, codec_tier, ...]）。
    assert_eq!(stream.rank.len(), 6);
    assert_eq!(stream.rank[0], 1);
    assert_eq!(http.call_count("subPlaybackDispatch"), 1);
    assert_eq!(http.call_count(MASTER_URL), 1);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn prefetch_amd_retry_once() {
    let dir = temp_dir("amd");
    let http = RouteMock::new()
        .route(
            "subPlaybackDispatch",
            vec![
                (200, plist_bytes(&dispatch_doc_amd_refusal())),
                (200, plist_bytes(&dispatch_doc_with_playlist())),
            ],
        )
        .route(
            MASTER_URL,
            vec![(200, MASTER_PLAYLIST.as_bytes().to_vec())],
        );
    let runtime = test_runtime(dir.clone(), http.clone());
    let mut ctx = run_ctx(&dir, RunSource::Subplayback, http.clone());
    let link = store_link("222");
    let options = reprise_runtime::prefetch::PrefetchTrackOptions {
        link: &link,
        adam_id: "222",
        quality: "alac",
        quality_priority: &[],
        video_quality: "best",
    };
    let stream = runtime.prefetch_track_stream(&mut ctx, &options).unwrap();
    assert!(stream.variant.is_some());
    assert_eq!(http.call_count("subPlaybackDispatch"), 2);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn prefetch_quality_fallback_candidate_index() {
    let dir = temp_dir("fallback");
    let http = RouteMock::new()
        .route(
            "subPlaybackDispatch",
            vec![(200, plist_bytes(&dispatch_doc_with_playlist()))],
        )
        .route(
            MASTER_URL,
            vec![(200, MASTER_PLAYLIST_AAC.as_bytes().to_vec())],
        );
    let runtime = test_runtime(dir.clone(), http.clone());
    let mut ctx = run_ctx(&dir, RunSource::Subplayback, http.clone());
    let link = store_link("333");
    let priority = vec!["aac".to_owned()];
    let options = reprise_runtime::prefetch::PrefetchTrackOptions {
        link: &link,
        adam_id: "333",
        quality: "alac",
        quality_priority: &priority,
        video_quality: "best",
    };
    let stream = runtime.prefetch_track_stream(&mut ctx, &options).unwrap();
    // alac 不可用 → 回退到 aac，candidate_index 记录位置。
    assert_eq!(stream.quality, "aac");
    assert_eq!(stream.candidate_index, 1);
    assert!(stream.variant.is_some());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn prefetch_classic_early_exit() {
    let dir = temp_dir("classic");
    let http = RouteMock::new().route(
        "subPlaybackDispatch",
        vec![(200, plist_bytes(&dispatch_doc_classic()))],
    );
    let runtime = test_runtime(dir.clone(), http.clone());
    let mut ctx = run_ctx(&dir, RunSource::Subplayback, http.clone());
    let link = store_link("444");
    let options = reprise_runtime::prefetch::PrefetchTrackOptions {
        link: &link,
        adam_id: "444",
        quality: "alac",
        quality_priority: &[],
        video_quality: "best",
    };
    let stream = runtime.prefetch_track_stream(&mut ctx, &options).unwrap();
    // classic 早退：doc 保留、无 variant、标签来自资产（无 flavor/bitrate → quality 空）。
    assert!(stream.doc.is_some());
    assert!(stream.variant.is_none());
    assert!(stream.master_url.is_empty());
    assert_eq!(stream.codec_tag, "AAC");
    assert!(stream.quality_tag.is_empty());
    assert_eq!(http.call_count(MASTER_URL), 0);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn prefetch_dir_group_tags_two_tracks_same_album() {
    let dir = temp_dir("group");
    let http = RouteMock::new()
        .route(
            "subPlaybackDispatch",
            vec![
                (200, plist_bytes(&dispatch_doc_with_playlist())),
                (200, plist_bytes(&dispatch_doc_with_playlist())),
            ],
        )
        .route(
            MASTER_URL,
            vec![
                (200, MASTER_PLAYLIST.as_bytes().to_vec()),
                (200, MASTER_PLAYLIST.as_bytes().to_vec()),
            ],
        );
    let runtime = test_runtime(dir.clone(), http.clone());
    let mut ctx = run_ctx(&dir, RunSource::Subplayback, http.clone());
    let link_a = store_link("555");
    let link_b = store_link("556");
    let key = Some("album\x00al1".to_owned());
    let items = vec![
        PrefetchGroupItem {
            pos: 0,
            link: &link_a,
            adam_id: "555",
            group_key: key.clone(),
            needs_dir_stream: true,
        },
        PrefetchGroupItem {
            pos: 1,
            link: &link_b,
            adam_id: "556",
            group_key: key,
            needs_dir_stream: true,
        },
    ];
    let (tags, streams) = runtime.prefetch_dir_group_tags(
        &mut ctx,
        &items,
        "alac",
        &[],
        "best",
    );
    // 同组两曲 → 探测两次，共享一个 (codec, quality) 标签。
    assert_eq!(http.call_count("subPlaybackDispatch"), 2);
    assert_eq!(tags.len(), 1);
    let shared = tags.get("album\x00al1").unwrap();
    assert!(!shared.0.is_empty());
    assert!(!shared.1.is_empty());
    assert_eq!(streams.len(), 2);
    assert!(streams.contains_key(&0));
    assert!(streams.contains_key(&1));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn prefetch_dir_group_tags_single_track_skipped() {
    let dir = temp_dir("single");
    let http = RouteMock::new();
    let runtime = test_runtime(dir.clone(), http.clone());
    let mut ctx = run_ctx(&dir, RunSource::Subplayback, http.clone());
    let link = store_link("666");
    let items = vec![PrefetchGroupItem {
        pos: 0,
        link: &link,
        adam_id: "666",
        group_key: Some("album\x00al2".to_owned()),
        needs_dir_stream: true,
    }];
    let (tags, streams) = runtime.prefetch_dir_group_tags(&mut ctx, &items, "alac", &[], "best");
    // 单曲目组不探测（hiro: 组计数 > 1 才进 work）。
    assert!(tags.is_empty());
    assert!(streams.is_empty());
    assert_eq!(http.calls().len(), 0);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn dir_group_key_cases() {
    use reprise_auth::live::catalog::CatalogTrack;
    // album：按 album_id。
    let track = CatalogTrack {
        album_id: "al-9".to_owned(),
        album: "Some Album".to_owned(),
        artist: "Some Artist".to_owned(),
        album_artist: "Album Artist".to_owned(),
        ..Default::default()
    };
    assert_eq!(
        dir_group_key(Some(&track), "album", None, "", None),
        Some("album\x00al-9".to_owned())
    );
    // album：无 album_id → album_name（artist 规范化小写）。
    let track_no_id = CatalogTrack {
        album_id: String::new(),
        album: "Some Album".to_owned(),
        artist: "Some Artist".to_owned(),
        album_artist: String::new(),
        ..Default::default()
    };
    assert_eq!(
        dir_group_key(Some(&track_no_id), "album", None, "", None),
        Some("album_name\x00some artist\x00some album".to_owned())
    );
    // album：collection_index 优先。
    assert_eq!(
        dir_group_key(Some(&track), "album", Some(7), "al-9", None),
        Some("album_col\x007".to_owned())
    );
    // playlist：resource_id 优先于名称。
    assert_eq!(
        dir_group_key(None, "playlist", None, "pl-1", Some("Mix")),
        Some("playlist\x00pl-1".to_owned())
    );
    assert_eq!(
        dir_group_key(None, "playlist", None, "", Some("Mix")),
        Some("playlist_name\x00mix".to_owned())
    );
    // 无曲目无集合信息 → None。
    assert_eq!(dir_group_key(None, "song", None, "", None), None);
}