//! Qobuz 源集成测试（离线 mock，不发真实请求）。
//!
//! 覆盖：登录（MD5 口令 + 表单）、搜索/专辑解析、签名校验、直链、
//! 断点续传/续传失败回退/音质回退链、lofty 打标（合成 FLAC）。

use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use reprise_net::http::{HttpAll, HttpError, HttpResponse};
use reprise_runtime::sources::proxy::{ProxyClient, ProxyOptions};
use reprise_runtime::sources::qobuz::*;

const APP_ID: &str = "test-app-id";
const APP_SECRET: &str = "test-app-secret";

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "reprise-qobuz-test-{}-{}-{}",
        tag,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn md5_hex(data: &[u8]) -> String {
    let digest = reprise_crypto::md5::md5(data);
    let mut out = String::with_capacity(32);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// 从 URL 查询串提取参数（保持顺序无关，按键查找）。
fn query_params(url: &str) -> Vec<(String, String)> {
    let query = url.split_once('?').map(|(_, q)| q).unwrap_or("");
    query
        .split('&')
        .filter(|p| !p.is_empty())
        .filter_map(|p| {
            let (k, v) = p.split_once('=')?;
            Some((k.to_owned(), v.to_owned()))
        })
        .collect()
}

fn param<'a>(params: &'a [(String, String)], key: &str) -> Option<&'a str> {
    params
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
}

/// JSON 响应 mock：按调用顺序弹出预置响应；记录 URL/POST 体。
struct JsonMock {
    responses: Mutex<Vec<(u16, Vec<u8>)>>,
    pub calls: AtomicUsize,
    pub last_url: Mutex<Option<String>>,
    pub last_body: Mutex<Option<Vec<u8>>>,
}

impl JsonMock {
    fn new(responses: Vec<(u16, Vec<u8>)>) -> Arc<Self> {
        Arc::new(Self {
            responses: Mutex::new(responses),
            calls: AtomicUsize::new(0),
            last_url: Mutex::new(None),
            last_body: Mutex::new(None),
        })
    }
}

impl reprise_net::http::HttpGet for JsonMock {
    fn get(
        &self,
        url: &str,
        _headers: &BTreeMap<String, String>,
        _range: Option<(u64, u64)>,
    ) -> Result<HttpResponse, HttpError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        *self.last_url.lock().unwrap() = Some(url.to_owned());
        let next = self.responses.lock().unwrap().remove(0);
        Ok(HttpResponse {
            status: next.0,
            body: next.1,
            headers: Vec::new(),
        })
    }
}

impl reprise_net::http::HttpPost for JsonMock {
    fn post(
        &self,
        url: &str,
        _headers: &BTreeMap<String, String>,
        body: &[u8],
    ) -> Result<HttpResponse, HttpError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        *self.last_url.lock().unwrap() = Some(url.to_owned());
        *self.last_body.lock().unwrap() = Some(body.to_vec());
        let next = self.responses.lock().unwrap().remove(0);
        Ok(HttpResponse {
            status: next.0,
            body: next.1,
            headers: Vec::new(),
        })
    }
}

impl reprise_net::http::HttpStream for JsonMock {
    fn stream_from(
        &self,
        _url: &str,
        _headers: &BTreeMap<String, String>,
        _start: u64,
        _writer: &mut dyn Write,
    ) -> Result<u64, HttpError> {
        Err(HttpError::new("stream not expected in JSON mock"))
    }
}

/// 下载 mock：getFileUrl 按序弹响应，流按序弹「写入内容/错误」。
struct DownloadMock {
    json: Arc<JsonMock>,
    streams: Mutex<Vec<Result<Vec<u8>, String>>>,
    pub stream_calls: AtomicUsize,
    pub last_start: AtomicUsize,
}

