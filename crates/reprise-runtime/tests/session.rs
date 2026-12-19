//! Hermetic tests for the run-session serialization core (mirrors hiro/session.py
//! behaviour; hiro has no dedicated unit-test file for this module, so these assert
//! the documented contract directly).

use serde_json::{json, Value};

use reprise_runtime::session::{
    build_relogin_command, build_run_session, classify_guid_shape, classify_session_failure,
    describe_guid, extract_session_amp_tokens, format_subscription_error, normalize_cookies,
    parse_epoch_seconds, read_run_session_dict, read_session_amp_tokens, resolve_session_target,
    session_path_for, summarize_session_file, to_store_session_dict, update_session_amp_tokens,
    write_run_session, RunSessionOverrides, DEFAULT_AGENT, DEFAULT_STOREFRONT,
};

// ---------------------------------------------------------------------------
// Cookies
// ---------------------------------------------------------------------------

#[test]
fn normalize_cookies_handles_all_shapes() {
    // null -> empty
    assert_eq!(normalize_cookies(&Value::Null).unwrap(), Vec::<Value>::new());
    // list of dicts: domain/path defaults, None value -> ""
    let raw = json!([
        {"name": "dsid", "value": "ABC"},
        {"name": "ptoken", "value": null, "domain": "x.apple.com", "path": "/buy", "expires": 123},
        {"no_name": 1},
        "not-a-dict",
    ]);
    let got = normalize_cookies(&raw).unwrap();
    assert_eq!(got.len(), 2);
    assert_eq!(got[0]["name"], "dsid");
    assert_eq!(got[0]["value"], "ABC");
    assert_eq!(got[0]["domain"], ".apple.com");
    assert_eq!(got[0]["path"], "/");
    assert!(got[0]["expires"].is_null());
    assert_eq!(got[1]["value"], "");
    assert_eq!(got[1]["domain"], "x.apple.com");
    assert_eq!(got[1]["path"], "/buy");
    assert_eq!(got[1]["expires"], 123);

    // {name: value} mapping
    let raw = json!({"dsid": "D1", "ptoken": 42});
    let got = normalize_cookies(&raw).unwrap();
    assert_eq!(got.len(), 2);
    let names: Vec<&str> = got.iter().map(|c| c["name"].as_str().unwrap()).collect();
    assert!(names.contains(&"dsid"));
    let dsid = got.iter().find(|c| c["name"] == "dsid").unwrap();
    assert_eq!(dsid["value"], "D1");
    let ptoken = got.iter().find(|c| c["name"] == "ptoken").unwrap();
    assert_eq!(ptoken["value"], "42");

    // {list: [...]}
    let raw = json!({"list": [{"name": "a", "value": "b"}]});
    let got = normalize_cookies(&raw).unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0]["name"], "a");
}

// ---------------------------------------------------------------------------
// AMP tokens
// ---------------------------------------------------------------------------

#[test]
fn extract_amp_tokens_camel_and_snake() {
    let raw = json!({
        "mediaUserToken": " MUT ",
        "apiToken": "API",
        "apiTokenExpiresAt": 1700000000.0,
        "mediaUserTokenAcquiredAt": 1600000000,
    });
    let got = extract_session_amp_tokens(&raw);
    assert_eq!(got["media_user_token"], "MUT");
    assert_eq!(got["api_token"], "API");
    assert_eq!(got["api_token_expires_at"], 1700000000.0);
    assert_eq!(got["acquired_at"], 1600000000.0);

    let empty = extract_session_amp_tokens(&json!({}));
    assert_eq!(empty["media_user_token"], "");
    assert!(empty["api_token_expires_at"].is_null());
    assert!(empty["acquired_at"].is_null());
}

// ---------------------------------------------------------------------------
// GUID shape
// ---------------------------------------------------------------------------

#[test]
fn classify_guid_shape_variants() {
    assert_eq!(classify_guid_shape(None), "absent");
    assert_eq!(classify_guid_shape(Some("")), "absent");
    // 111 chars with 5 dots
    let wrapper = format!("{}.....", "ab".repeat(53));
    assert_eq!(wrapper.len(), 111);
    assert_eq!(classify_guid_shape(Some(&wrapper)), "wrapper-111");
    assert_eq!(classify_guid_shape(Some("0123456789ab")), "store-12hex");
    assert_eq!(
        classify_guid_shape(Some("12345678-1234-1234-1234-123456789012")),
        "device-id-36"
    );
    assert_eq!(classify_guid_shape(Some("short")), "unknown(len=5)");
    // 12 chars but not hex
    assert_eq!(classify_guid_shape(Some("0123456789az")), "unknown(len=12)");
}

