//! 网易云下载引擎集成测试（M4）：mock HTTP，离线验证
//! 分块 Range 下载 / 断点续传 / MD5 校验失败丢弃重试 / Range 不支持回退单流 / 503 重试。

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use reprise_net::http::{HttpError, HttpGet, HttpPost, HttpStream, HttpResponse};
use reprise_runtime::sources::netease::client::{ClientOptions, NeteaseClient};
use reprise_runtime::sources::netease::ResolveSource;
use reprise_runtime::sources::netease::engine::{
    Engine, EngineOptions, FailKind, TrackError, journal_path, tuning,
};
use reprise_runtime::sources::netease::models::{AlbumRef, Artist, Level, Privilege, Track};
use reprise_runtime::sources::netease::session::Session;

// ---------------------------------------------------------------------------
// mock
// ---------------------------------------------------------------------------

/// 组合 mock：POST（eapi）按序弹明文 JSON；GET 按 Range 服务固定载荷。
struct NeteaseMock {
    api_responses: Mutex<Vec<Vec<u8>>>,
    payload: Vec<u8>,
    /// 前 N 次 Range GET 返回 503（可重试拥塞信号）。
    fail_ranges_first_n: AtomicUsize,
    /// 所有 Range GET 返回 200 + 短 body → 服务器不支持 Range，引擎应回退单流。
    no_ranges: AtomicBool,
    /// 服务损坏字节（MD5 校验必失败）。
    corrupt: AtomicUsize,
    /// 已服务的 Range 请求（start, length）。
    ranges: Mutex<Vec<(u64, u64)>>,
    stream_calls: AtomicUsize,
    /// 探针是否已弹过（区分探针与分块请求）。
    probed: AtomicUsize,
    /// GD Studio API 的响应体（设置后所有 `music-api.gdstudio.xyz` GET 返回它）。
    gd_body: Mutex<Option<String>>,
    /// GD API 收到的请求（URL, headers）。
    gd_requests: Mutex<Vec<(String, BTreeMap<String, String>)>>,
}

impl NeteaseMock {
    fn new(payload: Vec<u8>, api_responses: Vec<Vec<u8>>) -> Arc<Self> {
        Arc::new(Self {
            api_responses: Mutex::new(api_responses),
            payload,
            fail_ranges_first_n: AtomicUsize::new(0),
            no_ranges: AtomicBool::new(false),
            corrupt: AtomicUsize::new(0),
            ranges: Mutex::new(Vec::new()),
            stream_calls: AtomicUsize::new(0),
            probed: AtomicUsize::new(0),
            gd_body: Mutex::new(None),
            gd_requests: Mutex::new(Vec::new()),
        })
    }

    fn with_gd(self: &Arc<Self>, body: String) -> Arc<Self> {
        *self.gd_body.lock().unwrap() = Some(body);
        self.clone()
    }

    fn with_fail_ranges(self: &Arc<Self>, n: usize) -> Arc<Self> {
        self.fail_ranges_first_n.store(n, Ordering::SeqCst);
        self.clone()
    }

    fn with_no_ranges(self: &Arc<Self>) -> Arc<Self> {
        self.no_ranges.store(true, Ordering::SeqCst);
        self.clone()
    }

    fn with_corrupt(self: &Arc<Self>) -> Arc<Self> {
        self.corrupt.store(1, Ordering::SeqCst);
        self.clone()
    }

    fn ranges(&self) -> Vec<(u64, u64)> {
        self.ranges.lock().unwrap().clone()
    }
}

impl HttpGet for NeteaseMock {
    fn get(
        &self,
        url: &str,
        headers: &BTreeMap<String, String>,
        range: Option<(u64, u64)>,
    ) -> Result<HttpResponse, HttpError> {
        if url.contains("music-api.gdstudio.xyz") {
            self.gd_requests
                .lock()
                .unwrap()
                .push((url.to_owned(), headers.clone()));
            let body = self.gd_body.lock().unwrap().clone().unwrap_or_default();
            return Ok(HttpResponse {
                status: 200,
                body: body.into_bytes(),
                headers: Vec::new(),
            });
        }
        let Some((start, length)) = range else {
            return Err(HttpError::new("unexpected plain GET"));
        };
        // 探针：range (0, 1)。
        if start == 0 && length == 1 {
            self.probed.fetch_add(1, Ordering::SeqCst);
            return Ok(HttpResponse {
                status: 206,
                body: self.payload[..1].to_vec(),
                headers: vec![(
                    "content-range".into(),
                    format!("bytes 0-0/{}", self.payload.len()),
                )],
            });
        }
        self.ranges.lock().unwrap().push((start, length));
        if self.no_ranges.load(Ordering::SeqCst) {
            // 服务器忽略 Range：200 + 与请求不符的短 body → RangeUnsupported。
            return Ok(HttpResponse {
                status: 200,
                body: self.payload[..16.min(self.payload.len())].to_vec(),
                headers: Vec::new(),
            });
        }
        if self.fail_ranges_first_n.fetch_update(
            Ordering::SeqCst,
            Ordering::SeqCst,
            |n| if n > 0 { Some(n - 1) } else { None },
        ).is_ok()
        {
            return Ok(HttpResponse {
                status: 503,
                body: Vec::new(),
                headers: Vec::new(),
            });
        }
        let end = (start + length).min(self.payload.len() as u64);
        let mut body = self.payload[start as usize..end as usize].to_vec();
        if self.corrupt.load(Ordering::SeqCst) != 0 && !body.is_empty() {
            body[0] ^= 0xFF; // 损坏首字节 → MD5 必失败。
        }
        Ok(HttpResponse {
            status: 206,
            body,
            headers: vec![(
                "content-range".into(),
                format!("bytes {start}-{} /{}", end - 1, self.payload.len()),
            )],
        })
    }
}

