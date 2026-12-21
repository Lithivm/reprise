//! GD Studio 音乐台公共解析 API 客户端（网易云免登录取流）。
//!
//! 来源与署名：GD音乐台（<https://music.gdstudio.xyz>）公开 API
//! `https://music-api.gdstudio.xyz/api.php`，许可 **CC BY-NC 4.0**——仅供学习交流，
//! 禁止商用；第三方服务可能随时失效或被限流。行为参照 `HRuiCcc/RuiC-MusicDock`
//! （MIT）的公共镜像层：只做「歌曲 id → 公开音频直链」，不携带任何账号 Cookie。
//!
//! 仅取流走本模块；搜索/歌单/专辑/歌词/封面仍由官方匿名 eapi 提供。
//! 接口限流：10 秒内 ≤5 次、1 分钟内 ≤10 次（429 超额 / 503 繁忙）。
//! 客户端主动配合：串行滑动窗口双限流（严格遵守上述两个窗口）+ 请求最小间隔平滑，
//! 429/503 按 `Retry-After`（无则线性退避 2s/4s）重试最多 3 次；直链短缓存（默认 360s）。

use std::collections::{BTreeMap, VecDeque, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;

use reprise_net::http::HttpAll;

use crate::sources::netease::client::Error;
use crate::sources::netease::models::{Level, SongUrl};

/// GD Studio 音乐台公开 API 端点。
pub const GD_API: &str = "https://music-api.gdstudio.xyz/api.php";
/// 署名与许可声明（UI/文档引用；CC BY-NC 4.0 要求注明出处）。
pub const GD_ATTRIBUTION: &str =
    "GD音乐台 (music.gdstudio.xyz) public API · CC BY-NC 4.0 · 仅供学习交流，禁止商用";

/// GD API 要求的 `Referer`/`Origin`（站点自身页面）。
const GD_REFERER: &str = "https://music.gdstudio.xyz/";
const GD_ORIGIN: &str = "https://music.gdstudio.xyz";

/// 直链缓存 TTL（参照公开镜像实现：直链有有效期，缓存几分钟）。
const CACHE_TTL: Duration = Duration::from_secs(360);
/// 在窗口限流之上的最小请求间隔（平滑突发，留余量）。
const MIN_INTERVAL: Duration = Duration::from_millis(1200);
/// GD 公布的限流窗口：10 秒内 ≤5 次。
const SHORT_WINDOW: Duration = Duration::from_secs(10);
const SHORT_MAX: usize = 5;
/// GD 公布的限流窗口：1 分钟内 ≤10 次（最严格，平均 6 秒一次）。
const LONG_WINDOW: Duration = Duration::from_secs(60);
const LONG_MAX: usize = 10;
/// 429/503 退避基数（线性：2s、4s；响应带 Retry-After 时优先）与最多尝试次数。
const RETRY_DELAY: Duration = Duration::from_secs(2);
const MAX_ATTEMPTS: u32 = 3;

/// 音质档 → GD API 的 `br` 参数（128/192/320/740=16bit 无损/999=24bit 无损）。
pub fn gd_br(level: Level) -> u16 {
    match level {
        Level::Standard => 128,
        Level::Higher => 192,
        Level::Exhigh => 320,
        Level::Lossless => 740,
        Level::Hires | Level::Jyeffect | Level::Sky | Level::Jymaster => 999,
    }
}

/// 构造 GD 取流请求 URL。
pub fn gd_url(id: u64, level: Level) -> String {
    format!(
        "{GD_API}?types=url&source=netease&id={id}&br={}",
        gd_br(level)
    )
}

/// 从响应 URL/码率推断实际格式（`mp3`/`flac`/`m4a`…）。
fn kind_from_url(url: &str, br_kbps: u32) -> String {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    if let Some(ext) = path.rsplit('.').next() {
        let ext = ext.to_ascii_lowercase();
        if ["flac", "mp3", "m4a", "ogg", "wav", "aac"].contains(&ext.as_str()) {
            return ext;
        }
    }
    if br_kbps >= 740 {
        "flac".into()
    } else {
        "mp3".into()
    }
}

/// GD 实际返回的码率/格式 → 网易云音质档（用于落盘标签与音质门槛校验）。
pub fn level_from_gd(br_kbps: u32, kind: &str) -> Level {
    if kind.eq_ignore_ascii_case("flac")
        || kind.eq_ignore_ascii_case("wav")
        || kind.eq_ignore_ascii_case("ape")
        || kind.eq_ignore_ascii_case("aiff")
    {
        if br_kbps >= 900 {
            Level::Hires
        } else {
            Level::Lossless
        }
    } else if br_kbps >= 320 {
        Level::Exhigh
    } else if br_kbps >= 192 {
        Level::Higher
    } else {
        Level::Standard
    }
}

/// 把 GD `types=url` 的 JSON 响应解析为 [`SongUrl`]；`url` 为空/非 HTTP 时返回 `None`。
pub fn parse_response(id: u64, body: &Value) -> Option<SongUrl> {
    let url = body
        .get("url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|u| u.starts_with("http://") || u.starts_with("https://"))?
        .to_owned();
    let br_kbps = body
        .get("br")
        .and_then(|v| v.as_u64().or_else(|| v.as_f64().map(|f| f as u64)))
        .unwrap_or(0) as u32;
    // 实测 GD 的 `size` 是字节数（文档写的 KB 与实测不符：320k MP3 约 8.5MB）。
    let size = body
        .get("size")
        .and_then(|v| v.as_u64().or_else(|| v.as_f64().map(|f| f as u64)))
        .unwrap_or(0);
    let kind = kind_from_url(&url, br_kbps);
    let level = level_from_gd(br_kbps, &kind);
    Some(SongUrl {
        id,
        url: Some(url),
        code: 200,
        br: br_kbps.saturating_mul(1000),
        size,
        md5: None,
        kind: Some(kind),
        level: Some(level.as_str().to_owned()),
        fee: 0,
        // 无法从响应判断试听片段；下载后按文件大小/可播放性由调用方校验。
        is_trial: false,
    })
}

#[derive(Debug, Clone, Copy)]
struct Window {
    span: Duration,
    max: usize,
}

/// 滑动窗口限流器状态。
struct Gate {
    recent: VecDeque<Instant>,
    last: Option<Instant>,
    min_interval: Duration,
    short: Window,
    long: Window,
}

impl Gate {
    fn new(min_interval: Duration, short: Window, long: Window) -> Self {
        Self {
            recent: VecDeque::new(),
            last: None,
            min_interval,
            short,
            long,
        }
    }
}

/// 读取 429/503 响应里的 `Retry-After`（秒数形式）。
fn parse_retry_after(headers: &[(String, String)]) -> Option<Duration> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("retry-after"))
        .and_then(|(_, v)| v.trim().parse::<u64>().ok())
        .map(Duration::from_secs)
}

