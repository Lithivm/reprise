//! 对照 hiro `session.py` `inspect_relogin_readiness` / `_resolve_optional_store_profile`、
//! `runtime.py` `login`（`_reconcile_device_storefront`）与 `_handle_session_expired`。
//!
//! 说明：`Runtime::login` 的成功路径需要完整商店 mock（URL bag + SAP + 登录
//! 回包），留待主路径集成测试覆盖；这里覆盖就绪检查、device.json 对齐与
//! 过期处理的各条早退分支（全部无网络）。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use reprise_auth::adi_state::{StateBody, PROFILE_STORE};
use reprise_auth::profile::DeviceProfile;
use reprise_auth::store::{StoreClient, StoreSession};
use reprise_crypto::classic_seed::ClassicSeedContext;
use reprise_net::http::UreqClient;
use reprise_net::net::Clock;
use reprise_runtime::resilience::{
    inspect_relogin_readiness, LoginOptions, ReadinessOptions, SessionExpired,
};
use reprise_runtime::run_context::{ReloginOptions, RunContext, RunSource, SessionCore};
use reprise_runtime::runtime::Runtime;
use reprise_runtime::traced_http::TracedHttp;
use serde_json::{json, Value};

const GUID: &str = "3b28f739c3319708347dde1836c1ab6eb66a";

static SEQ: AtomicUsize = AtomicUsize::new(0);

fn temp_dir(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "reprise_resilience_{}_{}_{}",
        std::process::id(),
        n,
        tag
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn test_runtime(state_dir: PathBuf) -> Runtime {
    Runtime {
        state_dir,
        http: Arc::new(UreqClient::new()),
        clock: Arc::new(Clock::new(0.0)),
        user_agent: "reprise-test".to_owned(),
        store_state_dir: None,
        backend_name: "port".to_owned(),
        classic_seed_ctx: std::sync::Mutex::new(ClassicSeedContext::new()),
    }
}

/// 写一份 `state.profile == PROFILE_STORE` 的合法 device.json。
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

fn run_ctx(state_dir: &Path, relogin: bool) -> RunContext {
    let clock = Arc::new(Clock::new(0.0));
    let traced =
        TracedHttp::new(Arc::new(UreqClient::new()), Arc::clone(&clock), false);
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
            session: Arc::new(StoreSession {
                guid: "session-guid".to_owned(),
                user_agent: String::new(),
                machine_id: String::new(),
                storefront: "143441-1,29".to_owned(),
                cookies: Default::default(),
                account: json!({"dsPersonId": "123"}),
            }),
            session_file_path: None,
            certificate: None,
            cert_info: None,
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
        alac_repair: true,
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
            enabled: relogin,
            email: Some("user@example.com".to_owned()),
            password_file: None,
            password_provider: None,
            two_factor: None,
        },
        skip_precheck: false,
        precheck: None,
        lease_enabled: false,
        lease_state: None,
        lease_summary: None,
        lease_renew_buffer: 0.0,
    }
}