impl reprise_net::http::HttpGet for DownloadMock {
    fn get(
        &self,
        url: &str,
        headers: &BTreeMap<String, String>,
        range: Option<(u64, u64)>,
    ) -> Result<HttpResponse, HttpError> {
        reprise_net::http::HttpGet::get(&self.json, url, headers, range)
    }
}
impl reprise_net::http::HttpPost for DownloadMock {
    fn post(
        &self,
        url: &str,
        headers: &BTreeMap<String, String>,
        body: &[u8],
    ) -> Result<HttpResponse, HttpError> {
        reprise_net::http::HttpPost::post(&self.json, url, headers, body)
    }
}
impl reprise_net::http::HttpStream for DownloadMock {
    fn stream_from(
        &self,
        _url: &str,
        _headers: &BTreeMap<String, String>,
        start: u64,
        writer: &mut dyn Write,
    ) -> Result<u64, HttpError> {
        self.stream_calls.fetch_add(1, Ordering::SeqCst);
        self.last_start.store(start as usize, Ordering::SeqCst);
        let next = self.streams.lock().unwrap().remove(0);
        match next {
            Ok(data) => {
                writer.write_all(&data).unwrap();
                Ok(data.len() as u64)
            }
            Err(msg) => Err(HttpError::new(msg)),
        }
    }
}

fn session() -> QobuzSession {
    QobuzSession::unauthenticated(APP_ID.into(), APP_SECRET.into())
}

fn mk_client(mock: Arc<dyn HttpAll>) -> QobuzClient {
    QobuzClient::new(mock, session()).unwrap()
}

fn track_hit() -> TrackHit {
    TrackHit {
        id: 12345,
        title: "Get Lucky".into(),
        artist: "Daft Punk".into(),
        album: "Random Access Memories".into(),
        album_id: "xr123".into(),
        duration_ms: Some(253_000),
        isrc: "USSM11301520".into(),
        track_number: Some(1),
        disc_number: Some(1),
        cover_url: Some("https://img/c.jpg".into()),
        url: None,
        performer: Some("Daft Punk".into()),
        composer: None,
        label: None,
        upc: None,
        date: Some("2013-05-17T00:00:00.000Z".into()),
    }
}

// ---------------------------------------------------------------------------
// 认证
// ---------------------------------------------------------------------------

#[test]
fn login_posts_md5_password_and_stores_token() {
    let login_body = br#"{"user_auth_token":"tok-abc","user":{"id":42}}"#.to_vec();
    let mock = JsonMock::new(vec![(200, login_body)]);
    let mut client = mk_client(mock.clone());

    let session = client.login("user@example.com", "hunter2").unwrap();
    assert_eq!(session.user_auth_token, "tok-abc");
    assert_eq!(session.user_id, "42");
    // 客户端会话同步更新。
    assert_eq!(client.session().user_auth_token, "tok-abc");

    // 请求体：email + MD5(明文) + app_id（表单编码）。
    let body = String::from_utf8(mock.last_body.lock().unwrap().clone().unwrap()).unwrap();
    assert!(body.contains("email=user%40example.com"), "body: {body}");
    assert!(body.contains(&format!("password={}", md5_hex(b"hunter2"))), "body: {body}");
    assert!(body.contains(&format!("app_id={APP_ID}")), "body: {body}");
    // 端点与明文口令无关。
    assert!(mock.last_url.lock().unwrap().as_deref().unwrap().ends_with("/user/login"));
    assert!(!body.contains("hunter2"));
}

