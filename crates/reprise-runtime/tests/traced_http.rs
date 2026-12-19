//! Behaviour tests for [`TracedHttp`]: auth-clock tracking (advance on an
//! authoritative response, restore on a cache hit / error) and media-vs-control
//! request counting. Mirrors hiro `runtime.py` `traced_http`.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::sync::{Arc, Mutex};

use reprise_net::http::{HttpError, HttpGet, HttpPost, HttpStream, HttpResponse};
use reprise_net::net::Clock;
use reprise_runtime::traced_http::TracedHttp;

/// A fixed future date so a successful sync produces a clearly positive offset.
const FUTURE_DATE: &str = "Mon, 01 Jan 2035 00:00:00 GMT";

#[derive(Clone)]
struct MockResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl MockResponse {
    fn ok() -> Self {
        Self {
            status: 200,
            headers: Vec::new(),
            body: Vec::new(),
        }
    }
    fn with_headers(headers: Vec<(String, String)>) -> Self {
        Self {
            headers,
            ..Self::ok()
        }
    }
}

#[derive(Default)]
struct MockHttp {
    routes: Mutex<BTreeMap<String, MockResponse>>,
    fail: Mutex<BTreeSet<String>>,
    calls: Mutex<Vec<String>>,
}

impl MockHttp {
    fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }
    fn route(self: &Arc<Self>, url: &str, resp: MockResponse) -> Arc<Self> {
        self.routes.lock().unwrap().insert(url.to_owned(), resp);
        self.clone()
    }
    fn fail_url(self: &Arc<Self>, url: &str) -> Arc<Self> {
        self.fail.lock().unwrap().insert(url.to_owned());
        self.clone()
    }
    fn respond(&self, url: &str) -> Result<HttpResponse, HttpError> {
        self.calls.lock().unwrap().push(url.to_owned());
        if self.fail.lock().unwrap().contains(url) {
            return Err(HttpError::new("mock transport failure"));
        }
        match self.routes.lock().unwrap().get(url) {
            Some(resp) => Ok(HttpResponse {
                status: resp.status,
                body: resp.body.clone(),
                headers: resp.headers.clone(),
            }),
            None => Ok(HttpResponse {
                status: 404,
                body: Vec::new(),
                headers: Vec::new(),
            }),
        }
    }
}

impl HttpGet for MockHttp {
    fn get(
        &self,
        url: &str,
        _headers: &BTreeMap<String, String>,
        _range: Option<(u64, u64)>,
    ) -> Result<HttpResponse, HttpError> {
        self.respond(url)
    }
}

impl HttpPost for MockHttp {
    fn post(
        &self,
        url: &str,
        _headers: &BTreeMap<String, String>,
        _body: &[u8],
    ) -> Result<HttpResponse, HttpError> {
        self.respond(url)
    }
}

impl HttpStream for MockHttp {
    fn stream_from(
        &self,
        url: &str,
        _headers: &BTreeMap<String, String>,
        _start: u64,
        writer: &mut dyn Write,
    ) -> Result<u64, HttpError> {
        let resp = self.respond(url)?;
        writer
            .write_all(&resp.body)
            .map_err(|_| HttpError::new("mock write failure"))?;
        Ok(resp.body.len() as u64)
    }
}

fn traced(mock: Arc<MockHttp>, clock: Arc<Clock>, track_clock: bool) -> TracedHttp {
    TracedHttp::new(mock, clock, track_clock)
}