#[test]
fn describe_guid_metadata() {
    let d = describe_guid(Some("0123456789ab"));
    assert_eq!(d["present"], true);
    assert_eq!(d["length"], 12);
    assert_eq!(d["shape"], "store-12hex");
    let none = describe_guid(None);
    assert_eq!(none["present"], false);
    assert_eq!(none["shape"], "absent");
}

// ---------------------------------------------------------------------------
// Session target resolution
// ---------------------------------------------------------------------------

#[test]
fn resolve_session_target_rules() {
    let dir = std::env::temp_dir();
    // positional path used as-is (file)
    let p = resolve_session_target(Some("/x/y.m4a"), None, "state").unwrap();
    assert_eq!(p.to_string_lossy(), "/x/y.m4a");
    // --session wins
    let p = resolve_session_target(None, Some("/x/s.json"), "state").unwrap();
    assert_eq!(p.to_string_lossy(), "/x/s.json");
    // both -> error
    assert!(resolve_session_target(Some("/x"), Some("/y"), "state").is_err());
    // directory -> session.json inside
    let p = resolve_session_target(Some(dir.to_str().unwrap()), None, "state").unwrap();
    assert_eq!(p.file_name().unwrap(), "session.json");
    // default from state
    let p = resolve_session_target(None, None, "mystate").unwrap();
    assert_eq!(p, std::path::Path::new("mystate").join("session.json"));
}

#[test]
fn session_path_for_flat_default() {
    assert_eq!(
        session_path_for("/out/track.m4a").file_name().unwrap(),
        "session.json"
    );
    assert_eq!(
        session_path_for("/out/session.json").file_name().unwrap(),
        "session.json"
    );
}

// ---------------------------------------------------------------------------
// build_run_session / to_store_session_dict
// ---------------------------------------------------------------------------

#[test]
fn build_run_session_minimal_and_defaults() {
    let session = json!({"dsid": "D123", "passwordToken": "T456"});
    let payload = build_run_session(&session, &RunSessionOverrides::default()).unwrap();
    assert_eq!(payload["dsid"], "D123");
    assert_eq!(payload["passwordToken"], "T456");
    assert_eq!(payload["storefront"], DEFAULT_STOREFRONT);
    assert_eq!(payload["userAgent"], DEFAULT_AGENT);
    assert_eq!(payload["cookies"], json!([]));
    assert!(payload.get("guid").is_none());
    assert!(payload.get("machine_id").is_none());
}

#[test]
fn build_run_session_overrides_and_nested_account() {
    let session = json!({
        "account": {"dsPersonId": "D9", "passwordToken": "T9"},
        "storefront": "143466",
    });
    let ov = RunSessionOverrides {
        guid: "G1",
        machine_id: "M1",
        user_agent: "UA",
        storefront: "143441",
    };
    let payload = build_run_session(&session, &ov).unwrap();
    assert_eq!(payload["dsid"], "D9");
    assert_eq!(payload["passwordToken"], "T9");
    assert_eq!(payload["storefront"], "143441"); // override wins
    assert_eq!(payload["userAgent"], "UA");
    assert_eq!(payload["guid"], "G1");
    assert_eq!(payload["machine_id"], "M1");
}

#[test]
fn build_run_session_requires_dsid_and_token() {
    let no_dsid = json!({"passwordToken": "T"});
    assert!(build_run_session(&no_dsid, &RunSessionOverrides::default()).is_err());
    let no_token = json!({"dsid": "D"});
    assert!(build_run_session(&no_token, &RunSessionOverrides::default()).is_err());
}

#[test]
fn to_store_session_dict_flat_to_nested() {
    let flat = json!({"dsid": "D", "passwordToken": "T", "guid": "G", "storefront": "143466"});
    let nested = to_store_session_dict(&flat, DEFAULT_AGENT, DEFAULT_STOREFRONT).unwrap();
    assert_eq!(nested["guid"], "G");
    assert_eq!(nested["storefront"], "143466");
    assert_eq!(nested["user_agent"], DEFAULT_AGENT);
    assert_eq!(nested["account"]["dsPersonId"], "D");
    assert_eq!(nested["account"]["passwordToken"], "T");
    assert!(nested["cookies"].is_array());
}

