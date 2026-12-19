//! Tests for [`Runtime::prepare_run_context`] and the [`RunContext`] bag
//! (hiro `runtime.py` `_prepare_run_context`): source normalization, store
//! profile requirement, session load + guid fallback, cached AMP token seeding,
//! the enhanced-hls open_sap wiring, and the unknown-source error path.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use reprise_auth::adi_state::{StateBody, PROFILE_STORE};
use reprise_auth::profile::DeviceProfile;
use reprise_auth::store::StoreSession;
use reprise_net::http::{HttpError, HttpResponse};
use reprise_runtime::run_context::{
    normalize_run_source, sbsync_identity, PrepareRunContextOptions, RunSource,
};
use reprise_runtime::runtime::Runtime;
use serde_json::{json, Value};

/// Minimal mock HTTP: every request answers with a fixed status.
struct MockHttp {
    status: u16,
}

impl reprise_net::http::HttpGet for MockHttp {
    fn get(
        &self,
        _url: &str,
        _headers: &BTreeMap<String, String>,
        _range: Option<(u64, u64)>,
    ) -> std::result::Result<HttpResponse, HttpError> {
        Ok(HttpResponse {
            status: self.status,
            body: Vec::new(),
            headers: Vec::new(),
        })
    }
}

impl reprise_net::http::HttpPost for MockHttp {
    fn post(
        &self,
        _url: &str,
        _headers: &BTreeMap<String, String>,
        _body: &[u8],
    ) -> std::result::Result<HttpResponse, HttpError> {
        Ok(HttpResponse {
            status: self.status,
            body: Vec::new(),
            headers: Vec::new(),
        })
    }
}

impl reprise_net::http::HttpStream for MockHttp {
    fn stream_from(
        &self,
        _url: &str,
        _headers: &BTreeMap<String, String>,
        _start: u64,
        _writer: &mut dyn std::io::Write,
    ) -> std::result::Result<u64, HttpError> {
        Err(HttpError::new("mock does not support streaming"))
    }
}

static SEQ: AtomicUsize = AtomicUsize::new(0);

fn temp_dir(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "reprise_run_context_{}_{}_{}",
        std::process::id(),
        n,
        tag
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn valid_device_json(profile: u64) -> Value {
    json!({
        "android_id": "test-android",
        "guid": "store-guid",
        "state": {
            "profile": profile,
            "profile_data": hex(&vec![0u8; 60]),
            "secondary": hex(&vec![0u8; 272]),
            "encrypted_seed": hex(&vec![0u8; 32]),
            "extra_data": hex(&vec![0u8; 8]),
            "option": null
        },
        "storefront": "143441-1,29",
        "platform_name": "store"
    })
}

fn write_json(path: &PathBuf, value: &Value) {
    fs::write(path, serde_json::to_string_pretty(value).unwrap()).unwrap();
}

fn now_ts() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
}

/// A state dir with a store device profile and a session carrying `guid`.
fn provisioned_dir(tag: &str, session_guid: &str) -> PathBuf {
    let dir = temp_dir(tag);
    write_json(&dir.join("device.json"), &valid_device_json(PROFILE_STORE));
    write_json(&dir.join("store.json"), &json!({"guid": session_guid}));
    dir
}

// ---- normalize_run_source ----

#[test]
fn normalize_run_source_parses_and_rejects() {
    assert_eq!(normalize_run_source("subplayback").unwrap(), RunSource::Subplayback);
    assert_eq!(normalize_run_source("enhanced-hls").unwrap(), RunSource::EnhancedHls);
    assert!(normalize_run_source("bogus").is_err());
    assert!(normalize_run_source("").is_err());
}

// ---- prepare_run_context ----