#[test]
fn login_missing_token_errors() {
    let mock = JsonMock::new(vec![(200, br#"{"user":{"id":42}}"#.to_vec())]);
    let mut client = mk_client(mock);
    let err = client.login("a@b.c", "pw").unwrap_err();
    assert!(err.to_string().contains("user_auth_token"), "{err}");
}

#[test]
fn empty_app_credentials_rejected() {
    let mock = JsonMock::new(vec![]);
    let err = QobuzClient::new(
        mock,
        QobuzSession::unauthenticated(String::new(), String::new()),
    )
    .unwrap_err();
    assert!(err.to_string().contains("app_id"), "{err}");
}

// ---------------------------------------------------------------------------
// 搜索 / 详情 / 签名
// ---------------------------------------------------------------------------

#[test]
fn search_tracks_maps_hits_and_signs_request() {
    let search_body = br#"{"tracks":{"items":[
        {"id":1,"title":"Song A","duration":100,"isrc":"X1","track_number":1,"media_number":1,
         "performer":"Artist A","album":{"id":"al1","title":"Album A","artist":"Artist A"}},
        {"id":2,"title":"Song B","duration":200,
         "album":{"id":"al2","title":"Album B","artist":{"name":"Artist B"}}}
    ]}}"#.to_vec();
    let mock = JsonMock::new(vec![(200, search_body)]);
    let client = mk_client(mock.clone());

    let tracks = client.search_tracks("song", 10).unwrap();
    assert_eq!(tracks.len(), 2);
    assert_eq!(tracks[0].source_id, "1");
    assert_eq!(tracks[0].title, "Song A");
    assert_eq!(tracks[0].artist, "Artist A");
    assert_eq!(tracks[0].album, "Album A");
    assert_eq!(tracks[0].duration_ms, Some(100_000));
    assert_eq!(tracks[0].isrc, "X1");
    assert_eq!(tracks[1].artist, "Artist B"); // 对象形态 artist 宽松解析

    // 签名校验：request_sig = MD5(GET + /track/search + 排序 params + secret)。
    let url = mock.last_url.lock().unwrap().clone().unwrap();
    let params = query_params(&url);
    let ts = param(&params, "request_ts").unwrap().to_owned();
    let sig = param(&params, "request_sig").unwrap().to_owned();
    let mut sorted = vec![
        ("query".to_owned(), "song".to_owned()),
        ("limit".to_owned(), "10".to_owned()),
        ("app_id".to_owned(), APP_ID.to_owned()),
        ("request_ts".to_owned(), ts),
    ];
    sorted.sort_by(|a, b| a.0.cmp(&b.0));
    let mut input = String::from("GET/track/search");
    for (k, v) in &sorted {
        input.push_str(k);
        input.push_str(v);
    }
    input.push_str(APP_SECRET);
    assert_eq!(sig, md5_hex(input.as_bytes()));
}

#[test]
fn get_album_parses_metadata_and_tracks() {
    let album_body = br#"{"id":"xr123","title":"Random Access Memories","artist":"Daft Punk",
        "upc":"886443835723","cover":{"url":"https://img/c.jpg"},"released_at":"2013-05-17",
        "tracks":{"items":[
            {"id":1,"title":"Give Life Back to Music","duration":167,"track_number":1,"media_number":1,
             "album":{"id":"xr123","title":"Random Access Memories","artist":"Daft Punk"}},
            {"id":2,"title":"Giorgio by Moroder","duration":395,"track_number":2,"media_number":1,
             "album":{"id":"xr123","title":"Random Access Memories","artist":"Daft Punk"}}
        ]}}"#.to_vec();
    let mock = JsonMock::new(vec![(200, album_body)]);
    let client = mk_client(mock);

    let detail = client.get_album("xr123").unwrap();
    assert_eq!(detail.album.id, "xr123");
    assert_eq!(detail.album.title, "Random Access Memories");
    assert_eq!(detail.album.artist, "Daft Punk");
    assert_eq!(detail.album.upc, "886443835723");
    assert_eq!(detail.tracks.len(), 2);
    assert_eq!(detail.tracks[0].title, "Give Life Back to Music");
    assert_eq!(detail.tracks[0].duration_ms, Some(167_000));
}