impl HttpPost for NeteaseMock {
    fn post(
        &self,
        _url: &str,
        _headers: &BTreeMap<String, String>,
        _body: &[u8],
    ) -> Result<HttpResponse, HttpError> {
        let next = {
            let mut queue = self.api_responses.lock().unwrap();
            if queue.is_empty() {
                return Err(HttpError::new("no more api responses"));
            }
            queue.remove(0)
        };
        Ok(HttpResponse {
            status: 200,
            body: next,
            headers: Vec::new(),
        })
    }
}

impl HttpStream for NeteaseMock {
    fn stream_from(
        &self,
        _url: &str,
        _headers: &BTreeMap<String, String>,
        _start: u64,
        writer: &mut dyn Write,
    ) -> Result<u64, HttpError> {
        self.stream_calls.fetch_add(1, Ordering::SeqCst);
        writer
            .write_all(&self.payload)
            .map_err(|e| HttpError::new(e.to_string()))?;
        Ok(self.payload.len() as u64)
    }
}

// ---------------------------------------------------------------------------
// fixture
// ---------------------------------------------------------------------------

/// 确定性载荷（约 1.2 MiB → 3 个分块）。
fn payload() -> Vec<u8> {
    (0..1_258_291u32).map(|i| (i.wrapping_mul(31) >> 3) as u8).collect()
}