fn bool_of(value: &Value, key: &str) -> bool {
    value.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn missing_of(value: &Value) -> Vec<String> {
    value
        .get("missing")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

// ---- inspect_relogin_readiness ----

#[test]
fn readiness_missing_everything() {
    let state = temp_dir("readiness-empty");
    let readiness = inspect_relogin_readiness(&ReadinessOptions {
        state: &state.to_string_lossy(),
        store_state: None,
        session_path: Some(state.join("session.json").to_string_lossy().as_ref()),
        email: None,
        password_file: None,
        has_password_provider: false,
    })
    .unwrap();
    assert!(!bool_of(&readiness, "has_store_profile"));
    assert_eq!(
        readiness
            .get("store_profile_error")
            .and_then(Value::as_str),
        Some("No valid store device profile (device.json) found")
    );
    assert!(!bool_of(&readiness, "has_email"));
    assert!(!bool_of(&readiness, "has_password_source"));
    assert!(!bool_of(&readiness, "can_auto_relogin"));
    assert_eq!(
        missing_of(&readiness),
        vec!["store_profile", "email", "password"]
    );
    let command = readiness.get("command").and_then(Value::as_str).unwrap();
    assert!(command.starts_with("reprise login --email <email>"), "{command}");
    assert!(command.contains(&format!("--state {}", state.display())), "{command}");
}

#[test]
fn readiness_store_state_missing_device_json() {
    let state = temp_dir("readiness-store");
    let store = temp_dir("readiness-store-dir");
    let readiness = inspect_relogin_readiness(&ReadinessOptions {
        state: &state.to_string_lossy(),
        store_state: Some(&store.to_string_lossy()),
        session_path: None,
        email: Some("user@example.com"),
        password_file: None,
        has_password_provider: true,
    })
    .unwrap();
    assert!(!bool_of(&readiness, "has_store_profile"));
    let error = readiness
        .get("store_profile_error")
        .and_then(Value::as_str)
        .unwrap_or_default();
    assert!(
        error.contains("Store state directory is missing device.json"),
        "{error}"
    );
    assert!(!bool_of(&readiness, "can_auto_relogin"));
}

#[test]
fn readiness_profile_in_state_dir_with_password_file() {
    let state = temp_dir("readiness-ok");
    write_profile(&state);
    let pw_file = state.join("pw.txt");
    fs::write(&pw_file, "hunter2").unwrap();
    let readiness = inspect_relogin_readiness(&ReadinessOptions {
        state: &state.to_string_lossy(),
        store_state: None,
        session_path: Some(state.join("session.json").to_string_lossy().as_ref()),
        email: Some("user@example.com"),
        password_file: Some(&pw_file.to_string_lossy()),
        has_password_provider: false,
    })
    .unwrap();
    assert!(bool_of(&readiness, "has_store_profile"));
    assert!(bool_of(&readiness, "has_email"));
    assert!(bool_of(&readiness, "has_password_source"));
    assert!(bool_of(&readiness, "can_auto_relogin"));
    assert!(missing_of(&readiness).is_empty());
}

#[test]
fn readiness_profile_beside_session_file() {
    // device.json 放在 session 文件旁边（候选 1）也能命中。
    let state = temp_dir("readiness-session-dir");
    let session_dir = temp_dir("readiness-session-dir-sess");
    write_profile(&session_dir);
    let readiness = inspect_relogin_readiness(&ReadinessOptions {
        state: &state.to_string_lossy(),
        store_state: None,
        session_path: Some(
            session_dir
                .join("session.json")
                .to_string_lossy()
                .as_ref(),
        ),
        email: Some("user@example.com"),
        password_file: None,
        has_password_provider: true,
    })
    .unwrap();
    assert!(bool_of(&readiness, "has_store_profile"));
    assert!(bool_of(&readiness, "can_auto_relogin"));
}

#[test]
fn readiness_password_file_missing_reported() {
    let state = temp_dir("readiness-pw-missing");
    write_profile(&state);
    let readiness = inspect_relogin_readiness(&ReadinessOptions {
        state: &state.to_string_lossy(),
        store_state: None,
        session_path: None,
        email: Some("user@example.com"),
        password_file: Some(state.join("nope.txt").to_string_lossy().as_ref()),
        has_password_provider: false,
    })
    .unwrap();
    let error = readiness
        .get("password_file_error")
        .and_then(Value::as_str)
        .unwrap_or_default();
    assert!(
        error.contains("Password file does not exist or is unreadable"),
        "{error}"
    );
    assert_eq!(missing_of(&readiness), vec!["password"]);
    assert!(!bool_of(&readiness, "can_auto_relogin"));
}

// ---- reconcile_device_storefront ----

#[test]
fn reconcile_rewrites_mismatched_storefront() {
    let dir = temp_dir("reconcile-storefront");
    write_profile(&dir);
    let runtime = test_runtime(dir.clone());
    let changed = runtime.reconcile_device_storefront(&dir, "143466-1,29");
    assert!(changed);
    let text = fs::read_to_string(dir.join("device.json")).unwrap();
    let data: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(data.get("storefront").and_then(Value::as_str), Some("143466-1,29"));
}

#[test]
fn reconcile_noop_when_aligned() {
    let dir = temp_dir("reconcile-aligned");
    write_profile(&dir);
    let runtime = test_runtime(dir.clone());
    // device.json 默认 storefront 即 143441-1,29；UA 为空 → 无改动。
    assert!(!runtime.reconcile_device_storefront(&dir, "143441-1,29"));
}

#[test]
fn reconcile_normalizes_legacy_android_ua() {
    let dir = temp_dir("reconcile-ua");
    write_profile(&dir);
    // 写入 legacy dt:99 UA。
    let target = dir.join("device.json");
    let mut data: Value = serde_json::from_str(&fs::read_to_string(&target).unwrap()).unwrap();
    data["user_agent"] = json!("Music/5.0 Android/10 (build/1) (dt:99)");
    fs::write(&target, serde_json::to_string_pretty(&data).unwrap()).unwrap();
    let runtime = test_runtime(dir.clone());
    let changed = runtime.reconcile_device_storefront(&dir, "143441-1,29");
    assert!(changed);
    let data: Value = serde_json::from_str(&fs::read_to_string(&target).unwrap()).unwrap();
    assert_eq!(
        data.get("user_agent").and_then(Value::as_str),
        Some("Music/5.0 Android/10 (build/1) (dt:66)")
    );
}

#[test]
fn reconcile_skips_ua_for_other_platforms_and_missing_file() {
    let dir = temp_dir("reconcile-platform");
    write_profile(&dir);
    let target = dir.join("device.json");
    let mut data: Value = serde_json::from_str(&fs::read_to_string(&target).unwrap()).unwrap();
    data["platform_name"] = json!("ios");
    data["user_agent"] = json!("Music/5.0 Android/10 (build/1) (dt:99)");
    fs::write(&target, serde_json::to_string_pretty(&data).unwrap()).unwrap();
    let runtime = test_runtime(dir.clone());
    // platform_name=ios → 不规范化 UA；storefront 已一致 → 无改动。
    assert!(!runtime.reconcile_device_storefront(&dir, "143441-1,29"));

    // 无 device.json → false。
    let empty = temp_dir("reconcile-empty");
    assert!(!runtime.reconcile_device_storefront(&empty, "143466-1,29"));
}

// ---- login 守卫 ----

#[test]
fn login_requires_store_profile() {
    let dir = temp_dir("login-noprofile");
    let runtime = test_runtime(dir);
    let err = runtime
        .login(LoginOptions {
            email: "user@example.com",
            password: "hunter2",
            two_factor: None,
            store_state: None,
            session_out: None,
        })
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("Missing dedicated store profile"),
        "{err}"
    );
}

// ---- handle_session_expired ----

fn failure_info() -> Value {
    json!({"expired": true, "reason": "HTTP 401", "http_status": 401})
}

#[test]
fn expired_relogin_disabled_returns_guidance() {
    let dir = temp_dir("expired-disabled");
    let runtime = test_runtime(dir.clone());
    let mut ctx = run_ctx(&dir, false);
    let err = runtime
        .handle_session_expired(&mut ctx, &failure_info(), None, None)
        .unwrap_err();
    assert!(err.session_expired);
    assert!(!err.relogin_exhausted);
    assert!(
        err.message.contains("no reusable store device profile"),
        "{}",
        err.message
    );
}

#[test]
fn expired_relogin_enabled_but_not_ready() {
    let dir = temp_dir("expired-not-ready");
    let runtime = test_runtime(dir.clone());
    let mut ctx = run_ctx(&dir, true);
    let err = runtime
        .handle_session_expired(&mut ctx, &failure_info(), None, None)
        .unwrap_err();
    assert!(!err.relogin_exhausted);
    // 就绪检查缺 store_profile/email/password 中的 profile（email 已配置）。
    assert!(err.missing.contains(&"store_profile".to_string()));
    assert!(err.message.contains("Session expired"), "{}", err.message);
}

#[test]
fn expired_after_attempt_is_exhausted() {
    let dir = temp_dir("expired-exhausted");
    let runtime = test_runtime(dir.clone());
    let mut ctx = run_ctx(&dir, true);
    ctx.session_core.lock().unwrap().relogin_attempted = true;
    let err = runtime
        .handle_session_expired(&mut ctx, &failure_info(), None, None)
        .unwrap_err();
    assert!(err.relogin_exhausted);
    assert!(
        err.message
            .contains("still rejected by the server after automatic relogin (HTTP 401)"),
        "{}",
        err.message
    );
}

#[test]
fn expired_refreshed_session_elsewhere_retries() {
    let dir = temp_dir("expired-reused");
    let runtime = test_runtime(dir.clone());
    let mut ctx = run_ctx(&dir, true);
    // 失败会话与 ctx 当前会话不同 → 视为别处已刷新，直接重试。
    let stale = StoreSession {
        guid: "other-guid".to_owned(),
        ..ctx.session_core.lock().unwrap().session.as_ref().clone()
    };
    let retried = runtime
        .handle_session_expired(&mut ctx, &failure_info(), None, Some(&stale))
        .unwrap();
    assert!(retried);
    assert!(!ctx.session_core.lock().unwrap().relogin_attempted);
}

#[test]
fn expired_source_error_is_chained() {
    let dir = temp_dir("expired-chain");
    let runtime = test_runtime(dir.clone());
    let mut ctx = run_ctx(&dir, false);
    let source = reprise_net::error::Error::new("underlying failure");
    let err: SessionExpired = runtime
        .handle_session_expired(&mut ctx, &failure_info(), Some(source), None)
        .unwrap_err();
    assert!(err.source.is_some());
    assert_eq!(
        std::error::Error::source(&err).map(|e| e.to_string()),
        Some("underlying failure".to_string())
    );
}