#[test]
fn to_store_session_dict_account_passthrough_and_unknown() {
    let nested = json!({"account": {"dsPersonId": "D"}, "cookies": [{"name": "a", "value": "b"}]});
    let out = to_store_session_dict(&nested, DEFAULT_AGENT, DEFAULT_STOREFRONT).unwrap();
    assert_eq!(out["account"]["dsPersonId"], "D");
    assert_eq!(out["cookies"][0]["name"], "a");

    let unknown = json!({"foo": "bar"});
    let out = to_store_session_dict(&unknown, DEFAULT_AGENT, DEFAULT_STOREFRONT).unwrap();
    assert_eq!(out, unknown);
}

// ---------------------------------------------------------------------------
// Subscription evaluation
// ---------------------------------------------------------------------------

#[test]
fn subscription_active_expired_inactive() {
    let active = json!({"subscriptionStatus": {"status": "active"}});
    let r = reprise_runtime::session::evaluate_subscription_status(Some(&active), Some(1000.0), None);
    assert_eq!(r["state"], "active");
    assert_eq!(r["active"], true);

    let expired = json!({"subscriptionStatus": {"status": "expired"}});
    let r = reprise_runtime::session::evaluate_subscription_status(Some(&expired), Some(1000.0), None);
    assert_eq!(r["state"], "expired");
    assert_eq!(r["active"], false);

    let inactive = json!({"subscriptionStatus": {"isSubscribed": false}});
    let r = reprise_runtime::session::evaluate_subscription_status(Some(&inactive), Some(1000.0), None);
    assert_eq!(r["state"], "inactive");
    assert_eq!(r["active"], false);

    let unknown = json!({"foo": 1});
    let r = reprise_runtime::session::evaluate_subscription_status(Some(&unknown), Some(1000.0), None);
    assert_eq!(r["state"], "unknown");
    assert!(r["active"].is_null());
}

#[test]
fn subscription_restricted_flags_and_past_expiry() {
    let restricted = json!({"accountFlags": {"isDisabledAccount": true}});
    let r = reprise_runtime::session::evaluate_subscription_status(Some(&restricted), Some(1000.0), None);
    assert_eq!(r["state"], "restricted");
    assert_eq!(r["active"], false);
    assert!(r["reason"].as_str().unwrap().contains("isDisabledAccount"));

    // active status but expirationDate in the past (session source, not trusted) -> expired
    let past = json!({"subscriptionStatus": {"status": "active", "expirationDate": 500}});
    let r = reprise_runtime::session::evaluate_subscription_status(Some(&past), Some(1000.0), None);
    assert_eq!(r["state"], "expired");
    assert_eq!(r["active"], false);
}

#[test]
fn parse_epoch_seconds_units() {
    assert_eq!(parse_epoch_seconds(&json!(1700000000)), Some(1700000000.0));
    assert_eq!(parse_epoch_seconds(&json!(1700000000000i64)), Some(1700000000.0)); // ms -> s
    assert_eq!(parse_epoch_seconds(&json!("1700000000")), Some(1700000000.0));
    assert_eq!(parse_epoch_seconds(&json!(0)), None);
    assert_eq!(parse_epoch_seconds(&json!(-5)), None);
    assert_eq!(parse_epoch_seconds(&json!(true)), None);
    assert_eq!(parse_epoch_seconds(&json!(null)), None);
    assert_eq!(parse_epoch_seconds(&json!("abc")), None);
}

// ---------------------------------------------------------------------------
// Failure classification
// ---------------------------------------------------------------------------

#[test]
fn classify_failure_http_and_codes() {
    let r = classify_session_failure(None, Some(401), None).unwrap();
    assert_eq!(r["expired"], true);
    assert_eq!(r["reason"], "HTTP 401");

    let doc = json!({"errorCode": "2002"});
    let r = classify_session_failure(Some(&doc), None, None).unwrap();
    assert_eq!(r["expired"], true);
    assert_eq!(r["error_code"], "2002");

    // NON_EXPIRED service code -> not an expired session
    let doc = json!({"errorCode": "3058"});
    assert!(classify_session_failure(Some(&doc), None, None).is_none());

    // error message embedding HTTP 403
    let err = reprise_net::error::Error::new("request failed: HTTP 403 forbidden");
    let r = classify_session_failure(None, None, Some(&err)).unwrap();
    assert_eq!(r["expired"], true);
    assert_eq!(r["http_status"], 403);

    // fps certificate is not a session expiry
    let err = reprise_net::error::Error::new("FPS certificate mismatch");
    assert!(classify_session_failure(None, None, Some(&err)).is_none());
}

