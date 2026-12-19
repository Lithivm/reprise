//! Tests for the FPS certificate resolution (hiro `_validate_der_certificate`
//! and `_resolve_fps_certificate`), ported into `reprise-runtime`.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};

use reprise_net::http::{HttpGet, HttpError, HttpResponse};
use reprise_net::net::Clock;
use reprise_runtime::runtime::{resolve_fps_certificate, validate_der_certificate};

/// A minimal valid DER payload: SEQUENCE { INTEGER 0 }.
fn valid_der() -> Vec<u8> {
    vec![0x30, 0x03, 0x02, 0x01, 0x00]
}

fn temp_dir(tag: &str) -> std::path::PathBuf {
    static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "reprise-fps-cert-{}-{}-{}",
        std::process::id(),
        tag,
        n
    ));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

// ---- validate_der_certificate ----

#[test]
fn validate_der_accepts_minimal_sequence() {
    assert!(validate_der_certificate(&valid_der()).is_ok());
}

#[test]
fn validate_der_accepts_multiple_structures() {
    // Two back-to-back SEQUENCEs.
    let mut data = valid_der();
    data.extend_from_slice(&valid_der());
    assert!(validate_der_certificate(&data).is_ok());
}

#[test]
fn validate_der_rejects_empty_payload() {
    let err = validate_der_certificate(&[]).err().expect("empty must fail");
    assert!(err.to_string().contains("empty"), "got: {err}");
}

#[test]
fn validate_der_rejects_non_sequence_tag() {
    // 0x31 is a SET, not a SEQUENCE.
    let err = validate_der_certificate(&[0x31, 0x03, 0x02, 0x01, 0x00])
        .err()
        .expect("non-SEQUENCE must fail");
    assert!(
        err.to_string().contains("SEQUENCE tag"),
        "got: {err}"
    );
}

#[test]
fn validate_der_rejects_indefinite_length() {
    // 0x80 length byte is indefinite-length BER, invalid DER.
    let err = validate_der_certificate(&[0x30, 0x80, 0x00, 0x00])
        .err()
        .expect("indefinite length must fail");
    assert!(err.to_string().contains("indefinite-length"), "got: {err}");
}

#[test]
fn validate_der_rejects_truncated_length_header() {
    // 0x82 says two length bytes follow, but none do.
    let err = validate_der_certificate(&[0x30, 0x82])
        .err()
        .expect("truncated length header must fail");
    assert!(err.to_string().contains("truncated"), "got: {err}");
}

#[test]
fn validate_der_rejects_length_mismatch() {
    // SEQUENCE claims 10 content bytes but only 2 follow.
    let err = validate_der_certificate(&[0x30, 0x0A, 0x00, 0x00])
        .err()
        .expect("length mismatch must fail");
    assert!(err.to_string().contains("DER length mismatch"), "got: {err}");
}

// ---- resolve_fps_certificate ----

/// Mock HTTP that serves a fixed body for the FPS certificate URL.
struct MockHttp {
    body: Vec<u8>,
    status: u16,
    calls: AtomicUsize,
}

impl MockHttp {
    fn new(body: Vec<u8>) -> Self {
        Self {
            body,
            status: 200,
            calls: AtomicUsize::new(0),
        }
    }
    fn with_status(mut self, status: u16) -> Self {
        self.status = status;
        self
    }
}

impl HttpGet for MockHttp {
    fn get(
        &self,
        _url: &str,
        _headers: &BTreeMap<String, String>,
        _range: Option<(u64, u64)>,
    ) -> std::result::Result<HttpResponse, HttpError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(HttpResponse {
            status: self.status,
            body: self.body.clone(),
            headers: vec![],
        })
    }
}

#[test]
fn resolve_uses_explicit_path() {
    let dir = temp_dir("explicit");
    let cert = dir.join("my.der");
    std::fs::write(&cert, valid_der()).unwrap();

    let mock = MockHttp::new(valid_der());
    let clock = Clock::new(0.0);
    let (bytes, info) =
        resolve_fps_certificate(&dir, "UA", &clock, Some(cert.to_str().unwrap()), &mock)
            .expect("resolve");
    assert_eq!(bytes, valid_der());
    assert_eq!(info["source"], "explicit");
    assert_eq!(mock.calls.load(Ordering::SeqCst), 0, "no fetch for explicit");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn resolve_explicit_missing_file_errors() {
    let dir = temp_dir("missing");
    let mock = MockHttp::new(valid_der());
    let clock = Clock::new(0.0);
    let err = resolve_fps_certificate(
        &dir,
        "UA",
        &clock,
        Some(dir.join("nope.der").to_str().unwrap()),
        &mock,
    )
    .err()
    .expect("missing file must fail");
    assert!(err.to_string().contains("not found"), "got: {err}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn resolve_uses_cache_when_present() {
    let dir = temp_dir("cache");
    std::fs::write(dir.join("fps_cert.der"), valid_der()).unwrap();

    let mock = MockHttp::new(valid_der());
    let clock = Clock::new(0.0);
    let (bytes, info) = resolve_fps_certificate(&dir, "UA", &clock, None, &mock)
        .expect("resolve from cache");
    assert_eq!(bytes, valid_der());
    assert_eq!(info["source"], "cache");
    assert_eq!(mock.calls.load(Ordering::SeqCst), 0, "no fetch when cached");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn resolve_fetches_and_caches() {
    let dir = temp_dir("fetch");
    let mock = MockHttp::new(valid_der());
    let clock = Clock::new(0.0);
    let (bytes, info) = resolve_fps_certificate(&dir, "UA", &clock, None, &mock)
        .expect("resolve via fetch");
    assert_eq!(bytes, valid_der());
    assert_eq!(info["source"], "fetched");
    assert_eq!(mock.calls.load(Ordering::SeqCst), 1, "fetched once");
    // Cache file written.
    assert!(dir.join("fps_cert.der").is_file());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn resolve_fetch_rejects_invalid_der() {
    let dir = temp_dir("fetch-bad");
    let mock = MockHttp::new(vec![0x99, 0x99]); // not a DER SEQUENCE
    let clock = Clock::new(0.0);
    let err = resolve_fps_certificate(&dir, "UA", &clock, None, &mock)
        .err()
        .expect("invalid DER must fail");
    assert!(err.to_string().contains("invalid"), "got: {err}");
    // Nothing cached on failure.
    assert!(!dir.join("fps_cert.der").is_file());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn resolve_preserves_clock_offset() {
    let dir = temp_dir("clock");
    let mock = MockHttp::new(valid_der());
    let clock = Clock::new(42.0);
    let _ = resolve_fps_certificate(&dir, "UA", &clock, None, &mock).expect("resolve");
    assert_eq!(clock.offset(), 42.0, "auth clock offset preserved");
    std::fs::remove_dir_all(&dir).ok();
}