/// GD Studio 公共解析客户端（可克隆共享；内部节流 + 短缓存）。
#[derive(Clone)]
pub struct GdStudioClient {
    http: Arc<dyn HttpAll>,
    gate: Arc<Mutex<Gate>>,
    cache: Arc<Mutex<HashMap<(u64, u16), (Instant, SongUrl)>>>,
    retry_delay: Duration,
    cache_ttl: Duration,
}

impl GdStudioClient {
    pub fn new(http: Arc<dyn HttpAll>) -> Self {
        Self::with_timing(http, MIN_INTERVAL, RETRY_DELAY, CACHE_TTL)
    }

    /// 测试/调优用：覆盖节流与缓存参数。
    fn with_timing(
        http: Arc<dyn HttpAll>,
        min_interval: Duration,
        retry_delay: Duration,
        cache_ttl: Duration,
    ) -> Self {
        Self {
            http,
            gate: Arc::new(Mutex::new(Gate::new(
                min_interval,
                Window {
                    span: SHORT_WINDOW,
                    max: SHORT_MAX,
                },
                Window {
                    span: LONG_WINDOW,
                    max: LONG_MAX,
                },
            ))),
            cache: Arc::new(Mutex::new(HashMap::new())),
            retry_delay,
            cache_ttl,
        }
    }

