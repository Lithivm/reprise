use std::collections::BTreeMap;
use std::io::Write;
use std::time::Duration;

use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
use ureq::{Agent, Proxy};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub body: Vec<u8>,
    pub headers: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpError {
    pub message: String,
}

impl HttpError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl std::fmt::Display for HttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for HttpError {}

pub trait HttpGet: Send + Sync {
    /// GET `url`. `range` is `(start, length)` and becomes a `Range` header.
    fn get(
        &self,
        url: &str,
        headers: &BTreeMap<String, String>,
        range: Option<(u64, u64)>,
    ) -> std::result::Result<HttpResponse, HttpError>;
}

pub trait HttpPost: Send + Sync {
    /// POST `body` to `url` with `headers`.
    fn post(
        &self,
        url: &str,
        headers: &BTreeMap<String, String>,
        body: &[u8],
    ) -> std::result::Result<HttpResponse, HttpError>;
}

/// Streaming GET with an open-ended `Range` header (resume support).
///
/// Ports hiro's `HttpClient.stream_bytes`: when `start > 0` the server must
/// honour the range (a plain `200` response is an error); `416` writes nothing
/// and succeeds with zero bytes.
pub trait HttpStream: Send + Sync {
    /// GET `url` from byte `start` onward, streaming the body into `writer`.
    /// Returns the number of bytes written.
    fn stream_from(
        &self,
        url: &str,
        headers: &BTreeMap<String, String>,
        start: u64,
        writer: &mut dyn Write,
    ) -> std::result::Result<u64, HttpError>;

    /// 同 [`HttpStream::stream_from`]，但逐块回调 `(已下载绝对字节, 预期总字节)`。
    /// 默认实现无法获知总长/块进度，只在完成后回调一次。
    fn stream_from_with_progress(
        &self,
        url: &str,
        headers: &BTreeMap<String, String>,
        start: u64,
        writer: &mut dyn Write,
        progress: &mut dyn FnMut(u64, Option<u64>),
    ) -> std::result::Result<u64, HttpError> {
        let written = self.stream_from(url, headers, start, writer)?;
        progress(start + written, None);
        Ok(written)
    }
}

/// Convenience super-trait bundling GET/POST/stream so a client can be held as
/// a single `Arc<dyn HttpAll>` (e.g. by the run context's traced wrapper).
pub trait HttpAll: HttpGet + HttpPost + HttpStream {}

impl<T: HttpGet + HttpPost + HttpStream + ?Sized> HttpAll for T {}

impl<T: HttpGet + ?Sized> HttpGet for &T {
    fn get(
        &self,
        url: &str,
        headers: &BTreeMap<String, String>,
        range: Option<(u64, u64)>,
    ) -> std::result::Result<HttpResponse, HttpError> {
        T::get(&**self, url, headers, range)
    }
}

impl<T: HttpPost + ?Sized> HttpPost for &T {
    fn post(
        &self,
        url: &str,
        headers: &BTreeMap<String, String>,
        body: &[u8],
    ) -> std::result::Result<HttpResponse, HttpError> {
        T::post(&**self, url, headers, body)
    }
}

impl<T: HttpGet + ?Sized> HttpGet for std::sync::Arc<T> {
    fn get(
        &self,
        url: &str,
        headers: &BTreeMap<String, String>,
        range: Option<(u64, u64)>,
    ) -> std::result::Result<HttpResponse, HttpError> {
        T::get(&**self, url, headers, range)
    }
}

impl<T: HttpPost + ?Sized> HttpPost for std::sync::Arc<T> {
    fn post(
        &self,
        url: &str,
        headers: &BTreeMap<String, String>,
        body: &[u8],
    ) -> std::result::Result<HttpResponse, HttpError> {
        T::post(&**self, url, headers, body)
    }
}

impl<T: HttpStream + ?Sized> HttpStream for std::sync::Arc<T> {
    fn stream_from(
        &self,
        url: &str,
        headers: &BTreeMap<String, String>,
        start: u64,
        writer: &mut dyn Write,
    ) -> std::result::Result<u64, HttpError> {
        T::stream_from(&**self, url, headers, start, writer)
    }