#[test]
fn prepare_sets_profile_session_and_defaults() {
    let dir = provisioned_dir("basic", "session-guid");
    let rt = Runtime::create(dir.to_str().unwrap()).unwrap();
    let ctx = rt
        .prepare_run_context(&PrepareRunContextOptions {
            store_state: Some(dir.to_str().unwrap()),
            ..Default::default()
        })
        .unwrap();

    assert_eq!(ctx.normalized_source, RunSource::Subplayback);
    assert_eq!(ctx.store_profile.guid, "store-guid");
    assert_eq!(ctx.session_core.lock().unwrap().session.guid, "session-guid");
    // hiro ctx defaults.
    assert_eq!(ctx.muxer, "none");
    assert!(ctx.progressive);
    assert!(ctx.resume);
    assert!(ctx.fsync);
    assert!(!ctx.save_playlist);
    assert!(ctx.quality_priority.is_empty());
    assert_eq!(ctx.lease_renew_buffer, 60.0);
    assert!(!ctx.lease_enabled);
    assert!(!ctx.skip_precheck);
    assert!(!ctx.relogin_options.enabled);
    assert!(ctx.session_core.lock().unwrap().certificate.is_none());
    assert!(ctx.session_core.lock().unwrap().developer_token.is_none());
    // No session.json alongside => no cached AMP tokens.
    assert!(ctx.session_core.lock().unwrap().media_user_token.is_none());
    assert_eq!(ctx.traced_http.media_request_count(), 0);
}

#[test]
fn prepare_requires_store_profile() {
    let dir = temp_dir("no_profile");
    write_json(&dir.join("store.json"), &json!({"guid": "g"}));
    let rt = Runtime::create(dir.to_str().unwrap()).unwrap();
    let err = rt
        .prepare_run_context(&PrepareRunContextOptions {
            store_state: Some(dir.to_str().unwrap()),
            ..Default::default()
        })
        .err()
        .expect("expected an error")
        .to_string();
    assert!(
        err.contains("store profile"),
        "expected a missing-store-profile error, got: {err}"
    );
}