// ---------------------------------------------------------------------------
// Guidance / commands
// ---------------------------------------------------------------------------

#[test]
fn format_subscription_error_headlines() {
    let info = json!({"state": "expired", "raw_status": "expired"});
    let msg = format_subscription_error(&info);
    assert!(msg.starts_with("Subscription precheck failed: subscription has expired"));

    let info = json!({"state": "inactive"});
    let msg = format_subscription_error(&info);
    assert!(msg.starts_with("Subscription precheck failed: no active subscription"));
}

#[test]
fn build_relogin_command_string() {
    let cmd = build_relogin_command("state", None, None);
    assert_eq!(cmd, "reprise login --email <email> --state state --store-state state");
    let cmd = build_relogin_command("state", Some("sst"), Some("s.json"));
    assert_eq!(
        cmd,
        "reprise login --email <email> --state state --store-state sst --session-out s.json"
    );
}

#[test]
fn format_expired_guidance_profiles() {
    let failure = json!({"reason": "HTTP 401"});
    // no store profile
    let readiness = json!({"has_store_profile": false, "store_profile_error": "none", "command": "CMD"});
    let msg = reprise_runtime::session::format_session_expired_guidance(&failure, &readiness, false);
    assert!(msg.contains("no reusable store device profile"));
    assert!(msg.contains("CMD"));
    // relogin requested but missing credentials
    let readiness = json!({
        "has_store_profile": true, "has_email": false, "has_password_source": false,
        "command": "CMD",
    });
    let msg = reprise_runtime::session::format_session_expired_guidance(&failure, &readiness, true);
    assert!(msg.contains("--relogin is enabled but required credentials are missing"));
}

// ---------------------------------------------------------------------------
// File IO round-trip
// ---------------------------------------------------------------------------

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("reprise_session_test_{}_{}", tag, std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn write_read_summarize_round_trip() {
    let dir = temp_dir("roundtrip");
    let path = dir.join("session.json");
    let session = json!({
        "dsid": "D1",
        "passwordToken": "T1",
        "guid": "0123456789ab",
        "cookies": [{"name": "dsid", "value": "D1"}],
    });
    let written = write_run_session(path.to_str().unwrap(), &session, &RunSessionOverrides::default()).unwrap();
    assert!(written.is_file());

    // read back as store-session dict
    let dict = read_run_session_dict(path.to_str().unwrap(), DEFAULT_AGENT, DEFAULT_STOREFRONT).unwrap();
    assert_eq!(dict["account"]["dsPersonId"], "D1");
    assert_eq!(dict["account"]["passwordToken"], "T1");

    // summary
    let summary = summarize_session_file(path.to_str().unwrap(), Some(1000.0)).unwrap();
    assert_eq!(summary["exists"], true);
    assert_eq!(summary["format"], "flat");
    assert_eq!(summary["ready"], true);
    assert_eq!(summary["has_dsid"], true);
    assert_eq!(summary["has_password_token"], true);
    assert_eq!(summary["guid"]["shape"], "store-12hex");
    assert_eq!(summary["cookies"]["count"], 1);
    assert_eq!(summary["cookies"]["domains"], json!([".apple.com"]));

    // update + read AMP tokens
    let updated = update_session_amp_tokens(path.to_str().unwrap(), "MUT", Some("API"), Some(1700000000.0), None).unwrap();
    assert!(updated.is_some());
    let tokens = read_session_amp_tokens(path.to_str().unwrap()).unwrap();
    assert_eq!(tokens["media_user_token"], "MUT");
    assert_eq!(tokens["api_token"], "API");
    assert_eq!(tokens["api_token_expires_at"], 1700000000.0);

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn summarize_missing_and_dir_error() {
    let dir = temp_dir("err");
    let missing = dir.join("nope.json");
    assert!(summarize_session_file(missing.to_str().unwrap(), None).is_err());
    assert!(summarize_session_file(dir.to_str().unwrap(), None).is_err());
    std::fs::remove_dir_all(&dir).ok();
}