    fn stream_from_with_progress(
        &self,
        url: &str,
        headers: &BTreeMap<String, String>,
        start: u64,
        writer: &mut dyn Write,
        progress: &mut dyn FnMut(u64, Option<u64>),
    ) -> std::result::Result<u64, HttpError> {
        T::stream_from_with_progress(&**self, url, headers, start, writer, progress)
    }
}

fn response_headers(response: &ureq::http::Response<ureq::Body>) -> Vec<(String, String)> {
    response
        .headers()
        .iter()
        .filter_map(|(name, value)| {
            value
                .to_str()
                .ok()
                .map(|value| (name.as_str().to_owned(), value.to_owned()))
        })
        .collect()
}

pub struct UreqClient {
    agent: Agent,
    no_redirect_agent: Agent,
}

fn build_agent(proxy: Option<Proxy>, max_redirects: u32) -> Agent {
    let tls = TlsConfig::builder()
        .provider(TlsProvider::NativeTls)
        .root_certs(RootCerts::PlatformVerifier)
        .build();
    let config = Agent::config_builder()
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(30)))
        .timeout_recv_response(Some(Duration::from_secs(60)))
        .timeout_per_read(Some(Duration::from_secs(60)))
        .max_redirects(max_redirects)
        .proxy(proxy)
        .tls_config(tls)
        .build();
    config.into()
}

impl UreqClient {
    /// Native TLS (schannel on Windows, system roots) plus environment proxies.
    pub fn new() -> Self {
        Self::with_proxy(Proxy::try_from_env())
    }

    /// Native TLS without any proxy.
    pub fn direct() -> Self {
        Self::with_proxy(None)
    }

    /// Native TLS with an explicit proxy.
    pub fn with_proxy(proxy: Option<Proxy>) -> Self {
        // ureq 3.x 默认 `RootCerts::WebPki`（Mozilla 内置根）。部分站点（如网易云
        // interface.music.163.com 的 DigiCert 交叉签名链）在该配置下经 native-tls
        // 校验会报 “unable to find any user-specified roots in the final cert chain”。
        // 显式改用平台根证书库（Windows schannel / macOS Security.framework），
        // 与浏览器/系统信任一致。
        let agent = build_agent(proxy.clone(), 10);
        let no_redirect_agent = build_agent(proxy, 0);
        Self {
            agent,
            no_redirect_agent,
        }
    }

    /// GET 但不跟随重定向（用于 GitHub `releases/latest` 的 302 取 tag）。
    pub fn get_no_redirect(
        &self,
        url: &str,
        headers: &BTreeMap<String, String>,
    ) -> std::result::Result<HttpResponse, HttpError> {
        let mut request = self.no_redirect_agent.get(url);
        for (name, value) in headers {
            request = request.header(name.as_str(), value.as_str());
        }
        let mut response = request
            .call()
            .map_err(|e| HttpError::new(e.to_string()))?;
        let status = response.status().as_u16();
        let headers = response_headers(&response);
        let mut reader = response.body_mut().as_reader();
        let mut body = Vec::new();
        std::io::Read::read_to_end(&mut reader, &mut body)
            .map_err(|e| HttpError::new(e.to_string()))?;
        Ok(HttpResponse {
            status,
            body,
            headers,
        })
    }

    /// Native TLS with an explicit proxy URL (hiro `--proxy` semantics).
    pub fn with_proxy_url(proxy_url: &str) -> crate::error::Result<Self> {
        let proxy = Proxy::new(proxy_url).map_err(|error| {
            crate::error::Error::new(format!("invalid proxy URL {proxy_url:?}: {error}"))
        })?;
        Ok(Self::with_proxy(Some(proxy)))
    }
}

impl Default for UreqClient {
    fn default() -> Self {
        Self::new()
    }
}

