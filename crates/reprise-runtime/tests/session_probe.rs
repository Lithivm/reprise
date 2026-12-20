//! 对照 hiro `session.py` 的 `check_session_online` / `precheck_subscription`
//! 与 `runtime.py` 的 `_run_subscription_precheck`。
//!
//! 用 URL 路由 mock 驱动 bag 解析 + account-flags 探测；precheck 的本地评估
//! 路径零请求。下载/真实端点不在本文件范围。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use reprise_auth::adi_state::{StateBody, PROFILE_STORE};
use reprise_auth::profile::DeviceProfile;
use reprise_auth::store::{StoreClient, StoreSession};
use reprise_crypto::classic_seed::ClassicSeedContext;
use reprise_net::http::{HttpAll, HttpError, HttpGet, HttpPost, HttpResponse, HttpStream};
use reprise_net::net::Clock;
use reprise_runtime::run_context::{ReloginOptions, RunContext, RunSource, SessionCore};
use reprise_runtime::runtime::Runtime;
use reprise_runtime::session::{
    check_session_online, precheck_subscription, SessionCheckOptions, PrecheckOptions,
    ACCOUNT_FLAGS_ENDPOINT, INCOMPLETE_SESSION_GUIDANCE, RELOGIN_GUIDANCE,
};
use reprise_runtime::traced_http::TracedHttp;
use serde_json::json;

const GUID: &str = "3b28f739c3319708347dde1836c1ab6eb66a";
const BAG_ROUTE: &str = "bag.xml";
const PROBE_ROUTE: &str = "probe.example/flags";
const BAG_BODY: &str = r#"{"account-flags": "https://probe.example/flags"}"#;

static SEQ: AtomicUsize = AtomicUsize::new(0);

