//! Traced HTTP wrapper for run contexts.
//!
//! Ports hiro `runtime.py`'s `traced_http` closure and
//! `_is_clock_authoritative_response`: every request either advances the auth
//! clock from an authoritative store/auth response or restores the last
//! authoritative offset, and media vs control requests are counted for
//! telemetry. The wrapper is cloneable and shares one trace state via `Arc`,
//! so the run context's `client` and `traced_http` observe the same counters.

use std::collections::BTreeMap;
use std::io::Write;
use std::sync::{Arc, Mutex};

use reprise_net::http::{HttpAll, HttpError, HttpGet, HttpPost, HttpStream, HttpResponse};
use reprise_net::net::Clock;

/// A non-media (control) request recorded for telemetry (hiro `control_requests`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlRequest {
    pub method: String,
    pub host: String,
    pub path: String,
    pub status: Option<u16>,
}

#[derive(Debug, Default)]
struct TraceState {
    /// Last authoritative clock offset (hiro `auth_clock_offset[0]`).
    auth_offset: f64,
    media_request_count: u64,
    control_requests: Vec<ControlRequest>,
}

/// Cloneable HTTP wrapper sharing one trace state via `Arc`.
#[derive(Clone)]
pub struct TracedHttp {
    inner: Arc<dyn HttpAll>,
    clock: Arc<Clock>,
    track_clock: bool,
    state: Arc<Mutex<TraceState>>,
}

impl TracedHttp {
    pub fn new(inner: Arc<dyn HttpAll>, clock: Arc<Clock>, track_clock: bool) -> Self {
        // hiro seeds `auth_clock_offset` from the clock's current offset when
        // clock tracking is on.
        let auth_offset = if track_clock { clock.offset() } else { 0.0 };
        Self {
            inner,
            clock,
            track_clock,
            state: Arc::new(Mutex::new(TraceState {
                auth_offset,
                ..Default::default()
            })),
        }
    }

    /// Number of media requests seen so far (hiro `stats['media_request_count']`).
    pub fn media_request_count(&self) -> u64 {
        self.lock().media_request_count
    }

    /// Control (non-media) requests recorded so far.
    pub fn control_requests(&self) -> Vec<ControlRequest> {
        self.lock().control_requests.clone()
    }

    /// The last authoritative clock offset tracked by this wrapper.
    pub fn auth_offset(&self) -> f64 {
        self.lock().auth_offset
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, TraceState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn is_media(&self, url: &str, has_range: bool) -> bool {
        if has_range {
            return true;
        }
        let path = parse_host_path(url).map(|(_, path)| path).unwrap_or_default();
        let lower = path.to_lowercase();
        [".m4s", ".mp4", ".m4a", ".ts"]
            .iter()
            .any(|suffix| lower.ends_with(suffix))
    }

    /// Record a successful response: advance or restore the auth clock and
    /// count the request (hiro `traced_http` post-response block).
    fn record(&self, url: &str, method: &str, has_range: bool, resp: &HttpResponse) {
        let is_media = self.is_media(url, has_range);
        let mut state = self.lock();
        if self.track_clock {
            if is_clock_authoritative(url, resp) {
                self.clock.update_from_headers(&resp.headers);
                state.auth_offset = self.clock.offset();
            } else {
                self.clock.set_offset(state.auth_offset);
            }
        }
        if is_media {
            state.media_request_count += 1;
        } else {
            let (host, path) = parse_host_path(url).unwrap_or_default();
            state.control_requests.push(ControlRequest {
                method: method.to_owned(),
                host,
                path,
                status: Some(resp.status),
            });
        }
    }

    /// Restore the last authoritative clock offset after a transport error.
    fn on_error(&self) {
        if self.track_clock {
            let state = self.lock();
            self.clock.set_offset(state.auth_offset);
        }
    }
}

impl HttpGet for TracedHttp {
    fn get(
        &self,
        url: &str,
        headers: &BTreeMap<String, String>,
        range: Option<(u64, u64)>,
    ) -> Result<HttpResponse, HttpError> {
        match self.inner.get(url, headers, range) {
            Ok(resp) => {
                self.record(url, "GET", range.is_some(), &resp);
                Ok(resp)
            }
            Err(error) => {
                self.on_error();
                Err(error)
            }
        }
    }
}

impl HttpPost for TracedHttp {
    fn post(
        &self,
        url: &str,
        headers: &BTreeMap<String, String>,
        body: &[u8],
    ) -> Result<HttpResponse, HttpError> {
        match self.inner.post(url, headers, body) {
            Ok(resp) => {
                self.record(url, "POST", false, &resp);
                Ok(resp)
            }
            Err(error) => {
                self.on_error();
                Err(error)
            }
        }
    }
}

impl HttpStream for TracedHttp {
    fn stream_from(
        &self,
        url: &str,
        headers: &BTreeMap<String, String>,
        start: u64,
        writer: &mut dyn Write,
    ) -> Result<u64, HttpError> {
        // hiro's `traced_http` wraps the request callable, not `stream_bytes`;
        // streaming delegates without clock tracking but is counted as media.
        match self.inner.stream_from(url, headers, start, writer) {
            Ok(bytes) => {
                self.lock().media_request_count += 1;
                Ok(bytes)
            }
            Err(error) => {
                self.on_error();
                Err(error)
            }
        }
    }