fn md5_hex(data: &[u8]) -> String {
    reprise_crypto::md5::md5(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// 首次 eapi 调用前客户端会注册访客令牌（`/register/anonimous`），先弹掉它。
fn guest_reg() -> Vec<u8> {
    br#"{"code":200}"#.to_vec()
}

fn song_url_json(id: u64, url: &str, size: u64, md5: &str) -> Vec<u8> {
    serde_json::json!({
        "code": 200,
        "data": [{
            "id": id,
            "url": url,
            "size": size,
            "md5": md5,
            "code": 200,
            "level": "lossless",
            "type": "flac",
            "br": 927000,
            "fee": 0,
            "freeTrialInfo": null,
        }],
    })
    .to_string()
    .into_bytes()
}

fn track(id: u64) -> Track {
    Track {
        id,
        name: format!("歌 {id}"),
        aliases: Vec::new(),
        translated_names: Vec::new(),
        artists: vec![Artist {
            id: 1,
            name: "歌手".into(),
        }],
        album: AlbumRef {
            id: 10,
            name: "专辑".into(),
            pic_url: None,
        },
        duration_ms: 60_000,
        track_no: 1,
        disc: "1".into(),
        publish_time_ms: Some(1_700_000_000_000),
        fee: 0,
        privilege: Privilege::default(),
    }
}

fn temp_out(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "reprise-netease-engine-{tag}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn no_progress() -> reprise_runtime::sources::netease::engine::ProgressFn {
    Arc::new(|_, _| {})
}

fn engine_options(out: &Path) -> EngineOptions {
    EngineOptions {
        level: Level::Lossless,
        out_dir: out.to_path_buf(),
        overwrite: false,
        embed_cover: false,
        write_lyrics: false,
        allow_lower_quality: false,
        quality_priority: Vec::new(),
        name_template: None,
        dir_template: None,
        resolve_source: ResolveSource::Official,
    }
}

fn build(http: Arc<NeteaseMock>) -> Engine {
    let client = NeteaseClient::new(http.clone(), Session::new(), ClientOptions::default());
    Engine::new(client, http)
}

fn final_path(out: &Path, id: u64) -> PathBuf {
    out.join("专辑").join(format!("01 - 歌 {id}.flac"))
}

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------

#[test]
fn chunked_download_verifies_and_writes() {
    let data = payload();
    let md5 = md5_hex(&data);
    let http = NeteaseMock::new(
        data.clone(),
        vec![guest_reg(), song_url_json(1, "https://cdn/x.flac", data.len() as u64, &md5)],
    );
    let out = temp_out("chunked");
    let engine = build(http.clone());

    let result = engine
        .download_track(&track(1), &engine_options(&out), no_progress())
        .expect("download should succeed");

    assert_eq!(result.bytes, data.len() as u64);
    assert_eq!(result.level, "lossless");
    let written = std::fs::read(final_path(&out, 1)).unwrap();
    assert_eq!(written, data);
    // 3 个分块全部请求过。
    assert_eq!(http.ranges().len(), 3);
    std::fs::remove_dir_all(&out).ok();
}

#[test]
fn resume_skips_completed_chunks() {
    let data = payload();
    let md5 = md5_hex(&data);
    let http = NeteaseMock::new(
        data.clone(),
        vec![guest_reg(), song_url_json(1, "https://cdn/x.flac", data.len() as u64, &md5)],
    );
    let out = temp_out("resume");
    let engine = build(http.clone());

    // 预置：part 已含第 0 块正确字节 + 日志记录第 0 块完成。
    let part = final_path(&out, 1).with_extension("flac.part");
    std::fs::create_dir_all(part.parent().unwrap()).unwrap();
    let mut pre = data[..tuning::CHUNK_SIZE as usize].to_vec();
    pre.extend(std::iter::repeat(0u8).take(data.len() - pre.len()));
    std::fs::write(&part, &pre).unwrap();
    let key = format!("1:{md5}");
    let header = format!("NMDR1 {} {} {key}\n", tuning::CHUNK_SIZE, data.len());
    std::fs::write(journal_path(&part), [header.as_bytes(), &[0u8, 0, 0, 0]].concat()).unwrap();

    let result = engine
        .download_track(&track(1), &engine_options(&out), no_progress())
        .expect("resume should succeed");

    let written = std::fs::read(final_path(&out, 1)).unwrap();
    assert_eq!(written, data);
    // 第 0 块不再请求；其余两块请求。
    let ranges = http.ranges();
    assert_eq!(ranges.len(), 2);
    assert!(ranges.iter().all(|&(start, _)| start != 0));
    assert_eq!(result.bytes, data.len() as u64);
    std::fs::remove_dir_all(&out).ok();
}

#[test]
fn md5_mismatch_discards_and_fails() {
    let data = payload();
    let md5 = md5_hex(&data);
    // 服务端声明的 md5 与实际（被损坏的）字节不符。
    let http = NeteaseMock::new(
        data.clone(),
        vec![guest_reg(), song_url_json(1, "https://cdn/x.flac", data.len() as u64, &md5)],
    )
    .with_corrupt();
    let out = temp_out("corrupt");
    let engine = build(http);

    let err = engine
        .download_track(&track(1), &engine_options(&out), no_progress())
        .expect_err("corrupt download should fail");
    match err {
        TrackError::Failed { kind: FailKind::Network, .. } => {}
        other => panic!("unexpected error: {other}"),
    }
    // part 与日志都被丢弃。
    let part = final_path(&out, 1).with_extension("flac.part");
    assert!(!part.exists());
    assert!(!journal_path(&part).exists());
    std::fs::remove_dir_all(&out).ok();
}

#[test]
fn range_unsupported_falls_back_to_stream() {
    let data = payload();
    let md5 = md5_hex(&data);
    let http = NeteaseMock::new(
        data.clone(),
        vec![guest_reg(), song_url_json(1, "https://cdn/x.flac", data.len() as u64, &md5)],
    )
    .with_no_ranges();
    let out = temp_out("stream");
    let engine = build(http.clone());

    let result = engine
        .download_track(&track(1), &engine_options(&out), no_progress())
        .expect("stream fallback should succeed");

    assert_eq!(result.bytes, data.len() as u64);
    assert_eq!(http.stream_calls.load(Ordering::SeqCst), 1);
    // 首个分块请求即发现不支持 Range，随后整文件单流下载。
    assert!(http.ranges().len() <= 1, "chunk requests: {:?}", http.ranges());
    let written = std::fs::read(final_path(&out, 1)).unwrap();
    assert_eq!(written, data);
    std::fs::remove_dir_all(&out).ok();
}

#[test]
fn transient_503_retries_and_succeeds() {
    let data = payload();
    let md5 = md5_hex(&data);
    let http = NeteaseMock::new(
        data.clone(),
        vec![guest_reg(), song_url_json(1, "https://cdn/x.flac", data.len() as u64, &md5)],
    )
    .with_fail_ranges(2);
    let out = temp_out("retry");
    let engine = build(http.clone());

    let result = engine
        .download_track(&track(1), &engine_options(&out), no_progress())
        .expect("retry after 503 should succeed");

    assert_eq!(result.bytes, data.len() as u64);
    let written = std::fs::read(final_path(&out, 1)).unwrap();
    assert_eq!(written, data);
    std::fs::remove_dir_all(&out).ok();
}

#[test]
fn name_and_dir_templates_render_paths() {
    let data = payload();
    let md5 = md5_hex(&data);
    let http = NeteaseMock::new(
        data.clone(),
        vec![guest_reg(), song_url_json(1, "https://cdn/x.flac", data.len() as u64, &md5)],
    );
    let out = temp_out("template");
    let engine = build(http);

    let mut opts = engine_options(&out);
    opts.dir_template = Some("{album}".into());
    opts.name_template = Some("{track:02d} {artist} - {title}".into());
    let result = engine
        .download_track(&track(1), &opts, no_progress())
        .expect("template download should succeed");

    // 期望：out/专辑/01 歌手 - 歌 1.flac
    let expected = out.join("专辑").join("01 歌手 - 歌 1.flac");
    assert_eq!(result.path, expected, "got {}", result.path.display());
    assert!(expected.is_file());
    std::fs::remove_dir_all(&out).ok();
}

#[test]
fn quality_priority_falls_back_to_lower() {
    let data = payload();
    let md5 = md5_hex(&data);
    // 服务端只给 higher（低于请求的 lossless）。
    let url_json = serde_json::json!({
        "code": 200,
        "data": [{ "id": 1, "url": "https://cdn/x.flac", "size": data.len(), "md5": md5, "code": 200, "level": "higher", "type": "flac" }],
    })
    .to_string()
    .into_bytes();
    let http = NeteaseMock::new(data.clone(), vec![guest_reg(), url_json]);
    let out = temp_out("priority");
    let engine = build(http);

    let mut opts = engine_options(&out);
    opts.level = Level::Lossless;
    // ⑥ 优先级列表：lossless 不可得 → 回退 higher。
    opts.quality_priority = vec![Level::Lossless, Level::Higher];
    let result = engine
        .download_track(&track(1), &opts, no_progress())
        .expect("priority fallback should succeed");

    assert_eq!(result.level, "higher", "fell back to higher");
    let written = std::fs::read(final_path(&out, 1)).unwrap();
    assert_eq!(written, data);
    std::fs::remove_dir_all(&out).ok();
}

#[test]
fn gd_source_downloads_without_official_api() {
    let data = payload();
    // GD 返回的 size 故意不与实际字节一致：GD 模式跳过严格大小校验。
    let gd = format!(
        r#"{{"url":"https://cdn.example/a.mp3","br":320,"size":{},"from":"music.gdstudio.xyz"}}"#,
        data.len() + 12_345
    );
    let mock = NeteaseMock::new(data.clone(), Vec::new()).with_gd(gd);
    let engine = build(mock.clone());
    let out = temp_out("gd");
    let mut opts = engine_options(&out);
    opts.level = Level::Exhigh;
    opts.resolve_source = ResolveSource::GdStudio;
    let result = engine.download_track(&track(77), &opts, no_progress()).unwrap();
    assert!(result.path.exists());
    assert_eq!(result.level, "exhigh");
    assert_eq!(result.bytes, data.len() as u64);
    assert_eq!(
        result.path.extension().and_then(|e| e.to_str()),
        Some("mp3")
    );
    let requests = mock.gd_requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].0.contains("types=url"));
    assert!(requests[0].0.contains("source=netease"));
    assert!(requests[0].0.contains("id=77"));
    assert!(requests[0].0.contains("br=320"));
    assert_eq!(
        requests[0].1.get("Referer").map(String::as_str),
        Some("https://music.gdstudio.xyz/")
    );
}

#[test]
fn quality_gate_rejects_lower_actual() {
    let data = payload();
    let md5 = md5_hex(&data);
    // 服务端只给 higher（低于请求的 lossless）。
    let url_json = serde_json::json!({
        "code": 200,
        "data": [{ "id": 1, "url": "https://cdn/x.mp3", "size": data.len(), "md5": md5, "code": 200, "level": "higher", "type": "mp3" }],
    })
    .to_string()
    .into_bytes();
    let http = NeteaseMock::new(data, vec![guest_reg(), url_json]);
    let out = temp_out("quality");
    let engine = build(http);

    let err = engine
        .download_track(&track(1), &engine_options(&out), no_progress())
        .expect_err("lower quality should be rejected");
    match err {
        TrackError::Failed { kind: FailKind::Quality, .. } => {}
        other => panic!("unexpected error: {other}"),
    }
    std::fs::remove_dir_all(&out).ok();
}