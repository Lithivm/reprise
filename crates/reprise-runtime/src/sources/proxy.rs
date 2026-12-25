//! 统一免登录代理取流（Qobuz / Tidal / Deezer）。
//!
//! 来源与署名：GD音乐台（<https://music.gdstudio.xyz>）公开 API
//! `https://music-api.gdstudio.xyz/api.php`，许可 **CC BY-NC 4.0**——仅供学习交流，
//! 禁止商用；第三方服务可能随时失效或被限流。行为参照 `netease/gd.rs`：
//! 只做「平台 + 曲目 id → 公开音频直链」，不携带任何账号 Cookie，拿到的是明文音频，
//! **无需解码**；搜索/专辑/歌词等目录数据仍由各源自身提供。
//!
//! 与网易云的差异：id 为平台曲目 id 的字符串（Qobuz / Tidal / Deezer 均为数字），
//! 音质参数透传为 `br`；`api_base` 可替换为同形态的镜像/自托管代理。
//! 接口限流沿用 GD 公布的规则：10 秒 ≤5 次、1 分钟 ≤10 次；客户端主动配合双窗口
//! 串行限流 + 最小间隔平滑，429/503 按 `Retry-After`（无则线性退避 2s/4s）重试
//! 最多 3 次；直链短缓存（默认 360s）。

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;

use reprise_net::http::HttpAll;

const DEFAULT_API: &str = "https://music-api.gdstudio.xyz/api.php";
const REFERER: &str = "https://music.gdstudio.xyz/";
const ORIGIN: &str = "https://music.gdstudio.xyz";

const CACHE_TTL: Duration = Duration::from_secs(360);
const MIN_INTERVAL: Duration = Duration::from_millis(1200);
const SHORT_WINDOW: Duration = Duration::from_secs(10);
const SHORT_MAX: usize = 5;
const LONG_WINDOW: Duration = Duration::from_secs(60);
const LONG_MAX: usize = 10;
const RETRY_DELAY: Duration = Duration::from_secs(2);
const MAX_ATTEMPTS: u32 = 3;

/// 免登录代理覆盖的平台。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProxyPlatform {
    Qobuz,
    Tidal,
    Deezer,
}

impl ProxyPlatform {
    /// GD API `source` 参数值。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Qobuz => "qobuz",
            Self::Tidal => "tidal",
            Self::Deezer => "deezer",
        }
    }
}

/// 代理客户端可调参数（测试用；生产取默认值）。
#[derive(Debug, Clone)]
pub struct ProxyOptions {
    pub api: String,
    pub min_interval: Duration,
    pub cache_ttl: Duration,
    pub retry_delay: Duration,
}

impl Default for ProxyOptions {
    fn default() -> Self {
        Self {
            api: DEFAULT_API.into(),
            min_interval: MIN_INTERVAL,
            cache_ttl: CACHE_TTL,
            retry_delay: RETRY_DELAY,
        }
    }
}

/// 滑动窗口限流状态。
struct Gate {
    recent: VecDeque<Instant>,
    last: Option<Instant>,
    min_interval: Duration,
    short: Window,
    long: Window,
}

struct Window {
    span: Duration,
    max: usize,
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

    fn wait(&mut self) {
        loop {
            let now = Instant::now();
            self.recent
                .retain(|t| now.duration_since(*t) < self.long.span);
            if let Some(last) = self.last {
                let elapsed = now.duration_since(last);
                if elapsed < self.min_interval {
                    std::thread::sleep(self.min_interval - elapsed);
                    continue;
                }
            }
            let short_count = self
                .recent
                .iter()
                .filter(|t| now.duration_since(**t) < self.short.span)
                .count();
            let mut wait: Option<Duration> = None;
            if short_count >= self.short.max {
                if let Some(oldest) = self
                    .recent
                    .iter()
                    .find(|t| now.duration_since(**t) < self.short.span)
                {
                    wait = Some(self.short.span.saturating_sub(now.duration_since(*oldest)));
                }
            }
            if self.recent.len() >= self.long.max {
                if let Some(oldest) = self.recent.front() {
                    let w = self.long.span.saturating_sub(now.duration_since(*oldest));
                    wait = Some(wait.map_or(w, |cur| cur.max(w)));
                }
            }
            if let Some(wait) = wait {
                std::thread::sleep(wait.max(Duration::from_millis(5)));
                continue;
            }
            self.recent.push_back(now);
            self.last = Some(now);
            return;
        }
    }
}