impl HttpPost for UreqClient {
    fn post(
        &self,
        url: &str,
        headers: &BTreeMap<String, String>,
        body: &[u8],
    ) -> std::result::Result<HttpResponse, HttpError> {
        let mut request = self.agent.post(url);
        for (name, value) in headers {
            request = request.header(name.as_str(), value.as_str());
        }
        let mut response = request
            .send(body)
            .map_err(|e| HttpError::new(e.to_string()))?;
        let status = response.status().as_u16();
        let headers = response_headers(&response);
        let mut reader = response.body_mut().as_reader();
        let mut response_body = Vec::new();
        std::io::Read::read_to_end(&mut reader, &mut response_body)
            .map_err(|e| HttpError::new(e.to_string()))?;
        Ok(HttpResponse {
            status,
            body: response_body,
            headers,
        })
    }
}

impl HttpStream for UreqClient {
    fn stream_from(
        &self,
        url: &str,
        headers: &BTreeMap<String, String>,
        start: u64,
        writer: &mut dyn Write,
    ) -> std::result::Result<u64, HttpError> {
        self.stream_from_with_progress(url, headers, start, writer, &mut |_, _| {})
    }

    fn stream_from_with_progress(
        &self,
        url: &str,
        headers: &BTreeMap<String, String>,
        start: u64,
        writer: &mut dyn Write,
        progress: &mut dyn FnMut(u64, Option<u64>),
    ) -> std::result::Result<u64, HttpError> {
        let mut request = self.agent.get(url);
        let mut has_accept_encoding = false;
        for (name, value) in headers {
            if name.eq_ignore_ascii_case("accept-encoding") {
                has_accept_encoding = true;
            }
            request = request.header(name.as_str(), value.as_str());
        }
        if !has_accept_encoding {
            request = request.header("Accept-Encoding", "identity");
        }
        if start > 0 {
            request = request.header("Range", format!("bytes={start}-").as_str());
        }
        let mut response = request.call().map_err(|e| HttpError::new(e.to_string()))?;
        let status = response.status().as_u16();
        if start > 0 && status == 200 {
            return Err(HttpError::new(format!(
                "server ignored Range request: HTTP 200 for ranged resume, url={url}"
            )));
        }
        if status == 416 {
            return Ok(0);
        }
        if status != 200 && status != 206 {
            return Err(HttpError::new(format!("stream HTTP {status}")));
        }
        let total = response
            .headers()
            .get("content-length")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<u64>().ok())
            .map(|len| start.saturating_add(len));
        let mut reader = response.body_mut().as_reader();
        let mut buffer = vec![0u8; STREAM_CHUNK_BYTES];
        let mut written = 0u64;
        loop {
            let count = std::io::Read::read(&mut reader, &mut buffer)
                .map_err(|e| HttpError::new(format!("stream transport failure: {e}")))?;
            if count == 0 {
                break;
            }
            writer
                .write_all(&buffer[..count])
                .map_err(|e| HttpError::new(format!("stream write failure: {e}")))?;
            written += count as u64;
            progress(start + written, total);
        }
        Ok(written)
    }
}

const STREAM_CHUNK_BYTES: usize = 64 * 1024;

impl HttpGet for UreqClient {
    fn get(
        &self,
        url: &str,
        headers: &BTreeMap<String, String>,
        range: Option<(u64, u64)>,
    ) -> std::result::Result<HttpResponse, HttpError> {
        let mut request = self.agent.get(url);
        for (name, value) in headers {
            request = request.header(name.as_str(), value.as_str());
        }
        let range_value = range.map(|(start, length)| {
            format!("bytes={}-{}", start, start.saturating_add(length).saturating_sub(1))
        });
        if let Some(value) = &range_value {
            request = request.header("Range", value.as_str());
        }
        let mut response = request
            .call()
            .map_err(|e| HttpError::new(e.to_string()))?;
        let status = response.status().as_u16();
        let headers = response_headers(&response);
        let mut reader = response.body_mut().as_reader();
        let mut body = Vec::new();
        std::io::Read::read_to_end(&mut reader, &mut body)
            .map_err(|e| HttpError::new(e.to_string()))?;
        Ok(HttpResponse {
            status,
            body,
            headers,
        })
    }
}