#[test]
fn prepare_falls_back_to_profile_guid() {
    let dir = provisioned_dir("guid_fallback", "");
    let rt = Runtime::create(dir.to_str().unwrap()).unwrap();
    let ctx = rt
        .prepare_run_context(&PrepareRunContextOptions {
            store_state: Some(dir.to_str().unwrap()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        ctx.session_core.lock().unwrap().session.guid, "store-guid",
        "empty session guid falls back to the store profile guid"
    );
}

#[test]
fn prepare_seeds_cached_amp_tokens_when_fresh() {
    let dir = provisioned_dir("amp_fresh", "session-guid");
    // The run-session file (session.json) carries cached AMP tokens.
    write_json(
        &dir.join("session.json"),
        &json!({
            "media_user_token": "MUT-1",
            "api_token": "API-1",
            "api_token_expires_at": now_ts() + 3600.0,
        }),
    );
    let rt = Runtime::create(dir.to_str().unwrap()).unwrap();
    let ctx = rt
        .prepare_run_context(&PrepareRunContextOptions {
            store_state: Some(dir.to_str().unwrap()),
            ..Default::default()
        })
        .unwrap();

    assert_eq!(ctx.session_core.lock().unwrap().media_user_token.as_deref(), Some("MUT-1"));
    assert_eq!(ctx.session_core.lock().unwrap().media_user_token_source.as_deref(), Some("cache"));
    assert_eq!(ctx.session_core.lock().unwrap().api_token.as_deref(), Some("API-1"));
    assert_eq!(ctx.session_core.lock().unwrap().developer_token.as_deref(), Some("API-1"));
    assert!(ctx.session_core.lock().unwrap().session_file_path.is_some());
}

#[test]
fn prepare_skips_stale_api_token() {
    let dir = provisioned_dir("amp_stale", "session-guid");
    write_json(
        &dir.join("session.json"),
        &json!({
            "media_user_token": "MUT-1",
            "api_token": "API-1",
            "api_token_expires_at": now_ts() - 3600.0,
        }),
    );
    let rt = Runtime::create(dir.to_str().unwrap()).unwrap();
    let ctx = rt
        .prepare_run_context(&PrepareRunContextOptions {
            store_state: Some(dir.to_str().unwrap()),
            ..Default::default()
        })
        .unwrap();

    assert_eq!(ctx.session_core.lock().unwrap().media_user_token.as_deref(), Some("MUT-1"));
    assert!(
        ctx.session_core.lock().unwrap().api_token.is_none(),
        "expired api_token must not be promoted"
    );
    assert!(ctx.session_core.lock().unwrap().developer_token.is_none());
}

#[test]
fn prepare_explicit_session_path_overrides() {
    let dir = temp_dir("explicit_session");
    write_json(&dir.join("device.json"), &valid_device_json(PROFILE_STORE));
    let session_file = dir.join("custom-session.json");
    write_json(&session_file, &json!({"guid": "custom-guid"}));
    let rt = Runtime::create(dir.to_str().unwrap()).unwrap();
    let ctx = rt
        .prepare_run_context(&PrepareRunContextOptions {
            store_state: Some(dir.to_str().unwrap()),
            session_path: Some(session_file.to_str().unwrap()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(ctx.session_core.lock().unwrap().session.guid, "custom-guid");
    assert_eq!(ctx.session_core.lock().unwrap().session_file_path, Some(session_file));
}

#[test]
fn prepare_enhanced_hls_opens_sap_via_port() {
    let dir = provisioned_dir("enhanced", "session-guid");
    // A mock that fails every request: the enhanced-hls branch now gets past
    // the old "open_sap not ported" gate and fails at the store bag request
    // inside open_sap_via_port instead.
    let rt = Runtime::create_with(
        dir.to_str().unwrap(),
        &reprise_runtime::runtime::CreateOptions {
            http: Some(Arc::new(MockHttp { status: 404 })),
            ..Default::default()
        },
    )
    .unwrap();
    let err = rt
        .prepare_run_context(&PrepareRunContextOptions {
            store_state: Some(dir.to_str().unwrap()),
            source: "enhanced-hls",
            ..Default::default()
        })
        .err()
        .expect("expected an error")
        .to_string();
    assert!(err.contains("bag request failed"), "got: {err}");
}

#[test]
fn prepare_rejects_unknown_source() {
    let dir = provisioned_dir("unknown_src", "session-guid");
    let rt = Runtime::create(dir.to_str().unwrap()).unwrap();
    let err = rt
        .prepare_run_context(&PrepareRunContextOptions {
            store_state: Some(dir.to_str().unwrap()),
            source: "bogus",
            ..Default::default()
        })
        .err()
        .expect("expected an error")
        .to_string();
    assert!(err.contains("unknown playback source"), "got: {err}");
}

// ---- sbsync_identity ----

fn test_session(dsid: &str) -> StoreSession {
    StoreSession {
        guid: "session-guid".to_owned(),
        user_agent: String::new(),
        machine_id: String::new(),
        storefront: "143441-1,29".to_owned(),
        cookies: Default::default(),
        account: json!({"dsPersonId": dsid}),
    }
}

fn test_profile() -> DeviceProfile {
    DeviceProfile::new(
        "android",
        "profile-guid",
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

#[test]
fn sbsync_identity_reads_profile_and_session() {
    let profile = test_profile();
    let session = test_session("12345678901");
    let identity = sbsync_identity(&profile, &session).unwrap();
    assert_eq!(identity.profile_guid, "profile-guid");
    assert_eq!(identity.profile_data, vec![7u8; 60]);
    assert_eq!(identity.session_dsid, 12345678901);
    assert_eq!(identity.session_guid, "session-guid");
}

#[test]
fn sbsync_identity_requires_numeric_dsid() {
    let profile = test_profile();
    assert!(
        sbsync_identity(&profile, &test_session("")).is_err(),
        "empty dsid must error"
    );
    assert!(
        sbsync_identity(&profile, &test_session("not-a-number")).is_err(),
        "non-numeric dsid must error"
    );
}