/// 拼出代理取流 URL（`br` 透传音质参数）。
pub fn resolve_url(api: &str, platform: ProxyPlatform, id: &str, quality: &str) -> String {
    format!(
        "{api}?types=url&source={}&id={id}&br={quality}",
        platform.as_str()
    )
}

/// 从代理 JSON 响应中取公开音频直链；空值或非 HTTP(S) 视为无可用源。
pub fn parse_response(body: &Value) -> Option<String> {
    let url = body.get("url")?.as_str()?.trim();
    if url.starts_with("https://") || url.starts_with("http://") {
        Some(url.to_owned())
    } else {
        None
    }
}

fn retry_after(headers: &[(String, String)]) -> Option<Duration> {
    headers.iter().find_map(|(k, v)| {
        if k.eq_ignore_ascii_case("retry-after") {
            v.trim().parse::<u64>().ok().map(Duration::from_secs)
        } else {
            None
        }
    })
}

/// 统一免登录代理取流客户端。
#[derive(Clone)]
pub struct ProxyClient {
    http: Arc<dyn HttpAll>,
    gate: Arc<Mutex<Gate>>,
    cache: Arc<Mutex<HashMap<(ProxyPlatform, String, String), (Instant, String)>>>,
    options: ProxyOptions,
}

impl ProxyClient {
    pub fn new(http: Arc<dyn HttpAll>) -> Self {
        Self::with_options(http, ProxyOptions::default())
    }