fn temp_dir(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "reprise_session_probe_{}_{}_{}",
        std::process::id(),
        n,
        tag
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

// ---- URL 路由 mock ----

/// 按 URL 子串路由的 mock；内部 `Arc` 共享，克隆体与 client 共享路由/调用记录。
#[derive(Clone)]
struct RouteMock {
    routes: Arc<Mutex<Vec<(String, u16, Vec<u8>)>>>,
    calls: Arc<Mutex<Vec<String>>>,
}

impl RouteMock {
    fn new() -> Self {
        Self {
            routes: Arc::new(Mutex::new(Vec::new())),
            calls: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn route(&self, substr: &str, status: u16, body: Vec<u8>) {
        self.routes.lock().unwrap().push((substr.to_owned(), status, body));
    }

    fn call_count(&self, substr: &str) -> usize {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|url| url.contains(substr))
            .count()
    }

    fn respond(&self, url: &str) -> HttpResponse {
        self.calls.lock().unwrap().push(url.to_owned());
        let routes = self.routes.lock().unwrap();
        for (substr, status, body) in routes.iter() {
            if url.contains(substr.as_str()) {
                return HttpResponse {
                    status: *status,
                    body: body.clone(),
                    headers: Vec::new(),
                };
            }
        }
        HttpResponse {
            status: 404,
            body: Vec::new(),
            headers: Vec::new(),
        }
    }
}

impl HttpGet for RouteMock {
    fn get(
        &self,
        url: &str,
        _headers: &BTreeMap<String, String>,
        _range: Option<(u64, u64)>,
    ) -> std::result::Result<HttpResponse, HttpError> {
        Ok(self.respond(url))
    }
}

impl HttpPost for RouteMock {
    fn post(
        &self,
        url: &str,
        _headers: &BTreeMap<String, String>,
        _body: &[u8],
    ) -> std::result::Result<HttpResponse, HttpError> {
        Ok(self.respond(url))
    }
}

impl HttpStream for RouteMock {
    fn stream_from(
        &self,
        url: &str,
        _headers: &BTreeMap<String, String>,
        _start: u64,
        _writer: &mut dyn std::io::Write,
    ) -> std::result::Result<u64, HttpError> {
        self.respond(url);
        Ok(0)
    }
}

fn probe_mock(probe_status: u16, probe_body: &str) -> RouteMock {
    let http = RouteMock::new();
    http.route(BAG_ROUTE, 200, BAG_BODY.as_bytes().to_vec());
    http.route(PROBE_ROUTE, probe_status, probe_body.as_bytes().to_vec());
    http
}

fn as_http_all(http: &RouteMock) -> Arc<dyn HttpAll> {
    Arc::new(http.clone())
}

// ---- session fixture ----

/// 写一份 flat 格式的完整 session.json（dsid + passwordToken）。
fn write_session(dir: &Path) -> PathBuf {
    let path = dir.join("session.json");
    let data = json!({
        "guid": GUID,
        "machine_id": "",
        "storefront": "143441-1,29",
        "user_agent": "session-ua",
        "dsid": "123",
        "passwordToken": "tok",
        "cookies": [],
    });
    fs::write(&path, serde_json::to_string_pretty(&data).unwrap()).unwrap();
    path
}

fn write_profile(dir: &Path) {
    let profile = DeviceProfile::new(
        "android",
        GUID,
        StateBody {
            profile: PROFILE_STORE,
            profile_data: vec![7u8; 60],
            secondary: vec![0u8; 272],
            encrypted_seed: vec![0u8; 32],
            extra_data: vec![0u8; 8],
            option: None,
        },
    );
    let text = serde_json::to_string_pretty(&profile.to_dict()).unwrap();
    fs::write(dir.join("device.json"), text).unwrap();
}

fn str_field(value: &serde_json::Value, key: &str) -> String {
    value
        .get(key)
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .to_owned()
}

fn bool_field(value: &serde_json::Value, key: &str) -> Option<bool> {
    value.get(key).and_then(serde_json::Value::as_bool)
}

// ---- check_session_online ----

#[test]
fn check_online_incomplete_session() {
    let dir = temp_dir("incomplete");
    let path = dir.join("session.json");
    // 缺 dsid / passwordToken。
    fs::write(
        &path,
        serde_json::to_string(&json!({"guid": GUID, "storefront": "143441-1,29"})).unwrap(),
    )
    .unwrap();
    let http = RouteMock::new();
    let result = check_session_online(
        &path.to_string_lossy(),
        as_http_all(&http),
        Arc::new(Clock::new(0.0)),
        &SessionCheckOptions::new(&dir.to_string_lossy()),
    )
    .unwrap();
    assert_eq!(str_field(&result, "status"), "incomplete");
    assert_eq!(bool_field(&result, "valid"), Some(false));
    assert_eq!(result.get("requests").and_then(|v| v.as_u64()), Some(0));
    assert_eq!(str_field(&result, "guidance"), INCOMPLETE_SESSION_GUIDANCE);
    // 零请求：不发任何 HTTP。
    assert_eq!(http.call_count("bag.xml"), 0);
}

#[test]
fn check_online_valid_empty_body() {
    let dir = temp_dir("valid");
    let path = write_session(&dir);
    let http = probe_mock(200, "");
    let result = check_session_online(
        &path.to_string_lossy(),
        as_http_all(&http),
        Arc::new(Clock::new(0.0)),
        &SessionCheckOptions::new(&dir.to_string_lossy()),
    )
    .unwrap();
    assert_eq!(bool_field(&result, "valid"), Some(true));
    assert_eq!(str_field(&result, "status"), "valid");
    assert_eq!(result.get("http_status").and_then(|v| v.as_u64()), Some(200));
    assert_eq!(str_field(&result, "endpoint"), ACCOUNT_FLAGS_ENDPOINT);
    assert!(result.get("guidance").is_none() || result["guidance"].is_null());
    // bag + 探测 = 2 个请求。
    assert_eq!(http.call_count(BAG_ROUTE), 1);
    assert_eq!(http.call_count(PROBE_ROUTE), 1);
}

#[test]
fn check_online_expired_401() {
    let dir = temp_dir("expired-401");
    let path = write_session(&dir);
    let http = probe_mock(401, "");
    let result = check_session_online(
        &path.to_string_lossy(),
        as_http_all(&http),
        Arc::new(Clock::new(0.0)),
        &SessionCheckOptions::new(&dir.to_string_lossy()),
    )
    .unwrap();
    assert_eq!(bool_field(&result, "valid"), Some(false));
    assert_eq!(str_field(&result, "status"), "expired");
    assert_eq!(str_field(&result, "reason"), "HTTP 401");
    assert_eq!(str_field(&result, "guidance"), RELOGIN_GUIDANCE);
}

#[test]
fn check_online_expired_service_code() {
    let dir = temp_dir("expired-code");
    let path = write_session(&dir);
    // 2002 ∈ SESSION_EXPIRED_CODES。
    let http = probe_mock(200, r#"{"errorCode": "2002", "failureType": ""}"#);
    let result = check_session_online(
        &path.to_string_lossy(),
        as_http_all(&http),
        Arc::new(Clock::new(0.0)),
        &SessionCheckOptions::new(&dir.to_string_lossy()),
    )
    .unwrap();
    assert_eq!(bool_field(&result, "valid"), Some(false));
    assert_eq!(str_field(&result, "status"), "expired");
    assert!(
        str_field(&result, "reason").contains("store rejected session"),
        "{}",
        str_field(&result, "reason")
    );
}

#[test]
fn check_online_transport_error() {
    let dir = temp_dir("transport-error");
    let path = write_session(&dir);
    // 无 bag 路由 → load_bag 404 → 请求失败 → error 状态。
    let http = RouteMock::new();
    let result = check_session_online(
        &path.to_string_lossy(),
        as_http_all(&http),
        Arc::new(Clock::new(0.0)),
        &SessionCheckOptions::new(&dir.to_string_lossy()),
    )
    .unwrap();
    assert_eq!(bool_field(&result, "valid"), Some(false));
    assert_eq!(str_field(&result, "status"), "error");
    assert!(!str_field(&result, "reason").is_empty());
    assert_eq!(str_field(&result, "guidance"), RELOGIN_GUIDANCE);
}

#[test]
fn check_online_uses_store_profile() {
    let dir = temp_dir("with-profile");
    let path = write_session(&dir);
    write_profile(&dir);
    let http = probe_mock(200, "");
    let result = check_session_online(
        &path.to_string_lossy(),
        as_http_all(&http),
        Arc::new(Clock::new(0.0)),
        &SessionCheckOptions::new(&dir.to_string_lossy()),
    )
    .unwrap();
    assert_eq!(bool_field(&result, "valid"), Some(true));
    assert_eq!(bool_field(&result, "used_device_profile"), Some(true));
}

// ---- precheck_subscription ----

fn precheck_client(http: RouteMock) -> StoreClient<RouteMock> {
    StoreClient::new(http)
}

fn session_with_account(account: serde_json::Value) -> StoreSession {
    StoreSession {
        guid: GUID.to_owned(),
        user_agent: "session-ua".to_owned(),
        machine_id: String::new(),
        storefront: "143441-1,29".to_owned(),
        cookies: Default::default(),
        account,
    }
}

#[test]
fn precheck_local_active_zero_requests() {
    let http = RouteMock::new();
    let mut client = precheck_client(http.clone());
    let mut session = session_with_account(json!({
        "subscriptionStatus": {"music": {"status": "Enabled"}}
    }));
    let result = precheck_subscription(
        &mut client,
        &mut session,
        &PrecheckOptions {
            now: Some(1_700_000_000.0),
            ..Default::default()
        },
    );
    assert_eq!(bool_field(&result, "ok"), Some(true));
    assert_eq!(str_field(&result, "state"), "active");
    assert_eq!(result.get("requests").and_then(|v| v.as_u64()), Some(0));
    assert_eq!(http.call_count(BAG_ROUTE), 0);
    assert_eq!(http.call_count(PROBE_ROUTE), 0);
}

#[test]
fn precheck_local_expired_offline_reports_expired() {
    let http = RouteMock::new();
    let mut client = precheck_client(http.clone());
    // expirationDate=1000（1970 年）→ 过期。
    let mut session = session_with_account(json!({
        "subscriptionStatus": {"music": {"status": "Enabled", "expirationDate": 1000}}
    }));
    let result = precheck_subscription(
        &mut client,
        &mut session,
        &PrecheckOptions {
            now: Some(1_700_000_000.0),
            allow_online: false,
            ..Default::default()
        },
    );
    assert_eq!(bool_field(&result, "ok"), Some(false));
    assert_eq!(str_field(&result, "state"), "expired");
    assert_eq!(result.get("requests").and_then(|v| v.as_u64()), Some(0));
}

#[test]
fn precheck_online_active_writes_back_subscription() {
    let http = probe_mock(
        200,
        r#"{"subscriptionStatus": {"music": {"status": "Enabled"}}}"#,
    );
    let mut client = precheck_client(http.clone());
    let mut session = session_with_account(json!({}));
    let result = precheck_subscription(
        &mut client,
        &mut session,
        &PrecheckOptions {
            now: Some(1_700_000_000.0),
            ..Default::default()
        },
    );
    assert_eq!(bool_field(&result, "ok"), Some(true));
    assert_eq!(str_field(&result, "state"), "active");
    assert_eq!(str_field(&result, "source"), ACCOUNT_FLAGS_ENDPOINT);
    assert_eq!(result.get("requests").and_then(|v| v.as_u64()), Some(1));
    //  sanitised subscriptionStatus 回写会话 account。
    assert!(session.account.get("subscriptionStatus").is_some());
}

#[test]
fn precheck_online_playback_refused() {
    let http = probe_mock(200, r#"{"errorCode": "5113"}"#);
    let mut client = precheck_client(http.clone());
    let mut session = session_with_account(json!({}));
    let result = precheck_subscription(
        &mut client,
        &mut session,
        &PrecheckOptions {
            now: Some(1_700_000_000.0),
            ..Default::default()
        },
    );
    assert_eq!(bool_field(&result, "ok"), Some(false));
    assert_eq!(str_field(&result, "state"), "authorization_refused");
    assert_eq!(str_field(&result, "raw_status"), "5113");
    assert!(
        str_field(&result, "reason").contains("playback/authorization error"),
        "{}",
        str_field(&result, "reason")
    );
    // 授权拒绝不是会话过期。
    assert!(result.get("session_expired").is_none() || result["session_expired"].is_null());
}

#[test]
fn precheck_online_session_expired() {
    let http = probe_mock(200, r#"{"errorCode": "2002"}"#);
    let mut client = precheck_client(http.clone());
    let mut session = session_with_account(json!({}));
    let result = precheck_subscription(
        &mut client,
        &mut session,
        &PrecheckOptions {
            now: Some(1_700_000_000.0),
            ..Default::default()
        },
    );
    assert_eq!(bool_field(&result, "ok"), Some(false));
    assert_eq!(str_field(&result, "state"), "session_expired");
    assert_eq!(bool_field(&result, "session_expired"), Some(true));
    assert!(result.get("failure_info").is_some());
}

#[test]
fn precheck_online_unavailable() {
    // 探测返回 200 空 body → 跳过 → unavailable。
    let http = probe_mock(200, "");
    let mut client = precheck_client(http.clone());
    let mut session = session_with_account(json!({}));
    let result = precheck_subscription(
        &mut client,
        &mut session,
        &PrecheckOptions {
            now: Some(1_700_000_000.0),
            ..Default::default()
        },
    );
    assert_eq!(bool_field(&result, "ok"), Some(true));
    assert_eq!(str_field(&result, "state"), "unavailable");
    assert_eq!(
        str_field(&result, "reason"),
        "subscription precheck endpoint unavailable"
    );
}

// ---- run_subscription_precheck ----

fn test_runtime(state_dir: PathBuf, http: RouteMock) -> Runtime {
    let all: Arc<dyn HttpAll> = Arc::new(http);
    Runtime {
        state_dir,
        http: all,
        clock: Arc::new(Clock::new(0.0)),
        user_agent: "reprise-test".to_owned(),
        store_state_dir: None,
        backend_name: "port".to_owned(),
        classic_seed_ctx: std::sync::Mutex::new(ClassicSeedContext::new()),
    }
}

fn run_ctx(state_dir: &Path, http: RouteMock, skip_precheck: bool) -> RunContext {
    let clock = Arc::new(Clock::new(0.0));
    let all: Arc<dyn HttpAll> = Arc::new(http);
    let traced = TracedHttp::new(all, Arc::clone(&clock), false);
    let profile = test_profile();
    let client = StoreClient::from_profile(
        traced.clone(),
        profile.clone(),
        None,
        Some(Box::new(move || clock.now()) as Box<dyn Fn() -> f64 + Send + Sync>),
    )
    .unwrap();
    RunContext {
        normalized_source: RunSource::Subplayback,
        store_profile: profile,
        store_state: None,
        session_path: Some(state_dir.join("session.json").to_string_lossy().into_owned()),
        traced_http: traced,
        client,
        session_core: Mutex::new(SessionCore {
            session: Arc::new(session_with_account(json!({}))),
            session_file_path: None,
            certificate: Some(vec![0x30, 0x82, 0x01, 0x0a]),
            cert_info: Some(json!({"source": "test"})),
            developer_token: None,
            api_token: None,
            media_user_token: None,
            media_user_token_source: None,
            amp_token_attempted: false,
            amp_token_error: None,
            relogin_attempted: false,
            relogged_in: false,
            generation: 0,
        }),
        relogin_gate: Mutex::new(()),
        token_gate: Mutex::new(()),
        cert_path: None,
        artwork_cache: Default::default(),
        meta_cache: Default::default(),
        lyrics_format: "plain".to_owned(),
        alac_repair: false,
        ffmpeg_verify: false,
        save_sidecars: false,
        cover_positions: Default::default(),
        written_cover_positions: Default::default(),
        quality_priority: Vec::new(),
        save_playlist: false,
        muxer: "none".to_owned(),
        progressive: true,
        resume: true,
        fsync: false,
        segment_progress: None,
        relogin_options: ReloginOptions {
            enabled: false,
            email: None,
            password_file: None,
            password_provider: None,
            two_factor: None,
        },
        skip_precheck,
        precheck: None,
        lease_enabled: false,
        lease_state: None,
        lease_summary: None,
        lease_renew_buffer: 0.0,
    }
}

fn test_profile() -> DeviceProfile {
    DeviceProfile::new(
        "android",
        GUID,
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
fn run_precheck_skipped_writes_summary() {
    let dir = temp_dir("run-precheck-skipped");
    let http = RouteMock::new();
    let runtime = test_runtime(dir.clone(), http.clone());
    let mut ctx = run_ctx(&dir, http.clone(), true);
    let summary = runtime.run_subscription_precheck(&mut ctx).unwrap();
    assert_eq!(bool_field(&summary, "skipped"), Some(true));
    assert_eq!(bool_field(&summary, "ok"), Some(true));
    assert_eq!(str_field(&summary, "state"), "skipped");
    assert_eq!(str_field(&summary, "source"), "none");
    // 摘要缓存进 ctx.precheck。
    assert_eq!(ctx.precheck.as_ref(), Some(&summary));
    assert_eq!(http.call_count(BAG_ROUTE), 0);
}

#[test]
fn run_precheck_authorization_refused_continues_per_track() {
    let dir = temp_dir("run-precheck-refused");
    let http = probe_mock(200, r#"{"errorCode": "5113"}"#);
    let runtime = test_runtime(dir.clone(), http.clone());
    let mut ctx = run_ctx(&dir, http.clone(), false);
    let summary = runtime.run_subscription_precheck(&mut ctx).unwrap();
    assert_eq!(bool_field(&summary, "ok"), Some(false));
    assert_eq!(str_field(&summary, "state"), "authorization_refused");
    assert_eq!(str_field(&summary, "raw_status"), "5113");
    // 授权拒绝不缓存到 ctx.precheck（逐曲各自报错）。
    assert!(ctx.precheck.is_none());
    assert_eq!(http.call_count(PROBE_ROUTE), 1);
}

#[test]
fn run_precheck_ok_caches_summary() {
    let dir = temp_dir("run-precheck-ok");
    let http = probe_mock(
        200,
        r#"{"subscriptionStatus": {"music": {"status": "Enabled"}}}"#,
    );
    let runtime = test_runtime(dir.clone(), http.clone());
    let mut ctx = run_ctx(&dir, http.clone(), false);
    let summary = runtime.run_subscription_precheck(&mut ctx).unwrap();
    assert_eq!(bool_field(&summary, "ok"), Some(true));
    assert_eq!(str_field(&summary, "state"), "active");
    assert_eq!(ctx.precheck.as_ref(), Some(&summary));
    // 第二次调用直接返回缓存（不再发请求）。
    let second = runtime.run_subscription_precheck(&mut ctx).unwrap();
    assert_eq!(second, summary);
    assert_eq!(http.call_count(PROBE_ROUTE), 1);
}