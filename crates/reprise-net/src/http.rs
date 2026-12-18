use std::collections::BTreeMap;
use std::time::Duration;

use ureq::tls::{TlsConfig, TlsProvider};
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
        let tls = TlsConfig::builder()
            .provider(TlsProvider::NativeTls)
            .build();
        let config = Agent::config_builder()
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(30)))
            .timeout_recv_response(Some(Duration::from_secs(60)))
            .timeout_per_read(Some(Duration::from_secs(60)))
            .proxy(proxy)
            .tls_config(tls)
            .build();
        Self {
            agent: config.into(),
        }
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