    pub fn with_options(http: Arc<dyn HttpAll>, options: ProxyOptions) -> Self {
        Self {
            http,
            gate: Arc::new(Mutex::new(Gate::new(
                options.min_interval,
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
            options,
        }
    }

    /// 解析指定平台曲目的明文直链；代理无可用源时返回 `Ok(None)`。
    pub fn resolve(
        &self,
        platform: ProxyPlatform,
        id: &str,
        quality: &str,
    ) -> Result<Option<String>, String> {
        let key = (platform, id.to_owned(), quality.to_owned());
        if let Some(hit) = self
            .cache
            .lock()
            .expect("proxy cache lock")
            .get(&key)
            .filter(|(at, _)| at.elapsed() < self.options.cache_ttl)
            .map(|(_, url)| url.clone())
        {
            return Ok(Some(hit));
        }
        let url = resolve_url(&self.options.api, platform, id, quality);
        let mut headers = BTreeMap::new();
        headers.insert("Referer".into(), REFERER.into());
        headers.insert("Origin".into(), ORIGIN.into());
        headers.insert("Accept".into(), "application/json, text/plain, */*".into());

        let mut attempt = 0u32;
        loop {
            attempt += 1;
            self.gate.lock().expect("proxy gate lock").wait();
            let response = self
                .http
                .get(&url, &headers, None)
                .map_err(|e| format!("proxy API: {e}"))?;
            match response.status {
                200 => {
                    let body: Value = serde_json::from_slice(&response.body)
                        .map_err(|e| format!("proxy API JSON: {e}"))?;
                    let song = parse_response(&body);
                    if let Some(song) = &song {
                        self.cache
                            .lock()
                            .expect("proxy cache lock")
                            .insert(key, (Instant::now(), song.clone()));
                    }
                    return Ok(song);
                }
                _status @ (429 | 503) if attempt < MAX_ATTEMPTS => {
                    let wait = retry_after(&response.headers)
                        .unwrap_or_else(|| self.options.retry_delay * attempt);
                    if !wait.is_zero() {
                        std::thread::sleep(wait);
                    }
                }
                status => return Err(format!("proxy API HTTP {status}")),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reprise_net::http::{HttpGet, HttpPost, HttpStream, HttpError, HttpResponse};
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Default)]
    struct Mock {
        calls: AtomicUsize,
        bodies: Mutex<VecDeque<(u16, String, Vec<(String, String)>)>>,
        urls: Mutex<Vec<String>>,
        headers: Mutex<Vec<BTreeMap<String, String>>>,
    }

    impl Mock {
        fn push(&self, status: u16, body: &str, headers: Vec<(String, String)>) -> &Self {
            self.bodies
                .lock()
                .unwrap()
                .push_back((status, body.into(), headers));
            self
        }
    }

    impl HttpGet for Mock {
        fn get(
            &self,
            url: &str,
            headers: &BTreeMap<String, String>,
            _range: Option<(u64, u64)>,
        ) -> Result<HttpResponse, HttpError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.urls.lock().unwrap().push(url.into());
            self.headers.lock().unwrap().push(headers.clone());
            let (status, body, resp_headers) = self
                .bodies
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or((404, "not found".into(), vec![]));
            Ok(HttpResponse {
                status,
                body: body.into_bytes(),
                headers: resp_headers,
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
            unreachable!("proxy API only uses GET")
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
            unreachable!("proxy API only uses GET")
        }
    }

    fn fast_options() -> ProxyOptions {
        ProxyOptions {
            min_interval: Duration::ZERO,
            cache_ttl: CACHE_TTL,
            retry_delay: Duration::ZERO,
            ..ProxyOptions::default()
        }
    }

    #[test]
    fn platform_source_params() {
        assert_eq!(ProxyPlatform::Qobuz.as_str(), "qobuz");
        assert_eq!(ProxyPlatform::Tidal.as_str(), "tidal");
        assert_eq!(ProxyPlatform::Deezer.as_str(), "deezer");
        assert_eq!(
            resolve_url(DEFAULT_API, ProxyPlatform::Qobuz, "12345", "27"),
            "https://music-api.gdstudio.xyz/api.php?types=url&source=qobuz&id=12345&br=27"
        );
    }

    #[test]
    fn parses_valid_url_only() {
        assert_eq!(
            parse_response(&serde_json::json!({"url": "https://cdn.example/a.flac"})),
            Some("https://cdn.example/a.flac".into())
        );
        assert_eq!(parse_response(&serde_json::json!({"url": ""})), None);
        assert_eq!(parse_response(&serde_json::json!({"url": null})), None);
        assert_eq!(parse_response(&serde_json::json!({"url": "ftp://x"})), None);
        assert_eq!(parse_response(&serde_json::json!({})), None);
    }

    #[test]
    fn resolve_sends_source_and_referer_and_caches() {
        let mock = Arc::new(Mock::default());
        mock.push(
            200,
            r#"{"url":"https://cdn.example/tidal.flac"}"#,
            vec![],
        );
        let client = ProxyClient::with_options(mock.clone(), fast_options());
        let first = client
            .resolve(ProxyPlatform::Tidal, "987", "999")
            .unwrap()
            .unwrap();
        assert_eq!(first, "https://cdn.example/tidal.flac");
        assert_eq!(
            client
                .resolve(ProxyPlatform::Tidal, "987", "999")
                .unwrap()
                .as_deref(),
            Some("https://cdn.example/tidal.flac")
        );
        assert_eq!(mock.calls.load(Ordering::SeqCst), 1);
        assert_eq!(mock.urls.lock().unwrap()[0].contains("source=tidal"), true);
        assert_eq!(
            mock.headers.lock().unwrap()[0].get("Referer").map(String::as_str),
            Some(REFERER)
        );
    }

    #[test]
    fn empty_response_is_no_source() {
        let mock = Arc::new(Mock::default());
        mock.push(200, r#"{"url":""}"#, vec![]);
        let client = ProxyClient::with_options(mock.clone(), fast_options());
        assert_eq!(
            client.resolve(ProxyPlatform::Deezer, "42", "999").unwrap(),
            None
        );
        assert_eq!(mock.calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn retries_on_throttle() {
        let mock = Arc::new(Mock::default());
        mock.push(429, "rate limited", vec![("Retry-After".into(), "0".into())]);
        mock.push(
            200,
            r#"{"url":"https://cdn.example/qobuz.flac"}"#,
            vec![],
        );
        let client = ProxyClient::with_options(mock.clone(), fast_options());
        assert_eq!(
            client.resolve(ProxyPlatform::Qobuz, "555", "27").unwrap(),
            Some("https://cdn.example/qobuz.flac".into())
        );
        assert_eq!(mock.calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn throttle_exhausted_is_error() {
        let mock = Arc::new(Mock::default());
        for _ in 0..3 {
            mock.push(503, "busy", vec![]);
        }
        let client = ProxyClient::with_options(mock.clone(), fast_options());
        assert_eq!(
            client.resolve(ProxyPlatform::Qobuz, "1", "6").unwrap_err(),
            "proxy API HTTP 503"
        );
        assert_eq!(mock.calls.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn invalid_json_is_error() {
        let mock = Arc::new(Mock::default());
        mock.push(200, "<html>challenge</html>", vec![]);
        let client = ProxyClient::with_options(mock.clone(), fast_options());
        assert!(client
            .resolve(ProxyPlatform::Qobuz, "1", "6")
            .unwrap_err()
            .starts_with("proxy API JSON"));
    }
}