    fn cached(&self, id: u64, br: u16) -> Option<SongUrl> {
        let cache = self.cache.lock().expect("gd cache lock");
        cache
            .get(&(id, br))
            .filter(|(at, _)| at.elapsed() < self.cache_ttl)
            .map(|(_, song)| song.clone())
    }

    /// 串行化请求：满足两个滑动窗口（10s≤5、60s≤10）与最小间隔后才放行。
    fn wait_gate(&self) {
        let mut gate = self.gate.lock().expect("gd gate lock");
        loop {
            let now = Instant::now();
            let long_span = gate.long.span;
            gate.recent.retain(|t| now.duration_since(*t) < long_span);
            if let Some(last) = gate.last {
                let elapsed = now.duration_since(last);
                if elapsed < gate.min_interval {
                    let wait = gate.min_interval - elapsed;
                    drop(gate);
                    std::thread::sleep(wait);
                    gate = self.gate.lock().expect("gd gate lock");
                    continue;
                }
            }
            let short_span = gate.short.span;
            let short_count = gate
                .recent
                .iter()
                .filter(|t| now.duration_since(**t) < short_span)
                .count();
            let mut wait: Option<Duration> = None;
            if short_count >= gate.short.max {
                if let Some(oldest) = gate
                    .recent
                    .iter()
                    .find(|t| now.duration_since(**t) < short_span)
                {
                    wait = Some(short_span.saturating_sub(now.duration_since(*oldest)));
                }
            }
            if gate.recent.len() >= gate.long.max {
                if let Some(oldest) = gate.recent.front() {
                    let w = long_span.saturating_sub(now.duration_since(*oldest));
                    wait = Some(wait.map_or(w, |cur| cur.max(w)));
                }
            }
            if let Some(wait) = wait {
                drop(gate);
                std::thread::sleep(wait.max(Duration::from_millis(5)));
                gate = self.gate.lock().expect("gd gate lock");
                continue;
            }
            gate.recent.push_back(now);
            gate.last = Some(now);
            return;
        }
    }