fn headers(headers: &[(&str, &str)]) -> Vec<(String, String)> {
    headers
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

#[test]
fn counts_media_and_control_requests() {
    let clock = Arc::new(Clock::new(0.0));
    let mock = MockHttp::new()
        .route(
            "https://play.itunes.apple.com/video.mp4",
            MockResponse::ok(),
        )
        .route("https://buy.itunes.apple.com/login", MockResponse::ok());
    let http = traced(mock.clone(), clock.clone(), false);

    let h = BTreeMap::new();
    http.get("https://play.itunes.apple.com/video.mp4", &h, None)
        .unwrap();
    http.post("https://buy.itunes.apple.com/login", &h, b"").unwrap();

    assert_eq!(http.media_request_count(), 1, "only the .mp4 GET is media");
    let controls = http.control_requests();
    assert_eq!(controls.len(), 1);
    assert_eq!(controls[0].method, "POST");
    assert_eq!(controls[0].host, "buy.itunes.apple.com");
    assert_eq!(controls[0].path, "/login");
    assert_eq!(controls[0].status, Some(200));
}

#[test]
fn range_get_counts_as_media_even_on_non_media_path() {
    let clock = Arc::new(Clock::new(0.0));
    let mock = MockHttp::new().route("https://cdn.example.com/chunk", MockResponse::ok());
    let http = traced(mock, clock, false);

    http.get("https://cdn.example.com/chunk", &BTreeMap::new(), Some((0, 100)))
        .unwrap();
    assert_eq!(http.media_request_count(), 1);
    assert!(http.control_requests().is_empty());
}

#[test]
fn authoritative_response_syncs_clock_and_offset() {
    let clock = Arc::new(Clock::new(0.0));
    let mock = MockHttp::new().route(
        "https://buy.itunes.apple.com/login",
        MockResponse::with_headers(headers(&[("Date", FUTURE_DATE)])),
    );
    let http = traced(mock, clock.clone(), true);

    http.post("https://buy.itunes.apple.com/login", &BTreeMap::new(), b"")
        .unwrap();

    assert!(clock.offset() > 0.0, "clock should advance from Date header");
    assert_eq!(
        http.auth_offset(),
        clock.offset(),
        "tracked offset should match the clock after a sync"
    );
}

#[test]
fn non_authoritative_response_restores_tracked_offset() {
    let clock = Arc::new(Clock::new(0.0));
    let mock = MockHttp::new()
        .route(
            "https://buy.itunes.apple.com/login",
            MockResponse::with_headers(headers(&[("Date", FUTURE_DATE)])),
        )
        .route("https://cdn.example.com/x", MockResponse::ok());
    let http = traced(mock, clock.clone(), true);

    let h = BTreeMap::new();
    http.post("https://buy.itunes.apple.com/login", &h, b"").unwrap();
    let synced = clock.offset();
    assert!(synced > 0.0);

    // Simulate the clock being disturbed, then a non-authoritative response
    // must restore the last authoritative offset exactly.
    clock.set_offset(999.0);
    http.get("https://cdn.example.com/x", &h, None).unwrap();
    assert_eq!(clock.offset(), http.auth_offset());
    assert_eq!(clock.offset(), synced);
}

#[test]
fn cache_headers_make_authoritative_host_non_authoritative() {
    for cache_header in [("Age", "100"), ("X-Cache", "hit"), ("X-Cache-Lookup", "HIT from x")] {
        let clock = Arc::new(Clock::new(0.0));
        let mock = MockHttp::new().route(
            "https://buy.itunes.apple.com/login",
            MockResponse::with_headers(headers(&[
                ("Date", FUTURE_DATE),
                cache_header,
            ])),
        );
        let http = traced(mock, clock.clone(), true);

        http.post("https://buy.itunes.apple.com/login", &BTreeMap::new(), b"")
            .unwrap();
        // Cache hit => offset must NOT advance; it stays at the initial 0.
        assert_eq!(
            clock.offset(),
            0.0,
            "{:?} should mark the response cached, so the clock stays put",
            cache_header
        );
        assert_eq!(http.auth_offset(), 0.0);
    }
}

#[test]
fn age_zero_is_still_authoritative() {
    let clock = Arc::new(Clock::new(0.0));
    let mock = MockHttp::new().route(
        "https://buy.itunes.apple.com/login",
        MockResponse::with_headers(headers(&[("Date", FUTURE_DATE), ("Age", "0")])),
    );
    let http = traced(mock, clock.clone(), true);

    http.post("https://buy.itunes.apple.com/login", &BTreeMap::new(), b"")
        .unwrap();
    assert!(clock.offset() > 0.0, "Age: 0 is not a cache hit");
}

#[test]
fn transport_error_restores_tracked_offset() {
    let clock = Arc::new(Clock::new(0.0));
    let mock = MockHttp::new()
        .route(
            "https://buy.itunes.apple.com/login",
            MockResponse::with_headers(headers(&[("Date", FUTURE_DATE)])),
        )
        .fail_url("https://buy.itunes.apple.com/fail");
    let http = traced(mock, clock.clone(), true);

    let h = BTreeMap::new();
    http.post("https://buy.itunes.apple.com/login", &h, b"").unwrap();
    let synced = clock.offset();

    clock.set_offset(999.0);
    assert!(http.post("https://buy.itunes.apple.com/fail", &h, b"").is_err());
    assert_eq!(clock.offset(), synced, "error restores the tracked offset");
}

#[test]
fn track_clock_disabled_leaves_clock_alone_but_still_counts() {
    let clock = Arc::new(Clock::new(0.0));
    let mock = MockHttp::new().route(
        "https://buy.itunes.apple.com/login",
        MockResponse::with_headers(headers(&[("Date", FUTURE_DATE)])),
    );
    let http = traced(mock, clock.clone(), false);

    http.post("https://buy.itunes.apple.com/login", &BTreeMap::new(), b"")
        .unwrap();
    assert_eq!(clock.offset(), 0.0, "clock tracking disabled");
    assert_eq!(http.media_request_count(), 0);
    assert_eq!(http.control_requests().len(), 1);
}

#[test]
fn clones_share_one_trace_state() {
    let clock = Arc::new(Clock::new(0.0));
    let mock = MockHttp::new().route("https://play.itunes.apple.com/a.mp4", MockResponse::ok());
    let http = traced(mock, clock, false);
    let clone = http.clone();

    http.get("https://play.itunes.apple.com/a.mp4", &BTreeMap::new(), None)
        .unwrap();
    assert_eq!(clone.media_request_count(), 1, "clone observes the same counter");
    assert_eq!(http.media_request_count(), 1);
}