    fn stream_from_with_progress(
        &self,
        url: &str,
        headers: &BTreeMap<String, String>,
        start: u64,
        writer: &mut dyn Write,
        progress: &mut dyn FnMut(u64, Option<u64>),
    ) -> Result<u64, HttpError> {
        match self
            .inner
            .stream_from_with_progress(url, headers, start, writer, progress)
        {
            Ok(bytes) => {
                self.lock().media_request_count += 1;
                Ok(bytes)
            }
            Err(error) => {
                self.on_error();
                Err(error)
            }
        }
    }
}

/// Store/auth hosts safe for OTP clock sync (hiro `_CLOCK_AUTH_HOSTS`).
const CLOCK_AUTH_HOSTS: [&str; 7] = [
    "play.itunes.apple.com",
    "buy.itunes.apple.com",
    "init.itunes.apple.com",
    "auth.itunes.apple.com",
    "gsa.apple.com",
    "idmsa.apple.com",
    "setup.icloud.com",
];

/// Whether `host` is a clock-authoritative store/auth host: one of the fixed
/// hosts, or `p<digits>-(buy|play|auth).itunes.apple.com`
/// (hiro `_CLOCK_AUTH_HOST_RE`, matched without a regex).
fn is_clock_auth_host(host: &str) -> bool {
    if CLOCK_AUTH_HOSTS.contains(&host) {
        return true;
    }
    let Some(rest) = host.strip_prefix('p') else {
        return false;
    };
    let Some(dash) = rest.find('-') else {
        return false;
    };
    let digits = &rest[..dash];
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let suffix = &rest[dash + 1..];
    matches!(
        suffix,
        "buy.itunes.apple.com" | "play.itunes.apple.com" | "auth.itunes.apple.com"
    )
}

/// Whether the response is safe for OTP clock sync: an authoritative host and
/// not a cache hit (hiro `_is_clock_authoritative_response`).
fn is_clock_authoritative(url: &str, resp: &HttpResponse) -> bool {
    let Some((host, _)) = parse_host_path(url) else {
        return false;
    };
    let host = host.to_lowercase();
    if host.is_empty() || !is_clock_auth_host(&host) {
        return false;
    }
    for (name, value) in &resp.headers {
        let key = name.to_lowercase();
        if key == "age" {
            if let Ok(age) = value.trim().parse::<f64>() {
                if age > 0.0 {
                    return false;
                }
            }
        } else if key == "x-cache" || key == "x-cache-lookup" {
            if value.to_lowercase().contains("hit") {
                return false;
            }
        }
    }
    true
}

/// Extract the lowercased hostname (userinfo/port stripped) and request path
/// from an absolute URL. Returns `None` for malformed input.
fn parse_host_path(url: &str) -> Option<(String, String)> {
    let scheme_end = url.find("://")?;
    let rest = &url[scheme_end + 3..];
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let after_authority = &rest[authority_end..];
    let path_end = after_authority.find(['?', '#']).unwrap_or(after_authority.len());
    let mut path = &after_authority[..path_end];
    if path.is_empty() {
        path = "/";
    }
    let without_user = authority.rsplit_once('@').map(|(_, host)| host).unwrap_or(authority);
    let hostname = if let Some(bracket_end) = without_user.find(']') {
        // IPv6 literal: keep the address inside brackets.
        &without_user[1..bracket_end]
    } else if let Some((host, _)) = without_user.rsplit_once(':') {
        host
    } else {
        without_user
    };
    Some((hostname.to_lowercase(), path.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_auth_host_matching() {
        assert!(is_clock_auth_host("buy.itunes.apple.com"));
        assert!(is_clock_auth_host("setup.icloud.com"));
        assert!(is_clock_auth_host("p34-buy.itunes.apple.com"));
        assert!(is_clock_auth_host("p123-play.itunes.apple.com"));
        assert!(!is_clock_auth_host("p34-cdn.itunes.apple.com"));
        assert!(!is_clock_auth_host("px-buy.itunes.apple.com"));
        assert!(!is_clock_auth_host("itunes.apple.com"));
        assert!(!is_clock_auth_host("example.com"));
    }

    #[test]
    fn host_path_extraction() {
        assert_eq!(
            parse_host_path("https://buy.itunes.apple.com/v1/login?x=1"),
            Some(("buy.itunes.apple.com".into(), "/v1/login".into()))
        );
        assert_eq!(
            parse_host_path("https://play.itunes.apple.com:443/inherited"),
            Some(("play.itunes.apple.com".into(), "/inherited".into()))
        );
        assert_eq!(
            parse_host_path("http://user:pass@gsa.apple.com/x"),
            Some(("gsa.apple.com".into(), "/x".into()))
        );
        assert_eq!(
            parse_host_path("https://buy.itunes.apple.com"),
            Some(("buy.itunes.apple.com".into(), "/".into()))
        );
        assert_eq!(parse_host_path("not-a-url"), None);
    }
}