#[test]
fn get_file_url_returns_cdn_and_errors_cleanly_without_url() {
    // 有 URL。
    let ok = JsonMock::new(vec![(200, br#"{"url":"https://cdn.example/x.flac"}"#.to_vec())]);
    let client = mk_client(ok);
    let url = client.get_file_url(12345, 6).unwrap();
    assert_eq!(url, "https://cdn.example/x.flac");

    // 无 URL（音质不可用/无订阅）→ 干净报错。
    let missing = JsonMock::new(vec![(200, br#"{}"#.to_vec())]);
    let client = mk_client(missing);
    let err = client.get_file_url(12345, 27).unwrap_err();
    assert!(err.to_string().contains("has no download URL"), "{err}");
}

#[test]
fn get_file_url_prefers_account_and_falls_back_to_proxy() {
    let fast = ProxyOptions {
        min_interval: Duration::ZERO,
        cache_ttl: Duration::from_secs(360),
        retry_delay: Duration::ZERO,
        ..ProxyOptions::default()
    };
    // 未登录：走代理，不发 /track/getFileUrl。
    let proxy_mock = JsonMock::new(vec![(
        200,
        br#"{"url":"https://cdn.example/proxy.flac"}"#.to_vec(),
    )]);
    let qobuz_mock = JsonMock::new(vec![(
        200,
        br#"{"url":"https://cdn.example/should-not-be-used.flac"}"#.to_vec(),
    )]);
    let proxy = Arc::new(ProxyClient::with_options(proxy_mock.clone(), fast));
    let client = mk_client(qobuz_mock.clone()).with_proxy(Some(proxy.clone()));
    assert_eq!(
        client.get_file_url(12345, 6).unwrap(),
        "https://cdn.example/proxy.flac"
    );
    assert!(proxy_mock
        .last_url
        .lock()
        .unwrap()
        .as_deref()
        .unwrap()
        .contains("source=qobuz"));
    assert!(qobuz_mock.last_url.lock().unwrap().is_none());

    // 已登录：优先自有账号，不请求代理。
    let official_mock = JsonMock::new(vec![(
        200,
        br#"{"url":"https://cdn.example/official.flac"}"#.to_vec(),
    )]);
    let logged = QobuzClient::new(
        official_mock.clone(),
        QobuzSession {
            user_auth_token: "tok".into(),
            ..session()
        },
    )
    .unwrap()
    .with_proxy(Some(proxy));
    assert_eq!(
        logged.get_file_url(12345, 6).unwrap(),
        "https://cdn.example/official.flac"
    );
    assert!(official_mock
        .last_url
        .lock()
        .unwrap()
        .as_deref()
        .unwrap()
        .contains("/track/getFileUrl"));
}

#[test]
fn http_error_status_surfaces() {
    let mock = JsonMock::new(vec![(401, br#"{"message":"unauthorized"}"#.to_vec())]);
    let client = mk_client(mock);
    let err = client.get_track(1).unwrap_err();
    let text = err.to_string();
    assert!(text.contains("401"), "{text}");
    assert!(text.contains("unauthorized"), "{text}");
}

// ---------------------------------------------------------------------------
// 下载：续传 / 回退
// ---------------------------------------------------------------------------

#[test]
fn download_resumes_from_existing_file() {
    let dir = temp_dir("resume");
    let out = dir.join("01 - Get Lucky.flac");
    // 预置 4 字节旧内容。
    std::fs::write(&out, b"OLD!").unwrap();

    let json = JsonMock::new(vec![(200, br#"{"url":"https://cdn/x.flac"}"#.to_vec())]);
    let mock = Arc::new(DownloadMock {
        json,
        streams: Mutex::new(vec![Ok(b"REST".to_vec())]),
        stream_calls: AtomicUsize::new(0),
        last_start: AtomicUsize::new(0),
    });
    let client = mk_client(mock.clone());

    let result = client
        .download_track(&track_hit(), 6, &out, false, None)
        .unwrap();
    assert_eq!(result.format_id, 6);
    assert_eq!(result.bytes, 4);
    assert!(result.resumed);
    // 文件 = 旧内容 + 新内容（append）。
    assert_eq!(std::fs::read(&out).unwrap(), b"OLD!REST");
    assert_eq!(mock.last_start.load(Ordering::SeqCst), 4);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn download_falls_back_to_fresh_when_resume_unsupported() {
    let dir = temp_dir("fresh");
    let out = dir.join("01 - Get Lucky.flac");
    std::fs::write(&out, b"OLD!").unwrap();

    let json = JsonMock::new(vec![(200, br#"{"url":"https://cdn/x.flac"}"#.to_vec())]);
    let mock = Arc::new(DownloadMock {
        json,
        streams: Mutex::new(vec![
            Err("range not supported".into()),
            Ok(b"FULLDATA".to_vec()),
        ]),
        stream_calls: AtomicUsize::new(0),
        last_start: AtomicUsize::new(0),
    });
    let client = mk_client(mock.clone());

    let result = client
        .download_track(&track_hit(), 6, &out, false, None)
        .unwrap();
    assert_eq!(result.bytes, 8);
    assert!(!result.resumed); // 全新重下
    assert_eq!(std::fs::read(&out).unwrap(), b"FULLDATA");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn download_416_means_already_complete() {
    let dir = temp_dir("complete");
    let out = dir.join("01 - Get Lucky.flac");
    std::fs::write(&out, b"COMPLETE").unwrap();

    let json = JsonMock::new(vec![(200, br#"{"url":"https://cdn/x.flac"}"#.to_vec())]);
    let mock = Arc::new(DownloadMock {
        json,
        streams: Mutex::new(vec![Ok(vec![])]), // 416 → 0 字节
        stream_calls: AtomicUsize::new(0),
        last_start: AtomicUsize::new(0),
    });
    let client = mk_client(mock);

    let result = client
        .download_track(&track_hit(), 6, &out, false, None)
        .unwrap();
    assert_eq!(result.bytes, 0);
    assert!(result.resumed);
    assert_eq!(std::fs::read(&out).unwrap(), b"COMPLETE"); // 未改动
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn quality_fallback_chain_picks_lower_format() {
    let dir = temp_dir("chain");
    let stem = dir.join("01 - Get Lucky");

    // getFileUrl：27 → 无 URL；7 → 无 URL；6 → 有 URL。
    let json = JsonMock::new(vec![
        (200, br#"{}"#.to_vec()),
        (200, br#"{}"#.to_vec()),
        (200, br#"{"url":"https://cdn/x.flac"}"#.to_vec()),
    ]);
    let mock = Arc::new(DownloadMock {
        json,
        streams: Mutex::new(vec![Ok(b"FLAC16".to_vec())]),
        stream_calls: AtomicUsize::new(0),
        last_start: AtomicUsize::new(0),
    });
    let client = mk_client(mock);

    let result = client
        .download_track_with_fallback(&track_hit(), "best", &stem, false, None)
        .unwrap();
    assert_eq!(result.format_id, 6); // 回退到 FLAC 16/44
    assert_eq!(result.path.extension().unwrap(), "flac");
    assert!(result.path.starts_with(&dir));
    assert_eq!(std::fs::read(&result.path).unwrap(), b"FLAC16");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn quality_chain_mp3_produces_mp3_extension() {
    let dir = temp_dir("mp3");
    let stem = dir.join("01 - Get Lucky");

    let json = JsonMock::new(vec![(200, br#"{"url":"https://cdn/x.mp3"}"#.to_vec())]);
    let mock = Arc::new(DownloadMock {
        json,
        streams: Mutex::new(vec![Ok(b"ID3...".to_vec())]),
        stream_calls: AtomicUsize::new(0),
        last_start: AtomicUsize::new(0),
    });
    let client = mk_client(mock);

    let result = client
        .download_track_with_fallback(&track_hit(), "mp3", &stem, false, None)
        .unwrap();
    assert_eq!(result.format_id, 5);
    assert_eq!(result.path.extension().unwrap(), "mp3");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn invalid_quality_name_errors() {
    let err = quality_chain("ultra").unwrap_err();
    assert!(err.to_string().contains("unknown qobuz quality"), "{err}");
}

// ---------------------------------------------------------------------------
// 打标（合成 FLAC）
// ---------------------------------------------------------------------------

/// 合成最小 FLAC：fLaC + STREAMINFO + 空 VORBIS_COMMENT（lofty 可解析为音频文件）。
fn synthetic_flac() -> Vec<u8> {
    let mut out = b"fLaC".to_vec();
    // STREAMINFO（type 0，非末块，34 字节）；块长度 3 字节大端。
    out.push(0x00);
    out.extend_from_slice(&34u32.to_be_bytes()[1..]);
    let mut info = [0u8; 34];
    info[0..2].copy_from_slice(&4096u16.to_be_bytes()); // min block size
    info[2..4].copy_from_slice(&4096u16.to_be_bytes()); // max block size
    // bytes 4..10：min/max frame size（0）；10..18：采样率/声道/位深/总样本。
    let layout = (44100u64 << 44) | (1u64 << 41) | (15u64 << 36); // 44.1kHz、立体声、16bit、0 样本
    info[10..18].copy_from_slice(&layout.to_be_bytes());
    out.extend_from_slice(&info);
    // VORBIS_COMMENT（type 4，末块，0 条评论）；块内长度一律小端（Vorbis 注释规范）。
    let mut vc = Vec::new();
    let vendor = b"reprise-test";
    vc.extend_from_slice(&(vendor.len() as u32).to_le_bytes());
    vc.extend_from_slice(vendor);
    vc.extend_from_slice(&0u32.to_le_bytes());
    out.push(0x84); // last-block flag | type 4
    out.extend_from_slice(&((vc.len() as u32).to_be_bytes())[1..]);
    out.extend_from_slice(&vc);
    out
}

#[test]
fn tag_audio_file_writes_vorbis_tags_and_picture() {
    let dir = temp_dir("tag");
    let path = dir.join("track.flac");
    std::fs::write(&path, synthetic_flac()).unwrap();

    let tags = QobuzTags {
        title: "Get Lucky".into(),
        artist: "Daft Punk".into(),
        album: "Random Access Memories".into(),
        track_number: Some(1),
        disc_number: Some(1),
        year: Some("2013".into()),
        isrc: "USSM11301520".into(),
        performer: Some("Daft Punk".into()),
        composer: None,
        label: None,
        upc: None,
    };
    let cover = b"\x89PNG\r\n\x1a\nfakepng".to_vec();
    tag_audio_file(&path, &tags, Some(&cover), "image/png").unwrap();

    // 回读校验。
    use lofty::file::TaggedFileExt;
    use lofty::tag::ItemKey;
    let tagged = lofty::read_from_path(&path).unwrap();
    let tag = tagged.primary_tag().expect("vorbis tag");
    let title = tag.get_string(ItemKey::from_key(lofty::tag::TagType::VorbisComments, "TITLE").unwrap()).unwrap();
    assert_eq!(title, "Get Lucky");
    let artist = tag.get_string(ItemKey::from_key(lofty::tag::TagType::VorbisComments, "ARTIST").unwrap()).unwrap();
    assert_eq!(artist, "Daft Punk");
    let album = tag.get_string(ItemKey::from_key(lofty::tag::TagType::VorbisComments, "ALBUM").unwrap()).unwrap();
    assert_eq!(album, "Random Access Memories");
    let track = tag.get_string(ItemKey::from_key(lofty::tag::TagType::VorbisComments, "TRACKNUMBER").unwrap()).unwrap();
    assert_eq!(track, "1");
    let isrc = tag.get_string(ItemKey::from_key(lofty::tag::TagType::VorbisComments, "ISRC").unwrap()).unwrap();
    assert_eq!(isrc, "USSM11301520");
    // 封面已嵌入。
    assert_eq!(tag.pictures().len(), 1);

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn tag_audio_file_clean_error_on_garbage() {
    let dir = temp_dir("garbage");
    let path = dir.join("not-audio.flac");
    std::fs::write(&path, b"this is not audio").unwrap();
    let tags = QobuzTags::default();
    let err = tag_audio_file(&path, &tags, None, "image/jpeg").unwrap_err();
    assert!(err.to_string().contains("lofty"), "{err}");
    std::fs::remove_dir_all(&dir).ok();
}