    /// 解析 `id` 的下载直链。GD 没有可用源时返回 `Ok(None)`。
    pub fn resolve(&self, id: u64, level: Level) -> Result<Option<SongUrl>, Error> {
        let br_param = gd_br(level);
        if let Some(hit) = self.cached(id, br_param) {
            return Ok(Some(hit));
        }
        let url = gd_url(id, level);
        let mut headers: BTreeMap<String, String> = BTreeMap::new();
        headers.insert("Referer".into(), GD_REFERER.into());
        headers.insert("Origin".into(), GD_ORIGIN.into());
        headers.insert("Accept".into(), "application/json, text/plain, */*".into());

        let mut attempt = 0u32;
        loop {
            attempt += 1;
            self.wait_gate();
            let response = self
                .http
                .get(&url, &headers, None)
                .map_err(|e| Error::Http(e.to_string()))?;
            match response.status {
                200 => {
                    let body: Value = serde_json::from_slice(&response.body)
                        .map_err(|e| Error::Decode(format!("GD Studio API: {e}")))?;
                    let song = parse_response(id, &body);
                    if let Some(song) = &song {
                        let mut cache = self.cache.lock().expect("gd cache lock");
                        cache.insert((id, br_param), (Instant::now(), song.clone()));
                    }
                    return Ok(song);
                }
                status @ (429 | 503) if attempt < MAX_ATTEMPTS => {
                    let wait = parse_retry_after(&response.headers)
                        .unwrap_or_else(|| self.retry_delay * attempt);
                    reprise_net::log::get_logger("netease").debug(&format!(
                        "GD Studio API throttled/busy (HTTP {status}); wait {} ms, retry {attempt}",
                        wait.as_millis()
                    ));
                    if !wait.is_zero() {
                        std::thread::sleep(wait);
                    }
                }
                status => {
                    return Err(Error::Api {
                        code: i64::from(status),
                        message: format!("GD Studio API HTTP {status}"),
                    })
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use reprise_net::http::{HttpError, HttpGet, HttpPost, HttpStream, HttpResponse};

    struct Mock {
        statuses: Mutex<Vec<u16>>,
        body: Mutex<String>,
        urls: Mutex<Vec<String>>,
        headers: Mutex<Vec<BTreeMap<String, String>>>,
        calls: AtomicUsize,
    }

    impl Mock {
        fn new(body: &str) -> Arc<Self> {
            Arc::new(Self {
                statuses: Mutex::new(Vec::new()),
                body: Mutex::new(body.to_owned()),
                urls: Mutex::new(Vec::new()),
                headers: Mutex::new(Vec::new()),
                calls: AtomicUsize::new(0),
            })
        }
        fn with_statuses(self: &Arc<Self>, statuses: &[u16]) -> Arc<Self> {
            *self.statuses.lock().unwrap() = statuses.to_vec();
            self.clone()
        }
    }

    impl HttpGet for Mock {
        fn get(
            &self,
            url: &str,
            headers: &BTreeMap<String, String>,
            range: Option<(u64, u64)>,
        ) -> Result<HttpResponse, HttpError> {
            assert!(range.is_none(), "GD API only uses plain GET");
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.urls.lock().unwrap().push(url.to_owned());
            self.headers.lock().unwrap().push(headers.clone());
            let status = {
                let mut s = self.statuses.lock().unwrap();
                if s.is_empty() { 200 } else { s.remove(0) }
            };
            Ok(HttpResponse {
                status,
                body: if status == 200 {
                    self.body.lock().unwrap().as_bytes().to_vec()
                } else {
                    Vec::new()
                },
                headers: Vec::new(),
            })
        }
    }
    impl HttpPost for Mock {
        fn post(
            &self,
            _url: &str,
            _headers: &BTreeMap<String, String>,
            _body: &[u8],
        ) -> Result<HttpResponse, HttpError> {
            unreachable!("GD API only uses GET")
        }
    }
    impl HttpStream for Mock {
        fn stream_from(
            &self,
            _url: &str,
            _headers: &BTreeMap<String, String>,
            _start: u64,
            _writer: &mut dyn std::io::Write,
        ) -> Result<u64, HttpError> {
            unreachable!("GD API only uses GET")
        }
    }

    fn client(mock: Arc<Mock>) -> GdStudioClient {
        GdStudioClient::with_timing(mock, Duration::ZERO, Duration::ZERO, CACHE_TTL)
    }

    #[test]
    fn level_to_br_and_back() {
        assert_eq!(gd_br(Level::Standard), 128);
        assert_eq!(gd_br(Level::Higher), 192);
        assert_eq!(gd_br(Level::Exhigh), 320);
        assert_eq!(gd_br(Level::Lossless), 740);
        assert_eq!(gd_br(Level::Hires), 999);
        assert_eq!(gd_br(Level::Jymaster), 999);
        assert_eq!(level_from_gd(320, "mp3"), Level::Exhigh);
        assert_eq!(level_from_gd(128, "mp3"), Level::Standard);
        assert_eq!(level_from_gd(740, "flac"), Level::Lossless);
        assert_eq!(level_from_gd(999, "flac"), Level::Hires);
    }

    #[test]
    fn parses_url_response() {
        let body = serde_json::json!({
            "url": "https://m801.music.126.net/x/song.flac",
            "br": 999,
            "size": 31457280,
            "from": "music.gdstudio.xyz",
        });
        let song = parse_response(42, &body).unwrap();
        assert_eq!(song.id, 42);
        assert_eq!(song.url.as_deref(), Some("https://m801.music.126.net/x/song.flac"));
        assert_eq!(song.kind.as_deref(), Some("flac"));
        assert_eq!(song.level.as_deref(), Some("hires"));
        assert_eq!(song.br, 999_000);
        assert_eq!(song.size, 31_457_280);
        assert!(song.is_usable());

        // 降级返回：请求 999 实际给 320 mp3。
        let body = serde_json::json!({
            "url": "https://m801.music.126.net/x/song.mp3",
            "br": 320,
            "size": 8550444,
        });
        let song = parse_response(7, &body).unwrap();
        assert_eq!(song.kind.as_deref(), Some("mp3"));
        assert_eq!(song.level.as_deref(), Some("exhigh"));
    }

    #[test]
    fn empty_url_is_no_source() {
        assert!(parse_response(1, &serde_json::json!({"url": "", "br": 0, "size": 0})).is_none());
        assert!(parse_response(1, &serde_json::json!({"br": 320})).is_none());
        assert!(parse_response(1, &serde_json::json!({"url": "not-a-url"})).is_none());
    }

    #[test]
    fn resolve_sends_referer_and_caches() {
        let mock = Mock::new(r#"{"url":"https://cdn.example/a.flac","br":740,"size":1000}"#);
        let c = client(mock.clone());
        let song = c.resolve(99, Level::Lossless).unwrap().unwrap();
        assert_eq!(song.id, 99);
        assert_eq!(song.level.as_deref(), Some("lossless"));
        // 命中缓存：同一 id+档位不再发请求。
        let again = c.resolve(99, Level::Lossless).unwrap().unwrap();
        assert_eq!(again.url, song.url);
        assert_eq!(mock.calls.load(Ordering::SeqCst), 1);
        let urls = mock.urls.lock().unwrap();
        assert!(urls[0].contains("types=url"));
        assert!(urls[0].contains("source=netease"));
        assert!(urls[0].contains("id=99"));
        assert!(urls[0].contains("br=740"));
        let headers = mock.headers.lock().unwrap();
        assert_eq!(headers[0].get("Referer").map(String::as_str), Some(GD_REFERER));
        assert_eq!(headers[0].get("Origin").map(String::as_str), Some(GD_ORIGIN));
    }

    #[test]
    fn retries_on_throttle() {
        let mock = Mock::new(r#"{"url":"https://cdn.example/a.mp3","br":320,"size":500}"#)
            .with_statuses(&[429, 503, 200]);
        let c = client(mock.clone());
        let song = c.resolve(5, Level::Exhigh).unwrap().unwrap();
        assert_eq!(song.level.as_deref(), Some("exhigh"));
        assert_eq!(mock.calls.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn window_limit_spaces_bursts() {
        let mock = Mock::new(r#"{"url":"https://cdn.example/a.mp3","br":320,"size":500}"#);
        let c = client(mock.clone());
        {
            let mut gate = c.gate.lock().unwrap();
            gate.min_interval = Duration::ZERO;
            gate.short = Window {
                span: Duration::from_millis(80),
                max: 2,
            };
            gate.long = Window {
                span: Duration::from_secs(5),
                max: 100,
            };
        }
        let started = Instant::now();
        for id in 1..=3 {
            c.resolve(id, Level::Exhigh).unwrap().unwrap();
        }
        assert_eq!(mock.calls.load(Ordering::SeqCst), 3);
        // 第 3 次触发短窗口（80ms 内最多 2 次）：应等待剩余窗口而非直接发出。
        assert!(
            started.elapsed() >= Duration::from_millis(70),
            "elapsed {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn parses_retry_after() {
        let headers = vec![("Retry-After".to_owned(), " 3 ".to_owned())];
        assert_eq!(parse_retry_after(&headers), Some(Duration::from_secs(3)));
        let bad = vec![("Retry-After".to_owned(), "soon".to_owned())];
        assert_eq!(parse_retry_after(&bad), None);
        assert_eq!(parse_retry_after(&[]), None);
    }

    #[test]
    fn throttle_exhausted_is_error() {
        let mock = Mock::new("{}").with_statuses(&[429, 429, 429]);
        let c = client(mock.clone());
        let err = c.resolve(5, Level::Exhigh).unwrap_err();
        assert!(matches!(err, Error::Api { code: 429, .. }));
        assert_eq!(mock.calls.load(Ordering::SeqCst), 3);
    }
}
