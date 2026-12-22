//! Run-compatible store session serialization and loading (auth-free).
//!
//! Ported from hiro's `session.py` (AGPL-3.0-only). 纯序列化/文件 IO 核心与
//! 在线探测（`check_session_online` / `precheck_subscription`）均在本模块；
//! relogin 就绪检查与登录在 `resilience.rs`。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Map, Value};

use reprise_auth::auth_types::SessionProfile;
use reprise_auth::store::{StoreClient, StoreSession};
use reprise_net::error::{service_error_hint, Error, Result};
use reprise_net::http::{HttpAll, HttpError, HttpGet, HttpPost, HttpResponse, HttpStream};
use reprise_net::net::Clock;

pub const DEFAULT_SESSION_FILENAME: &str = "session.json";
pub const DEFAULT_COOKIE_DOMAIN: &str = ".apple.com";
pub const DEFAULT_STOREFRONT: &str = "143441";
pub const DEFAULT_AGENT: &str = "Music/6.0 Android/14 model/Pixel 8 build/1447 (dt:66)";

const GUID_LEN: usize = 111;
const STORE_GUID_LEN: usize = 12;
const DEVICE_ID_LEN: usize = 36;

pub const RELOGIN_GUIDANCE: &str = "Session expired or invalid. Next: run `reprise login --email <email> --state <state> --store-state <store_state>` to create a fresh session.json.";
pub const INCOMPLETE_SESSION_GUIDANCE: &str = "Session file is missing required fields (dsid or passwordToken). Next: run `reprise login --email <email> --state <state> --store-state <store_state>` to generate a valid session.";

pub const SESSION_EXPIRED_CODES: &[&str] = &[
    "2002", "2019", "2034", "2042", "2059", "5000", "5002", "9006", "9610", "-5000", "401",
];
pub const NON_EXPIRED_SERVICE_CODES: &[&str] =
    &["3058", "-29004", "-22947", "5113", "3077", "3046"];
/// Playback/authorization service codes describe content/storefront eligibility, never
/// an expired login session; a precheck must surface them as a clear error.
pub const PLAYBACK_AUTH_CODES: &[&str] = &["5113", "3077", "3046", "3006"];

pub const SUBSCRIPTION_STATUS_ENDPOINT: &str = "getSubscriptionStatusSrv";
pub const ACCOUNT_FLAGS_ENDPOINT: &str = "account-flags";

const SUB_ACTIVE_STATES: &[&str] =
    &["enabled", "active", "subscribed", "trial", "in_trial", "grace_period"];
const SUB_EXPIRED_STATES: &[&str] = &["expired", "lapsed", "billing_retry_expired"];
const SUB_INACTIVE_STATES: &[&str] = &[
    "disabled",
    "inactive",
    "none",
    "not_subscribed",
    "notsubscribed",
    "unsubscribed",
    "canceled",
    "cancelled",
    "revoked",
    "suspended",
];

const SAFE_ACCOUNT_FLAG_KEYS: &[&str] = &[
    "isDisabledAccount",
    "isRestrictedAccount",
    "isInBadCredit",
    "isInRestrictedRegion",
    "isManagedAccount",
    "underThirteen",
    "hasAgreedToTerms",
    "isInFamily",
    "hasSubscriptionFamilySharingEnabled",
];

const RESTRICTED_ACCOUNT_FLAG_LABELS: &[(&str, &str)] = &[
    ("isDisabledAccount", "account disabled"),
    ("isRestrictedAccount", "account restricted"),
    ("isInBadCredit", "account billing/payment issue"),
    ("isInRestrictedRegion", "account in restricted region"),
];

const SAFE_MUSIC_SUB_KEYS: &[&str] = &[
    "status",
    "reason",
    "expirationDate",
    "isAutoRenewEnabled",
    "isInFreeTrial",
    "isInFreePeriod",
    "isFamilySubscription",
    "isPurchaser",
    "isActive",
    "isSubscribed",
    "active",
    "subscribed",
];

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

fn now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// Expand a leading `~` to the user's home directory (mirrors `Path.expanduser`).
pub(crate) fn expanduser(path: &str) -> PathBuf {
    if path == "~" {
        if let Ok(home) = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")) {
            return PathBuf::from(home);
        }
        return PathBuf::from(path);
    }
    if let Some(rest) = path.strip_prefix("~/") {
        if let Ok(home) = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")) {
            return PathBuf::from(home).join(rest);
        }
    }
    PathBuf::from(path)
}

/// `str(value)` for the subset of JSON values that appear in cookie/flag payloads.
fn json_to_string(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        other => other.to_string(),
    }
}

fn io_err(e: std::io::Error) -> Error {
    Error::new(e.to_string())
}

fn is_truthy(value: Option<&Value>) -> bool {
    match value {
        Some(Value::String(s)) => !s.trim().is_empty(),
        Some(other) => !json_to_string(other).trim().is_empty(),
        None => false,
    }
}

/// Mirror Python's `x or default` for optional string fields.
fn or_default(value: Option<&Value>, default: &str) -> String {
    match value {
        Some(v) if is_truthy(Some(v)) => json_to_string(v),
        _ => default.to_string(),
    }
}

fn contains_str(haystack: &[&str], needle: &str) -> bool {
    haystack.iter().any(|c| *c == needle)
}

/// Find the first `HTTP <3 digits>` token (case-insensitive), mirroring hiro's
/// `_HTTP_STATUS_RE = re.compile(r"\bHTTP\s+(\d{3})\b", re.IGNORECASE)`.
fn find_http_status(message: &str) -> Option<i64> {
    let bytes = message.as_bytes();
    let mut i = 0;
    while i + 4 <= bytes.len() {
        if bytes[i..i + 4].eq_ignore_ascii_case(b"http") {
            let before_ok = i == 0
                || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
            if before_ok {
                let mut j = i + 4;
                while j < bytes.len() && (bytes[j] == b' ' || bytes[j] == b'\t' || bytes[j] == b'\n' || bytes[j] == b'\r')
                {
                    j += 1;
                }
                if j + 3 <= bytes.len()
                    && bytes[j].is_ascii_digit()
                    && bytes[j + 1].is_ascii_digit()
                    && bytes[j + 2].is_ascii_digit()
                {
                    let status = (bytes[j] - b'0') as i64 * 100
                        + (bytes[j + 1] - b'0') as i64 * 10
                        + (bytes[j + 2] - b'0') as i64;
                    let after_ok = j + 3 == bytes.len()
                        || !(bytes[j + 3].is_ascii_alphanumeric() || bytes[j + 3] == b'_');
                    if after_ok {
                        return Some(status);
                    }
                }
            }
        }
        i += 1;
    }
    None
}

/// Atomically write `text` to `target` (temp file in the same dir + rename), mirroring
/// hiro's `tempfile.mkstemp` + `os.replace`.
pub fn atomic_write_text(target: &Path, text: &str) -> Result<()> {
    if let Some(parent) = target.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(io_err)?;
        }
    }
    let file_name = target
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "session".to_string());
    let tmp = target
        .parent()
        .unwrap_or(Path::new("."))
        .join(format!(".session-{}-{}.tmp", file_name, std::process::id()));
    let mut handle = fs::File::create(&tmp).map_err(io_err)?;
    handle.write_all(text.as_bytes()).map_err(io_err)?;
    handle.flush().map_err(io_err)?;
    drop(handle);
    match fs::rename(&tmp, target) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            Err(Error::new(format!("{}: {}", tmp.display(), e)))
        }
    }
}

fn json_to_pretty_text(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
}

// ---------------------------------------------------------------------------
// Cookie normalization
// ---------------------------------------------------------------------------

/// Resolve the default flat run-session path alongside an output target.
pub fn session_path_for(out: &str) -> PathBuf {
    let target = Path::new(out);
    if target.file_name().and_then(|n| n.to_str()) == Some(DEFAULT_SESSION_FILENAME) {
        return target.to_path_buf();
    }
    match target.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.join(DEFAULT_SESSION_FILENAME),
        _ => PathBuf::from(DEFAULT_SESSION_FILENAME),
    }
}

/// Normalize CookieJar list, list[dict], {list: [...]}, or {name: value} into cookie dicts.
pub fn normalize_cookies(raw: &Value) -> Result<Vec<Value>> {
    let mut normalized: Vec<Value> = Vec::new();
    let source: &[Value];
    match raw {
        Value::Null => return Ok(normalized),
        Value::Array(arr) => source = arr,
        Value::Object(map) => match map.get("list") {
            Some(Value::Array(arr)) => source = arr,
            _ => {
                for (key, value) in map {
                    if key.is_empty() {
                        continue;
                    }
                    let mut entry = Map::new();
                    entry.insert("name".into(), Value::String(key.clone()));
                    entry.insert(
                        "value".into(),
                        Value::String(match value {
                            Value::Null => String::new(),
                            other => json_to_string(other),
                        }),
                    );
                    entry.insert("domain".into(), Value::String(DEFAULT_COOKIE_DOMAIN.into()));
                    entry.insert("path".into(), Value::String("/".into()));
                    entry.insert("expires".into(), Value::Null);
                    normalized.push(Value::Object(entry));
                }
                return Ok(normalized);
            }
        },
        _ => return Ok(normalized),
    }
    for item in source {
        let obj = match item {
            Value::Object(m) => m,
            _ => continue,
        };
        let name = match obj.get("name") {
            Some(Value::String(s)) if !s.is_empty() => s.clone(),
            _ => continue,
        };
        let value = match obj.get("value") {
            None | Some(Value::Null) => String::new(),
            Some(v) => json_to_string(v),
        };
        let domain = match obj.get("domain") {
            Some(Value::String(s)) if !s.is_empty() => s.clone(),
            _ => DEFAULT_COOKIE_DOMAIN.to_string(),
        };
        let path = match obj.get("path") {
            Some(Value::String(s)) if !s.is_empty() => s.clone(),
            _ => "/".to_string(),
        };
        let expires = obj.get("expires").cloned().unwrap_or(Value::Null);
        let mut entry = Map::new();
        entry.insert("name".into(), Value::String(name));
        entry.insert("value".into(), Value::String(value));
        entry.insert("domain".into(), Value::String(domain));
        entry.insert("path".into(), Value::String(path));
        entry.insert("expires".into(), expires);
        normalized.push(Value::Object(entry));
    }
    Ok(normalized)
}

// ---------------------------------------------------------------------------
// AMP token extraction
// ---------------------------------------------------------------------------

/// Extract optional cached AMP token fields from a session dict.
pub fn extract_session_amp_tokens(data: &Value) -> Value {
    let (raw_mut, raw_api, raw_exp, raw_acq) = match data {
        Value::Object(map) => {
            let raw_mut = map
                .get("mediaUserToken")
                .filter(|v| is_truthy(Some(*v)))
                .or_else(|| map.get("media_user_token"))
                .cloned()
                .unwrap_or(Value::Null);
            let raw_api = map
                .get("apiToken")
                .filter(|v| is_truthy(Some(*v)))
                .or_else(|| map.get("api_token"))
                .cloned()
                .unwrap_or(Value::Null);
            let raw_exp = map
                .get("apiTokenExpiresAt")
                .or_else(|| map.get("api_token_expires_at"))
                .cloned()
                .unwrap_or(Value::Null);
            let raw_acq = map
                .get("mediaUserTokenAcquiredAt")
                .or_else(|| map.get("media_user_token_acquired_at"))
                .cloned()
                .unwrap_or(Value::Null);
            (raw_mut, raw_api, raw_exp, raw_acq)
        }
        _ => (Value::Null, Value::Null, Value::Null, Value::Null),
    };
    let media_token = match &raw_mut {
        Value::String(s) if !s.trim().is_empty() => s.trim().to_string(),
        _ => String::new(),
    };
    let api_tok = match &raw_api {
        Value::String(s) if !s.trim().is_empty() => s.trim().to_string(),
        _ => String::new(),
    };
    let exp = match &raw_exp {
        Value::Number(n) => {
            let f = n.as_f64().unwrap_or(0.0);
            if f > 0.0 {
                Some(f)
            } else {
                None
            }
        }
        _ => None,
    };
    let acq = match &raw_acq {
        Value::Number(n) => {
            let f = n.as_f64().unwrap_or(0.0);
            if f > 0.0 {
                Some(f)
            } else {
                None
            }
        }
        _ => None,
    };
    let mut out = Map::new();
    out.insert("media_user_token".into(), Value::String(media_token));
    out.insert("api_token".into(), Value::String(api_tok));
    out.insert(
        "api_token_expires_at".into(),
        match exp {
            Some(f) => json!(f),
            None => Value::Null,
        },
    );
    out.insert(
        "acquired_at".into(),
        match acq {
            Some(f) => json!(f),
            None => Value::Null,
        },
    );
    Value::Object(out)
}

/// Read cached AMP token fields from a session JSON file (empty defaults on miss).
pub fn read_session_amp_tokens(path: &str) -> Result<Value> {
    let target = expanduser(path);
    if !target.is_file() {
        return Ok(extract_session_amp_tokens(&Value::Object(Map::new())));
    }
    let text = fs::read_to_string(&target).map_err(io_err)?;
    let raw: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    let dict = match raw {
        Value::Object(m) => Value::Object(m),
        _ => Value::Object(Map::new()),
    };
    Ok(extract_session_amp_tokens(&dict))
}

/// Atomically cache AMP lyrics tokens into an existing session JSON file.
#[allow(clippy::too_many_arguments)]
pub fn update_session_amp_tokens(
    path: &str,
    media_user_token: &str,
    api_token: Option<&str>,
    api_token_expires_at: Option<f64>,
    acquired_at: Option<f64>,
) -> Result<Option<PathBuf>> {
    let target = expanduser(path);
    if !target.is_file() {
        return Ok(None);
    }
    let text = fs::read_to_string(&target).map_err(io_err)?;
    let raw: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    let mut updated = match raw {
        Value::Object(m) => m,
        _ => return Ok(None),
    };
    if !media_user_token.trim().is_empty() {
        updated.insert("mediaUserToken".into(), Value::String(media_user_token.trim().to_string()));
    }
    if let Some(tok) = api_token {
        if !tok.trim().is_empty() {
            updated.insert("apiToken".into(), Value::String(tok.trim().to_string()));
        }
    }
    if let Some(exp) = api_token_expires_at {
        updated.insert("apiTokenExpiresAt".into(), json!(exp));
    }
    if let Some(acq) = acquired_at {
        updated.insert("mediaUserTokenAcquiredAt".into(), json!(acq));
    }
    let text = json_to_pretty_text(&Value::Object(updated));
    atomic_write_text(&target, &text)?;
    Ok(Some(target))
}

// ---------------------------------------------------------------------------
// Run-session build / store-session conversion
// ---------------------------------------------------------------------------

/// Overrides for [`build_run_session`].
#[derive(Default)]
pub struct RunSessionOverrides<'a> {
    pub guid: &'a str,
    pub machine_id: &'a str,
    pub user_agent: &'a str,
    pub storefront: &'a str,
}

/// Build a flat session payload consumable directly by `hiro run --session`.
pub fn build_run_session(session: &Value, overrides: &RunSessionOverrides) -> Result<Value> {
    let map = session.as_object().ok_or_else(|| Error::new("store session must be a JSON object"))?;

    let raw_account = map.get("account").filter(|v| v.is_object());
    let account = raw_account.cloned().unwrap_or_else(|| Value::Object(Map::new()));
    let account_map = account.as_object().cloned().unwrap_or_default();

    let dsid = {
        let dsid_val = map
            .get("dsid")
            .filter(|v| **v != Value::Null)
            .or_else(|| account_map.get("dsPersonId"))
            .cloned()
            .unwrap_or(Value::String(String::new()));
        json_to_string(&dsid_val)
    };
    let password_token = {
        let token = map
            .get("passwordToken")
            .filter(|v| is_truthy(Some(*v)))
            .or_else(|| map.get("password_token").filter(|v| is_truthy(Some(*v))))
            .or_else(|| account_map.get("passwordToken").filter(|v| is_truthy(Some(*v))));
        match token {
            Some(v) => json_to_string(v),
            None => String::new(),
        }
    };
    let resolved_storefront = if !overrides.storefront.is_empty() {
        overrides.storefront.to_string()
    } else {
        or_default(map.get("storefront"), DEFAULT_STOREFRONT)
    };
    let resolved_ua = if !overrides.user_agent.is_empty() {
        overrides.user_agent.to_string()
    } else {
        let v = map
            .get("userAgent")
            .filter(|v| is_truthy(Some(*v)))
            .or_else(|| map.get("user_agent").filter(|v| is_truthy(Some(*v))));
        match v {
            Some(v) => json_to_string(v),
            None => DEFAULT_AGENT.to_string(),
        }
    };
    let resolved_guid = if !overrides.guid.is_empty() {
        overrides.guid.to_string()
    } else {
        or_default(map.get("guid"), "")
    };
    let resolved_mid = if !overrides.machine_id.is_empty() {
        overrides.machine_id.to_string()
    } else {
        let v = map
            .get("machine_id")
            .filter(|v| is_truthy(Some(*v)))
            .or_else(|| map.get("machineId").filter(|v| is_truthy(Some(*v))));
        match v {
            Some(v) => json_to_string(v),
            None => String::new(),
        }
    };
    let cookies = normalize_cookies(map.get("cookies").unwrap_or(&Value::Null))?;
    let raw_sub_status = map
        .get("subscriptionStatus")
        .filter(|v| **v != Value::Null)
        .cloned()
        .unwrap_or_else(|| account_map.get("subscriptionStatus").cloned().unwrap_or(Value::Null));
    let raw_account_flags = map
        .get("accountFlags")
        .filter(|v| **v != Value::Null)
        .cloned()
        .unwrap_or_else(|| account_map.get("accountFlags").cloned().unwrap_or(Value::Null));

    if dsid.trim().is_empty() {
        return Err(Error::new("store session is missing dsid"));
    }
    if password_token.trim().is_empty() {
        return Err(Error::new("store session is missing passwordToken"));
    }

    let mut payload = Map::new();
    payload.insert("dsid".into(), Value::String(dsid));
    payload.insert("passwordToken".into(), Value::String(password_token));
    payload.insert("storefront".into(), Value::String(resolved_storefront));
    payload.insert("cookies".into(), Value::Array(cookies));
    payload.insert("userAgent".into(), Value::String(resolved_ua));
    if !resolved_guid.is_empty() {
        payload.insert("guid".into(), Value::String(resolved_guid));
    }
    if !resolved_mid.is_empty() {
        payload.insert("machine_id".into(), Value::String(resolved_mid));
    }
    let sanitized_sub = sanitize_subscription_status(&raw_sub_status);
    if as_object_len(&sanitized_sub) > 0 {
        payload.insert("subscriptionStatus".into(), sanitized_sub);
    }
    let sanitized_flags = sanitize_account_flags(&raw_account_flags);
    if as_object_len(&sanitized_flags) > 0 {
        payload.insert("accountFlags".into(), sanitized_flags);
    }
    let amp_tokens = extract_session_amp_tokens(session);
    if is_truthy(amp_tokens.get("media_user_token")) {
        payload.insert(
            "mediaUserToken".into(),
            amp_tokens.get("media_user_token").cloned().unwrap_or(Value::Null),
        );
    }
    if is_truthy(amp_tokens.get("api_token")) {
        payload.insert(
            "apiToken".into(),
            amp_tokens.get("api_token").cloned().unwrap_or(Value::Null),
        );
    }
    if amp_tokens.get("api_token_expires_at") != Some(&Value::Null) {
        payload.insert(
            "apiTokenExpiresAt".into(),
            amp_tokens.get("api_token_expires_at").cloned().unwrap_or(Value::Null),
        );
    }
    if amp_tokens.get("acquired_at") != Some(&Value::Null) {
        payload.insert(
            "mediaUserTokenAcquiredAt".into(),
            amp_tokens.get("acquired_at").cloned().unwrap_or(Value::Null),
        );
    }
    Ok(Value::Object(payload))
}

fn as_object_len(value: &Value) -> usize {
    match value {
        Value::Object(m) => m.len(),
        _ => 0,
    }
}

/// Convert flat or nested session JSON into the `StoreSession::from_dict` shape.
pub fn to_store_session_dict(
    data: &Value,
    default_agent: &str,
    default_storefront: &str,
) -> Result<Value> {
    let map = data
        .as_object()
        .ok_or_else(|| Error::new("store session file must contain a JSON object"))?;
    if map.contains_key("account") {
        let mut normalized = map.clone();
        normalized.insert(
            "cookies".into(),
            Value::Array(normalize_cookies(map.get("cookies").unwrap_or(&Value::Null))?),
        );
        return Ok(Value::Object(normalized));
    }
    let has_dsid_keys = map.contains_key("dsid")
        || map.contains_key("passwordToken")
        || map.contains_key("password_token");
    if has_dsid_keys {
        let mut account = Map::new();
        if let Some(dsid) = map.get("dsid").filter(|v| **v != Value::Null) {
            account.insert("dsPersonId".into(), Value::String(json_to_string(dsid)));
        }
        let token = map
            .get("passwordToken")
            .filter(|v| **v != Value::Null)
            .or_else(|| map.get("password_token").filter(|v| **v != Value::Null));
        if let Some(token) = token {
            account.insert("passwordToken".into(), Value::String(json_to_string(token)));
        }
        if let Some(sub) = map.get("subscriptionStatus").filter(|v| v.is_object()) {
            account.insert("subscriptionStatus".into(), sub.clone());
        }
        if let Some(flags) = map.get("accountFlags").filter(|v| v.is_object()) {
            account.insert("accountFlags".into(), flags.clone());
        }
        let mut out = Map::new();
        out.insert("guid".into(), Value::String(or_default(map.get("guid"), "")));
        out.insert(
            "user_agent".into(),
            Value::String(
                map.get("user_agent")
                    .filter(|v| is_truthy(Some(*v)))
                    .or_else(|| map.get("userAgent").filter(|v| is_truthy(Some(*v))))
                    .map(json_to_string)
                    .unwrap_or_else(|| default_agent.to_string()),
            ),
        );
        out.insert(
            "machine_id".into(),
            Value::String(
                map.get("machine_id")
                    .filter(|v| is_truthy(Some(*v)))
                    .or_else(|| map.get("machineId").filter(|v| is_truthy(Some(*v))))
                    .map(json_to_string)
                    .unwrap_or_default(),
            ),
        );
        out.insert(
            "storefront".into(),
            Value::String(or_default(map.get("storefront"), default_storefront)),
        );
        out.insert(
            "cookies".into(),
            Value::Array(normalize_cookies(map.get("cookies").unwrap_or(&Value::Null))?),
        );
        out.insert("account".into(), Value::Object(account));
        return Ok(Value::Object(out));
    }
    Ok(data.clone())
}

/// Read a flat or nested session JSON file and normalize it for `StoreSession::from_dict`.
pub fn read_run_session_dict(
    path: &str,
    default_agent: &str,
    default_storefront: &str,
) -> Result<Value> {
    let target = expanduser(path);
    if !target.exists() {
        return Err(Error::new(format!("missing store state: {}", target.display())));
    }
    let text = fs::read_to_string(&target).map_err(io_err)?;
    let data: Value = serde_json::from_str(&text)
        .map_err(|e| Error::new(format!("invalid store session file {}: {}", target.display(), e)))?;
    to_store_session_dict(&data, default_agent, default_storefront)
}

/// Atomically write a flat run-compatible session JSON file.
pub fn write_run_session(
    path: &str,
    session: &Value,
    overrides: &RunSessionOverrides,
) -> Result<PathBuf> {
    let target = expanduser(path);
    let payload = build_run_session(session, overrides)?;
    let text = json_to_pretty_text(&payload);
    atomic_write_text(&target, &text)?;
    Ok(target)
}

// ---------------------------------------------------------------------------
// GUID shape / session target / summary
// ---------------------------------------------------------------------------

fn is_hex12(value: &str) -> bool {
    value.len() == 12 && value.chars().all(|c| c.is_ascii_hexdigit())
}

fn is_uuid36(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    let hex_at = |i: usize| bytes[i].is_ascii_hexdigit();
    // 8-4-4-4-12 with dashes at 8,13,18,23
    bytes[8] == b'-' && bytes[13] == b'-' && bytes[18] == b'-' && bytes[23] == b'-'
        && [0, 1, 2, 3, 4, 5, 6, 7, 9, 10, 11, 12, 14, 15, 16, 17, 19, 20, 21, 22, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35]
            .iter()
            .all(|&i| hex_at(i))
}

/// Classify GUID/device identifier shape without exposing its value.
pub fn classify_guid_shape(value: Option<&str>) -> String {
    let value = value.unwrap_or("");
    if value.is_empty() {
        return "absent".to_string();
    }
    if value.len() == GUID_LEN && value.matches('.').count() == 5 {
        return "wrapper-111".to_string();
    }
    if value.len() == STORE_GUID_LEN && is_hex12(value) {
        return "store-12hex".to_string();
    }
    if value.len() == DEVICE_ID_LEN && is_uuid36(value) {
        return "device-id-36".to_string();
    }
    format!("unknown(len={})", value.len())
}

/// Return non-secret GUID shape metadata.
pub fn describe_guid(value: Option<&str>) -> Value {
    let raw = value.unwrap_or("").trim().to_string();
    let mut out = Map::new();
    out.insert("present".into(), json!(!raw.is_empty()));
    out.insert("length".into(), json!(raw.len()));
    out.insert("shape".into(), Value::String(classify_guid_shape(Some(&raw))));
    Value::Object(out)
}

/// Resolve target session.json path from positional arg, --session, or --state.
pub fn resolve_session_target(
    path: Option<&str>,
    session: Option<&str>,
    state: &str,
) -> Result<PathBuf> {
    if path.is_some() && session.is_some() {
        return Err(Error::new("provide either positional path or --session, not both"));
    }
    if let Some(session) = session {
        return Ok(expanduser(session));
    }
    if let Some(path) = path {
        let candidate = expanduser(path);
        if candidate.is_dir() {
            return Ok(candidate.join(DEFAULT_SESSION_FILENAME));
        }
        return Ok(candidate);
    }
    Ok(expanduser(state).join(DEFAULT_SESSION_FILENAME))
}

/// Summarize a local session JSON file with zero credential values.
pub fn summarize_session_file(path: &str, now: Option<f64>) -> Result<Value> {
    let target = expanduser(path);
    if !target.exists() {
        return Err(Error::new(format!(
            "Store session file does not exist: {}. Next: run `reprise login` to generate session.json.",
            target.display()
        )));
    }
    if target.is_dir() {
        return Err(Error::new(format!(
            "store session path is a directory, expected a file: {}",
            target.display()
        )));
    }
    let text = fs::read_to_string(&target).map_err(io_err)?;
    let raw: Value = serde_json::from_str(&text)
        .map_err(|e| Error::new(format!("invalid store session file {}: {}", target.display(), e)))?;
    let map = raw
        .as_object()
        .ok_or_else(|| Error::new("store session file must contain a JSON object"))?;

    let (session_format, dsid, password_token) = if map.contains_key("account") {
        let account = map.get("account").filter(|v| v.is_object()).cloned().unwrap_or(Value::Object(Map::new()));
        let account_map = account.as_object().cloned().unwrap_or_default();
        (
            "store",
            account_map.get("dsPersonId").cloned().unwrap_or(Value::String(String::new())),
            account_map.get("passwordToken").cloned().unwrap_or(Value::String(String::new())),
        )
    } else if map.contains_key("dsid") || map.contains_key("passwordToken") || map.contains_key("password_token") {
        let dsid = map.get("dsid").cloned().unwrap_or(Value::String(String::new()));
        let password_token = map
            .get("passwordToken")
            .filter(|v| **v != Value::Null)
            .cloned()
            .unwrap_or_else(|| map.get("password_token").cloned().unwrap_or(Value::String(String::new())));
        ("flat", dsid, password_token)
    } else {
        ("unknown", Value::String(String::new()), Value::String(String::new()))
    };

    let guid = or_default(map.get("guid"), "");
    let machine_id = {
        let v = map
            .get("machine_id")
            .filter(|v| is_truthy(Some(*v)))
            .or_else(|| map.get("machineId").filter(|v| is_truthy(Some(*v))));
        match v {
            Some(v) => json_to_string(v),
            None => String::new(),
        }
    };
    let storefront = or_default(map.get("storefront"), DEFAULT_STOREFRONT);
    let user_agent = {
        let v = map
            .get("userAgent")
            .filter(|v| is_truthy(Some(*v)))
            .or_else(|| map.get("user_agent").filter(|v| is_truthy(Some(*v))));
        match v {
            Some(v) => json_to_string(v),
            None => DEFAULT_AGENT.to_string(),
        }
    };
    let raw_cookies = if map.contains_key("cookies") {
        map.get("cookies").cloned().unwrap_or(Value::Null)
    } else {
        map.get("cookie").cloned().unwrap_or(Value::Null)
    };
    let cookies = normalize_cookies(&raw_cookies)?;

    let current_time = now.unwrap_or_else(now_secs);
    let mut domains: BTreeSet<String> = BTreeSet::new();
    let mut expired_count = 0usize;
    for item in &cookies {
        let domain = item.get("domain").and_then(|d| d.as_str()).unwrap_or("").trim().to_string();
        if !domain.is_empty() {
            domains.insert(domain);
        }
        if let Some(expires) = item.get("expires").and_then(|e| e.as_f64()) {
            if expires <= current_time {
                expired_count += 1;
            }
        }
    }

    let has_dsid = !json_to_string(&dsid).trim().is_empty();
    let has_password_token = !json_to_string(&password_token).trim().is_empty();
    let has_machine_id = !machine_id.trim().is_empty();
    let cookie_count = cookies.len();
    let ready = has_dsid && (has_password_token || cookie_count > 0);

    let amp = extract_session_amp_tokens(&raw);
    let mut out = Map::new();
    out.insert("path".into(), Value::String(target.to_string_lossy().to_string()));
    out.insert("exists".into(), json!(true));
    out.insert("format".into(), Value::String(session_format.to_string()));
    out.insert("ready".into(), json!(ready));
    out.insert("storefront".into(), Value::String(storefront));
    out.insert("user_agent".into(), Value::String(user_agent));
    out.insert("guid".into(), describe_guid(Some(&guid)));
    out.insert("has_dsid".into(), json!(has_dsid));
    out.insert("has_password_token".into(), json!(has_password_token));
    out.insert("has_machine_id".into(), json!(has_machine_id));
    let mut cookies_out = Map::new();
    cookies_out.insert("count".into(), json!(cookie_count));
    cookies_out.insert(
        "domains".into(),
        Value::Array(domains.into_iter().map(Value::String).collect()),
    );
    cookies_out.insert("expired_count".into(), json!(expired_count));
    out.insert("cookies".into(), Value::Object(cookies_out));
    out.insert(
        "subscription".into(),
        evaluate_subscription_status(Some(&raw), Some(current_time), Some("session")),
    );
    let mut amp_out = Map::new();
    amp_out.insert("has_media_user_token".into(), json!(is_truthy(amp.get("media_user_token"))));
    amp_out.insert("has_api_token".into(), json!(is_truthy(amp.get("api_token"))));
    amp_out.insert(
        "api_token_expires_at".into(),
        amp.get("api_token_expires_at").cloned().unwrap_or(Value::Null),
    );
    amp_out.insert("acquired_at".into(), amp.get("acquired_at").cloned().unwrap_or(Value::Null));
    out.insert("amp_tokens".into(), Value::Object(amp_out));
    Ok(Value::Object(out))
}

// ---------------------------------------------------------------------------
// Failure classification
// ---------------------------------------------------------------------------

fn clean_code(value: &Value) -> String {
    match value {
        Value::Null | Value::Bool(_) => String::new(),
        other => json_to_string(other).trim().to_string(),
    }
}

/// Return the non-zero service/status codes carried by a store document.
pub fn doc_service_codes(doc: &Value) -> Vec<String> {
    let map = match doc.as_object() {
        Some(m) => m,
        None => return Vec::new(),
    };
    let mut codes = Vec::new();
    for key in ["failureType", "errorCode", "status"] {
        let code = clean_code(map.get(key).unwrap_or(&Value::Null));
        if !code.is_empty() && code != "0" && !codes.contains(&code) {
            codes.push(code);
        }
    }
    codes
}

/// Return a clear playback/authorization refusal reason for a known service code.
pub fn playback_authorization_reason(code: &str, source: Option<&str>) -> String {
    let label = match code {
        "5113" => "FairPlay subscription keybag/sbsync refresh refused",
        "3077" => "playback asset unavailable for this account or storefront",
        "3046" => "item playback not permitted in this storefront/region",
        "3006" => "account authorization refused for playback",
        _ => "playback authorization refused",
    };
    let base = format!(
        "playback/authorization error (failure={}, source={}): {}",
        code,
        source.unwrap_or("none"),
        label
    );
    let hint = service_error_hint(&[code]);
    if hint.is_empty() {
        base
    } else {
        format!("{} - {}", base, hint)
    }
}

/// Classify whether an HTTP status, store document, or error indicates an expired session.
pub fn classify_session_failure(
    doc: Option<&Value>,
    http_status: Option<i64>,
    error: Option<&Error>,
) -> Option<Value> {
    if let Some(status) = http_status {
        if status == 401 || status == 403 {
            let mut out = Map::new();
            out.insert("expired".into(), json!(true));
            out.insert("reason".into(), Value::String(format!("HTTP {}", status)));
            out.insert("http_status".into(), json!(status));
            out.insert("failure_type".into(), Value::String(String::new()));
            out.insert("error_code".into(), Value::String(String::new()));
            return Some(Value::Object(out));
        }
    }

    if let Some(doc) = doc {
        let map = doc.as_object()?;
        let failure = clean_code(map.get("failureType").unwrap_or(&Value::Null));
        let error_code = clean_code(map.get("errorCode").unwrap_or(&Value::Null));
        let doc_status = clean_code(map.get("status").unwrap_or(&Value::Null));
        let codes: Vec<String> = [failure.as_str(), error_code.as_str(), doc_status.as_str()]
            .iter()
            .filter(|c| !c.is_empty())
            .map(|s| s.to_string())
            .collect();
        if codes.iter().any(|c| contains_str(NON_EXPIRED_SERVICE_CODES, c)) {
            return None;
        }
        if codes.iter().any(|c| contains_str(SESSION_EXPIRED_CODES, c)) {
            let f_disp = if failure.is_empty() { "-" } else { &failure };
            let e_disp = if error_code.is_empty() { "-" } else { &error_code };
            let mut out = Map::new();
            out.insert("expired".into(), json!(true));
            out.insert(
                "reason".into(),
                Value::String(format!(
                    "store rejected session (failure={}, errorCode={})",
                    f_disp, e_disp
                )),
            );
            out.insert(
                "http_status".into(),
                match http_status {
                    Some(s) => json!(s),
                    None => Value::Null,
                },
            );
            out.insert("failure_type".into(), Value::String(failure));
            out.insert("error_code".into(), Value::String(error_code));
            return Some(Value::Object(out));
        }
    }

    if let Some(error) = error {
        let message = error.to_string();
        let lowered = message.to_lowercase();
        if lowered.contains("fps certificate") {
            return None;
        }
        // hiro reads an optional `.detail` dict off the exception; reprised errors are
        // plain strings, so only the message-embedded codes/status are inspected here.
        if let Some(status) = find_http_status(&message) {
            if status == 401 || status == 403 {
                let mut out = Map::new();
                out.insert("expired".into(), json!(true));
                out.insert("reason".into(), Value::String(format!("HTTP {}", status)));
                out.insert("http_status".into(), json!(status));
                out.insert("failure_type".into(), Value::String(String::new()));
                out.insert("error_code".into(), Value::String(String::new()));
                return Some(Value::Object(out));
            }
        }
    }
    None
}

/// Build a copy-pasteable, credential-free `reprise login` command for relogin guidance.
pub fn build_relogin_command(
    state: &str,
    store_state: Option<&str>,
    session_path: Option<&str>,
) -> String {
    let mut parts = vec![
        "reprise login --email <email>".to_string(),
        format!("--state {}", state),
    ];
    let effective_store = store_state.unwrap_or(state);
    parts.push(format!("--store-state {}", effective_store));
    if let Some(session_path) = session_path {
        parts.push(format!("--session-out {}", session_path));
    }
    parts.join(" ")
}

/// Format clear diagnosis and one-line relogin guidance when a session expires mid-run.
pub fn format_session_expired_guidance(
    failure_info: &Value,
    readiness: &Value,
    relogin_requested: bool,
) -> String {
    let reason = failure_info
        .get("reason")
        .filter(|v| is_truthy(Some(*v)))
        .map(json_to_string)
        .unwrap_or_else(|| "session expired".to_string());
    let command = readiness
        .get("command")
        .filter(|v| is_truthy(Some(*v)))
        .map(json_to_string)
        .unwrap_or_else(|| RELOGIN_GUIDANCE.to_string());
    let has_store_profile = readiness.get("has_store_profile").and_then(|v| v.as_bool()).unwrap_or(false);
    if !has_store_profile {
        let detail = readiness
            .get("store_profile_error")
            .filter(|v| is_truthy(Some(*v)))
            .map(json_to_string)
            .unwrap_or_else(|| "missing valid store device profile".to_string());
        return format!(
            "Session expired ({reason}) and no reusable store device profile was found ({detail}). \
Next: prepare a store profile with `reprise device new` or `reprise device import`, then run \
`{command}` to sign in again."
        );
    }
    if relogin_requested {
        let mut missing_parts: Vec<String> = Vec::new();
        let has_email = readiness.get("has_email").and_then(|v| v.as_bool()).unwrap_or(false);
        if !has_email {
            missing_parts.push("--email <email>".to_string());
        }
        let has_password_source = readiness
            .get("has_password_source")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if !has_password_source {
            let pw_err = readiness.get("password_file_error").filter(|v| is_truthy(Some(*v)));
            match pw_err {
                Some(e) => missing_parts.push(json_to_string(e)),
                None => missing_parts
                    .push("--password-file <path> (or interactive password prompt)".to_string()),
            }
        }
        let missing_desc = if missing_parts.is_empty() {
            "credentials".to_string()
        } else {
            missing_parts.join(", ")
        };
        return format!(
            "Session expired ({reason}); --relogin is enabled but required credentials are missing ({missing_desc}). \
Next: supply the missing option(s) and retry, or run `{command}` manually (passwords are never cached)."
        );
    }
    format!(
        "Session expired ({reason}); a usable store device profile is available. \
Next: run `{command}` to sign in again, or pass \
`--relogin --email <email> --password-file <path>` (or enter the password interactively) to `hiro run`."
    )
}

// ---------------------------------------------------------------------------
// Subscription / account-flag evaluation
// ---------------------------------------------------------------------------

/// Extract only non-sensitive boolean account-availability flags.
fn sanitize_account_flags(raw: &Value) -> Value {
    let map = match raw.as_object() {
        Some(m) => m,
        None => return Value::Object(Map::new()),
    };
    let mut out = Map::new();
    for key in SAFE_ACCOUNT_FLAG_KEYS {
        if let Some(Value::Bool(b)) = map.get(*key) {
            out.insert((*key).to_string(), json!(b));
        }
    }
    Value::Object(out)
}

/// Retain only credential-free subscription status fields suitable for session.json.
fn sanitize_subscription_status(raw: &Value) -> Value {
    let map = match raw.as_object() {
        Some(m) => m,
        None => return Value::Object(Map::new()),
    };
    let mut out = Map::new();
    if let Some(top_status) = map.get("status") {
        match top_status {
            Value::String(_) | Value::Number(_) => {
                out.insert("status".into(), top_status.clone());
            }
            _ => {}
        }
    }
    for key in [
        "isSubscribed",
        "isActive",
        "active",
        "subscribed",
        "isFamilySubscription",
        "isPurchaser",
    ] {
        if let Value::Bool(b) = map.get(key).unwrap_or(&Value::Null) {
            out.insert((*key).to_string(), json!(b));
        }
    }
    if let Some(exp) = map.get("expirationDate").filter(|v| **v != Value::Null) {
        if let Some(sec) = parse_epoch_seconds(exp) {
            out.insert("expirationDate".into(), json!((sec * 1000.0).round() as i64));
        }
    }
    if let Some(music_block) = map.get("music").filter(|v| v.is_object()) {
        let music_map = music_block.as_object().unwrap();
        let mut clean_music = Map::new();
        for key in SAFE_MUSIC_SUB_KEYS {
            let val = match music_map.get(*key) {
                Some(v) if *v != Value::Null => v,
                _ => continue,
            };
            match val {
                Value::Bool(_) | Value::Number(_) => {
                    clean_music.insert((*key).to_string(), val.clone());
                }
                Value::String(s) if s.len() <= 64 && !s.contains('@') => {
                    clean_music.insert((*key).to_string(), val.clone());
                }
                _ => {}
            }
        }
        if !clean_music.is_empty() {
            out.insert("music".into(), Value::Object(clean_music));
        }
    }
    if let Some(family) = map.get("family").filter(|v| v.is_object()) {
        if let Some(Value::Bool(has)) = family.get("hasFamily") {
            let mut fam = Map::new();
            fam.insert("hasFamily".into(), json!(has));
            out.insert("family".into(), Value::Object(fam));
        }
    }
    if let Some(Value::Array(terms)) = map.get("terms") {
        let mut clean_terms = Vec::new();
        for item in terms.iter().take(4) {
            let item_map = match item.as_object() {
                Some(m) => m,
                None => continue,
            };
            let mut entry = Map::new();
            if let Value::String(t) = item_map.get("type").unwrap_or(&Value::Null) {
                if t.len() <= 32 {
                    entry.insert("type".into(), Value::String(t.clone()));
                }
            }
            for num_key in ["agreedToTerms", "latestTerms"] {
                if let Value::Number(_) = item_map.get(num_key).unwrap_or(&Value::Null) {
                    entry.insert(num_key.to_string(), item_map.get(num_key).unwrap().clone());
                }
            }
            if !entry.is_empty() {
                clean_terms.push(Value::Object(entry));
            }
        }
        if !clean_terms.is_empty() {
            out.insert("terms".into(), Value::Array(clean_terms));
        }
    }
    Value::Object(out)
}

pub fn parse_epoch_seconds(value: &Value) -> Option<f64> {
    let num = match value {
        Value::Null | Value::Bool(_) => return None,
        Value::Number(n) => n.as_f64()?,
        Value::String(s) => {
            let text = s.trim();
            if text.is_empty() {
                return None;
            }
            text.parse::<f64>().ok()?
        }
        _ => return None,
    };
    if num <= 0.0 {
        return None;
    }
    // Store endpoints commonly report 13-digit epoch milliseconds.
    if num > 1e11 {
        return Some(num / 1000.0);
    }
    Some(num)
}

fn optional_bool_field(mapping: &Value, key: &str) -> Option<bool> {
    match mapping.get(key) {
        Some(Value::Bool(b)) => Some(*b),
        _ => None,
    }
}

/// Evaluate subscription and account-availability status from session/endpoint payloads.
pub fn evaluate_subscription_status(
    doc: Option<&Value>,
    now: Option<f64>,
    source: Option<&str>,
) -> Value {
    let current_time = now.unwrap_or_else(now_secs);
    let mut result = Map::new();
    result.insert("state".into(), Value::String("unknown".into()));
    result.insert("active".into(), Value::Null);
    result.insert("raw_status".into(), Value::Null);
    result.insert("expires_at".into(), Value::Null);
    result.insert("reason".into(), Value::Null);
    result.insert("source".into(), source.map(|s| Value::String(s.to_string())).unwrap_or(Value::Null));
    result.insert("is_family".into(), json!(false));

    let map = match doc.and_then(|d| d.as_object()) {
        Some(m) => m,
        None => return Value::Object(result),
    };

    let account_block = map
        .get("account")
        .filter(|v| v.is_object())
        .cloned()
        .unwrap_or_else(|| Value::Object(Map::new()));
    let account_map = account_block.as_object().cloned().unwrap_or_default();

    let mut flags = map.get("accountFlags").filter(|v| v.is_object()).cloned();
    if flags.is_none() {
        flags = account_map.get("accountFlags").filter(|v| v.is_object()).cloned();
    }
    if let Some(flags) = &flags {
        let flags_map = flags.as_object().unwrap();
        let mut flagged: Vec<String> = Vec::new();
        for (key, label) in RESTRICTED_ACCOUNT_FLAG_LABELS {
            if matches!(flags_map.get(*key), Some(Value::Bool(true))) {
                flagged.push(format!("{}({})", key, label));
            }
        }
        if !flagged.is_empty() {
            result.insert("state".into(), Value::String("restricted".into()));
            result.insert("active".into(), json!(false));
            result.insert("raw_status".into(), Value::String("restricted".into()));
            result.insert(
                "reason".into(),
                Value::String(format!("accountFlags restricted: {}", flagged.join(", "))),
            );
            return Value::Object(result);
        }
    }

    let mut sub_root = map
        .get("subscriptionStatus")
        .filter(|v| v.is_object())
        .cloned();
    if sub_root.is_none() {
        sub_root = account_map.get("subscriptionStatus").filter(|v| v.is_object()).cloned();
    }
    let sub_root = sub_root.unwrap_or_else(|| map.clone().into());

    let music_block = sub_root.get("music").filter(|v| v.is_object()).cloned();
    let candidate: &Value = music_block.as_ref().unwrap_or(&sub_root);

    let is_family = optional_bool_field(candidate, "isFamilySubscription") == Some(true)
        || optional_bool_field(&sub_root, "isFamilySubscription") == Some(true);
    let mut is_purchaser = optional_bool_field(candidate, "isPurchaser");
    if is_purchaser.is_none() && !std::ptr::eq(candidate, &sub_root) {
        is_purchaser = optional_bool_field(&sub_root, "isPurchaser");
    }
    if is_family {
        result.insert("is_family".into(), json!(true));
    }
    let trust_active_over_past_expiry = source == Some(SUBSCRIPTION_STATUS_ENDPOINT)
        || source == Some(ACCOUNT_FLAGS_ENDPOINT)
        || is_family
        || is_purchaser == Some(false);

    let mut expires_at = parse_epoch_seconds(candidate.get("expirationDate").unwrap_or(&Value::Null));
    if expires_at.is_none() && !std::ptr::eq(candidate, &sub_root) {
        expires_at = parse_epoch_seconds(sub_root.get("expirationDate").unwrap_or(&Value::Null));
    }
    result.insert(
        "expires_at".into(),
        match expires_at {
            Some(f) => json!(f),
            None => Value::Null,
        },
    );

    let raw_status_val = candidate.get("status").unwrap_or(&Value::Null);
    let raw_status = match raw_status_val {
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
        _ => None,
    };
    result.insert(
        "raw_status".into(),
        raw_status.clone().map(Value::String).unwrap_or(Value::Null),
    );
    let raw_reason = candidate.get("reason").unwrap_or(&Value::Null);
    let reason_text = match raw_reason {
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
        _ => None,
    };

    if let Some(raw_status) = &raw_status {
        let lowered = raw_status.to_lowercase();
        if contains_str(SUB_ACTIVE_STATES, &lowered) {
            if let Some(exp) = expires_at {
                if exp <= current_time {
                    if trust_active_over_past_expiry {
                        result.insert("expires_at".into(), Value::Null);
                    } else {
                        result.insert("state".into(), Value::String("expired".into()));
                        result.insert("active".into(), json!(false));
                        result.insert(
                            "reason".into(),
                            Value::String(reason_text.clone().unwrap_or_else(|| {
                                format!("subscription expired (status={})", raw_status)
                            })),
                        );
                        return Value::Object(result);
                    }
                }
            }
            result.insert("state".into(), Value::String("active".into()));
            result.insert("active".into(), json!(true));
            result.insert("reason".into(), reason_text.map(Value::String).unwrap_or(Value::Null));
            return Value::Object(result);
        }
        if contains_str(SUB_EXPIRED_STATES, &lowered) {
            result.insert("state".into(), Value::String("expired".into()));
            result.insert("active".into(), json!(false));
            result.insert(
                "reason".into(),
                Value::String(reason_text.unwrap_or_else(|| {
                    format!("subscription status={}", raw_status)
                })),
            );
            return Value::Object(result);
        }
        if contains_str(SUB_INACTIVE_STATES, &lowered) {
            result.insert("state".into(), Value::String("inactive".into()));
            result.insert("active".into(), json!(false));
            result.insert(
                "reason".into(),
                Value::String(reason_text.unwrap_or_else(|| {
                    format!("subscription status={}", raw_status)
                })),
            );
            return Value::Object(result);
        }
    }

    for bool_key in ["isSubscribed", "isActive", "active", "subscribed"] {
        if let Value::Bool(flag) = candidate.get(bool_key).unwrap_or(&Value::Null) {
            if !flag {
                result.insert("state".into(), Value::String("inactive".into()));
                result.insert("active".into(), json!(false));
                let prev = result.get("raw_status").cloned().unwrap_or(Value::Null);
                if prev == Value::Null {
                    result.insert("raw_status".into(), Value::String(format!("{}=false", bool_key)));
                }
                result.insert(
                    "reason".into(),
                    Value::String(reason_text.unwrap_or_else(|| format!("{}=false", bool_key))),
                );
                return Value::Object(result);
            }
            if let Some(exp) = expires_at {
                if exp <= current_time {
                    if trust_active_over_past_expiry {
                        result.insert("expires_at".into(), Value::Null);
                    } else {
                        result.insert("state".into(), Value::String("expired".into()));
                        result.insert("active".into(), json!(false));
                        let prev = result.get("raw_status").cloned().unwrap_or(Value::Null);
                        if prev == Value::Null {
                            result.insert(
                                "raw_status".into(),
                                Value::String(format!("{}=true(expired)", bool_key)),
                            );
                        }
                        result.insert(
                            "reason".into(),
                            Value::String(reason_text.unwrap_or_else(|| {
                                "subscription expirationDate has passed".to_string()
                            })),
                        );
                        return Value::Object(result);
                    }
                }
            }
            result.insert("state".into(), Value::String("active".into()));
            result.insert("active".into(), json!(true));
            let prev = result.get("raw_status").cloned().unwrap_or(Value::Null);
            if prev == Value::Null {
                result.insert("raw_status".into(), Value::String(format!("{}=true", bool_key)));
            }
            result.insert("reason".into(), reason_text.map(Value::String).unwrap_or(Value::Null));
            return Value::Object(result);
        }
    }

    if let Some(exp) = expires_at {
        if exp <= current_time {
            result.insert("state".into(), Value::String("expired".into()));
            result.insert("active".into(), json!(false));
            result.insert(
                "reason".into(),
                Value::String(reason_text.unwrap_or_else(|| {
                    "subscription expirationDate has passed".to_string()
                })),
            );
            return Value::Object(result);
        }
    }

    Value::Object(result)
}

/// Format a clear subscription precheck error distinct from 3058/5113 dispatch failures.
pub fn format_subscription_error(info: &Value) -> String {
    let state = info
        .get("state")
        .filter(|v| is_truthy(Some(*v)))
        .map(json_to_string)
        .unwrap_or_else(|| "inactive".to_string());
    let raw_status = info.get("raw_status").filter(|v| is_truthy(Some(*v))).map(json_to_string);
    let reason = info.get("reason").filter(|v| is_truthy(Some(*v))).map(json_to_string);
    let expires_at = info.get("expires_at").and_then(|v| v.as_f64());
    let source = info
        .get("source")
        .filter(|v| is_truthy(Some(*v)))
        .map(json_to_string)
        .unwrap_or_else(|| "session".to_string());
    let mut detail_parts = vec![format!("source={}", source)];
    if let Some(raw_status) = &raw_status {
        detail_parts.push(format!("status={}", raw_status));
    }
    if let Some(exp) = expires_at {
        if exp > 0.0 {
            detail_parts.push(format!("expired_at={}", unix_secs_to_iso8601(exp)));
        }
    }
    if let Some(reason) = &reason {
        let skip = match &raw_status {
            Some(rs) => reason == &format!("subscription status={}", rs),
            None => false,
        };
        if !skip {
            detail_parts.push(reason.clone());
        }
    }
    let detail = detail_parts.join(", ");
    let headline = match state.as_str() {
        "expired" => "Subscription precheck failed: subscription has expired",
        "restricted" => "Subscription precheck failed: account is restricted",
        "authorization_refused" => "Subscription precheck failed: playback authorization refused",
        "service_error" => "Subscription precheck failed: playback service error",
        _ => "Subscription precheck failed: no active subscription",
    };
    format!(
        "{headline} ({detail}); aborted before subPlaybackDispatch \
(account/subscription eligibility failure, distinct from 3058 device slot limit or 5113 playback refusal). \
Next: verify your subscription status and run `reprise login` to refresh the session, or pass `--skip-precheck` to bypass."
    )
}

// ---------------------------------------------------------------------------
// ISO-8601 formatting (shared with alac_repair's packaging timestamp)
// ---------------------------------------------------------------------------

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn unix_secs_to_iso8601(secs: f64) -> String {
    let secs = secs.floor() as i64;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    let (h, mi, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z", y, m, d, h, mi, s)
}

// ---------------------------------------------------------------------------
// 在线探测（hiro session.py：check_session_online / precheck_subscription）
// ---------------------------------------------------------------------------

/// [`check_session_online`] 的选项（hiro 的关键字参数；HTTP 客户端的
/// `timeout`/`retries`/`proxy`/`cafile`/`insecure` 由注入的 [`HttpAll`] 自身
/// 持有，这里不再重复）。
pub struct SessionCheckOptions<'a> {
    /// 专用 store 状态目录（hiro `store_state`）。
    pub store_state: Option<&'a str>,
    /// 主状态目录（hiro `state`，默认 "state"）。
    pub state: &'a str,
    /// 探测端点的 bag 键（hiro 默认 "account-flags"）。
    pub endpoint: &'a str,
    /// HTTP 请求预算上限（hiro 默认 2）。
    pub max_requests: usize,
}

impl<'a> SessionCheckOptions<'a> {
    /// hiro 默认值（state 由调用方给出，endpoint="account-flags"、max_requests=2）。
    pub fn new(state: &'a str) -> Self {
        Self {
            store_state: None,
            state,
            endpoint: ACCOUNT_FLAGS_ENDPOINT,
            max_requests: 2,
        }
    }
}

/// 请求预算包装器（hiro `counted_http`）：计数所有 HTTP 调用，超出预算时
/// 返回 [`HttpError`]（调用方将其呈现为 `error` 状态而非 panic）。计数器
/// 用 `Arc` 共享，client 拿走包装器后调用方仍能读已用请求数。
struct BudgetHttp {
    inner: Arc<dyn HttpAll>,
    max_requests: usize,
    remaining: Arc<AtomicUsize>,
}

impl BudgetHttp {
    /// 返回包装器与共享的剩余计数句柄（已用数 = max_requests - 剩余）。
    fn new(inner: Arc<dyn HttpAll>, max_requests: usize) -> (Self, Arc<AtomicUsize>) {
        let remaining = Arc::new(AtomicUsize::new(max_requests));
        (
            Self {
                inner,
                max_requests,
                remaining: Arc::clone(&remaining),
            },
            remaining,
        )
    }

    fn try_take(&self) -> bool {
        let current = self.remaining.load(Ordering::SeqCst);
        if current == 0 {
            return false;
        }
        self.remaining.store(current - 1, Ordering::SeqCst);
        true
    }
}

impl HttpGet for BudgetHttp {
    fn get(
        &self,
        url: &str,
        headers: &BTreeMap<String, String>,
        range: Option<(u64, u64)>,
    ) -> std::result::Result<HttpResponse, HttpError> {
        if !self.try_take() {
            return Err(HttpError::new(format!(
                "session check exceeded request budget ({})",
                self.max_requests
            )));
        }
        self.inner.get(url, headers, range)
    }
}

impl HttpPost for BudgetHttp {
    fn post(
        &self,
        url: &str,
        headers: &BTreeMap<String, String>,
        body: &[u8],
    ) -> std::result::Result<HttpResponse, HttpError> {
        if !self.try_take() {
            return Err(HttpError::new(format!(
                "session check exceeded request budget ({})",
                self.max_requests
            )));
        }
        self.inner.post(url, headers, body)
    }
}

impl HttpStream for BudgetHttp {
    fn stream_from(
        &self,
        url: &str,
        headers: &BTreeMap<String, String>,
        start: u64,
        writer: &mut dyn Write,
    ) -> std::result::Result<u64, HttpError> {
        if !self.try_take() {
            return Err(HttpError::new(format!(
                "session check exceeded request budget ({})",
                self.max_requests
            )));
        }
        self.inner.stream_from(url, headers, start, writer)
    }

    fn stream_from_with_progress(
        &self,
        url: &str,
        headers: &BTreeMap<String, String>,
        start: u64,
        writer: &mut dyn Write,
        progress: &mut dyn FnMut(u64, Option<u64>),
    ) -> std::result::Result<u64, HttpError> {
        if !self.try_take() {
            return Err(HttpError::new(format!(
                "session check exceeded request budget ({})",
                self.max_requests
            )));
        }
        self.inner
            .stream_from_with_progress(url, headers, start, writer, progress)
    }
}

/// 将商店探测响应解码为 JSON 或 XML plist（hiro `_decode_probe_body`）。
fn decode_probe_body(body: &[u8]) -> Result<Value> {
    let first = body.iter().copied().find(|byte| !byte.is_ascii_whitespace());
    match first {
        Some(b'{') | Some(b'[') => serde_json::from_slice(body)
            .map_err(|error| Error::new(format!("invalid probe JSON: {error}"))),
        Some(b'<') => {
            let document = plist::Value::from_reader(std::io::Cursor::new(body))
                .map_err(|error| Error::new(format!("invalid probe plist: {error}")))?;
            Ok(reprise_net::dispatch::plist_to_json(&document))
        }
        _ => Err(Error::new("unrecognized store probe response")),
    }
}

/// 探测响应的文档状态码字符串（供 hint 候选）。
fn probe_status_code_string(value: &Value) -> Option<String> {
    if value.is_null() || value.is_boolean() {
        return None;
    }
    if let Some(number) = value.as_i64() {
        return Some(number.to_string());
    }
    if let Some(number) = value.as_f64() {
        return Some(number.to_string());
    }
    let text = json_to_string(value).trim().to_owned();
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

/// 评估探测响应为 `(valid, status_label, reason)`（hiro `_evaluate_probe_response`）。
fn evaluate_probe_response(status: u16, body: &[u8]) -> (bool, String, Option<String>) {
    if status == 401 || status == 403 {
        return (false, "expired".to_owned(), Some(format!("HTTP {status}")));
    }
    if status != 200 {
        return (false, "invalid".to_owned(), Some(format!("HTTP {status}")));
    }
    if body.iter().all(u8::is_ascii_whitespace) {
        return (true, "valid".to_owned(), None);
    }
    let doc = match decode_probe_body(body) {
        Ok(doc) => doc,
        Err(_) => {
            return (
                false,
                "invalid".to_owned(),
                Some("unrecognized store probe response".to_owned()),
            )
        }
    };
    let Some(map) = doc.as_object() else {
        return (
            false,
            "invalid".to_owned(),
            Some("unexpected non-dictionary store probe response".to_owned()),
        );
    };
    let failure = clean_code(map.get("failureType").unwrap_or(&Value::Null));
    let error_code = clean_code(map.get("errorCode").unwrap_or(&Value::Null));
    let doc_status = map.get("status").unwrap_or(&Value::Null);
    if !failure.is_empty() || (!error_code.is_empty() && error_code != "0") {
        let f_disp = if failure.is_empty() { "-" } else { &failure };
        let e_disp = if error_code.is_empty() { "-" } else { &error_code };
        let mut reason = format!("store rejected session (failure={f_disp}, errorCode={e_disp})");
        let mut candidates: Vec<String> = Vec::new();
        if !error_code.is_empty() {
            candidates.push(error_code.clone());
        }
        if !failure.is_empty() {
            candidates.push(failure.clone());
        }
        if let Some(status_text) = probe_status_code_string(doc_status) {
            candidates.push(status_text);
        }
        let refs: Vec<&str> = candidates.iter().map(String::as_str).collect();
        let hint = service_error_hint(&refs);
        if !hint.is_empty() {
            reason = format!("{reason} — {hint}");
        }
        return (false, "expired".to_owned(), Some(reason));
    }
    let status_rejected = match probe_status_code_string(doc_status) {
        None => false,
        Some(text) => text != "0",
    };
    if status_rejected {
        let mut reason = format!("store rejected session (status={})", doc_status);
        if let Some(status_text) = probe_status_code_string(doc_status) {
            let hint = service_error_hint(&[&status_text]);
            if !hint.is_empty() {
                reason = format!("{reason} — {hint}");
            }
        }
        return (false, "expired".to_owned(), Some(reason));
    }
    (true, "valid".to_owned(), None)
}

/// 轻量（≤max_requests 个请求）在线校验会话有效性（hiro `check_session_online`）。
///
/// 与 hiro 的差异：hiro 对商店请求的 `HiroError` 原样上抛、其余异常转为
/// `error` dict；reprise 的 `Error` 只有字符串，故所有请求失败（含预算耗尽）
/// 都转为 `error` 状态 dict。
pub fn check_session_online(
    path: &str,
    http: Arc<dyn HttpAll>,
    clock: Arc<Clock>,
    options: &SessionCheckOptions<'_>,
) -> Result<Value> {
    let target = expanduser(path);
    let summary = summarize_session_file(&target.to_string_lossy(), None)?;
    let has_dsid = summary
        .get("has_dsid")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let has_password_token = summary
        .get("has_password_token")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let guid_shape = summary
        .get("guid")
        .and_then(|guid| guid.get("shape"))
        .cloned()
        .unwrap_or(Value::Null);
    if !has_dsid || !has_password_token {
        return Ok(json!({
            "path": target.to_string_lossy(),
            "valid": false,
            "status": "incomplete",
            "endpoint": options.endpoint,
            "requests": 0,
            "http_status": Value::Null,
            "storefront": summary.get("storefront").cloned().unwrap_or(Value::Null),
            "guid_shape": guid_shape,
            "used_device_profile": false,
            "reason": "missing dsid or passwordToken in session",
            "guidance": INCOMPLETE_SESSION_GUIDANCE,
        }));
    }

    let raw_dict =
        read_run_session_dict(&target.to_string_lossy(), DEFAULT_AGENT, DEFAULT_STOREFRONT)?;
    let mut store_session = StoreSession::from_dict(&raw_dict)?;
    let profile = crate::resilience::resolve_optional_store_profile(
        &target,
        options.store_state,
        options.state,
    )?;
    let used_device_profile = profile.is_some();

    let (budget, budget_remaining) = BudgetHttp::new(http, options.max_requests);
    let user_agent = if store_session.user_agent.is_empty() {
        DEFAULT_AGENT.to_owned()
    } else {
        store_session.user_agent.clone()
    };
    let clock_for_client = Arc::clone(&clock);
    let client = match profile {
        Some(profile) => StoreClient::from_profile(
            budget,
            profile,
            None,
            Some(Box::new(move || clock_for_client.now())),
        )?,
        None => {
            let session_profile = SessionProfile {
                guid: if store_session.guid.is_empty() {
                    "0".to_owned()
                } else {
                    store_session.guid.clone()
                },
                machine_id: store_session.machine_id.clone(),
                storefront: store_session.storefront.clone(),
                user_agent: user_agent.clone(),
            };
            let store_id = session_profile.store_id();
            let guid = if store_id.is_empty() { "0".to_owned() } else { store_id };
            let otp_profile = session_profile.clone();
            StoreClient::new(budget)
                .with_guid(guid)
                .with_machine_id_header(session_profile.machine_id_header())
                .with_otp_header(move || otp_profile.otp_header(None))
                .with_user_agent(user_agent)
                .with_clock(move || clock_for_client.now())
        }
    };
    // 预加载 URL bag（相对端点如 account-flags 经 bag 解析）；加载失败时由下面的 request 报错。
    let _ = client.load_bag(None);

    let mut headers = BTreeMap::new();
    headers.insert("Accept".to_owned(), "application/json, text/xml, */*".to_owned());
    match client.request(
        &mut store_session,
        options.endpoint,
        b"",
        "GET",
        Some(&headers),
        None,
        false,
    ) {
        Ok(response) => {
            let (valid, status_label, reason) =
                evaluate_probe_response(response.status, &response.body);
            let requests = options.max_requests - budget_remaining.load(Ordering::SeqCst);
            Ok(json!({
                "path": target.to_string_lossy(),
                "valid": valid,
                "status": status_label,
                "endpoint": options.endpoint,
                "requests": requests,
                "http_status": response.status,
                "storefront": store_session.storefront,
                "guid_shape": guid_shape,
                "used_device_profile": used_device_profile,
                "reason": reason,
                "guidance": if valid {
                    Value::Null
                } else {
                    Value::String(RELOGIN_GUIDANCE.to_owned())
                },
            }))
        }
        Err(error) => {
            let requests = options.max_requests - budget_remaining.load(Ordering::SeqCst);
            Ok(json!({
                "path": target.to_string_lossy(),
                "valid": false,
                "status": "error",
                "endpoint": options.endpoint,
                "requests": requests,
            "http_status": Value::Null,
            "storefront": store_session.storefront,
            "guid_shape": guid_shape,
            "used_device_profile": used_device_profile,
                "reason": error.to_string(),
                "guidance": RELOGIN_GUIDANCE,
            }))
        }
    }
}

/// [`precheck_subscription`] 的选项（hiro 的关键字参数）。
#[derive(Clone)]
pub struct PrecheckOptions {
    /// 当前 Unix 时间（hiro `now`；None → 系统时钟）。
    pub now: Option<f64>,
    /// 本地状态未知/过期缓存时是否在线探测。
    pub allow_online: bool,
    /// 探测请求预算上限（hiro 默认 2）。
    pub max_requests: usize,
}

impl Default for PrecheckOptions {
    fn default() -> Self {
        Self {
            now: None,
            allow_online: true,
            max_requests: 2,
        }
    }
}

/// 在 subPlaybackDispatch 前运行轻量订阅预检（hiro `precheck_subscription`）。
///
/// 第 1 步检查会话缓存的 subscriptionStatus/accountFlags（0 请求）；第 2 步在
/// 本地状态未知或缓存过期且 `allow_online` 时探测 account-flags 端点（受
/// `max_requests` 限制）。会话过期仅从 SESSION_EXPIRED_CODES/401/403 判定；
/// 播放拒绝（5113/3077/3046/3006）作为明确的授权错误上报，而非过期登录。
pub fn precheck_subscription<H: HttpGet + HttpPost>(
    client: &StoreClient<H>,
    session: &mut StoreSession,
    options: &PrecheckOptions,
) -> Value {
    let current_time = options.now.unwrap_or_else(now_secs);
    let mut stale_local: Option<Value> = None;

    // 第 1 步：会话缓存状态。
    let local_eval =
        evaluate_subscription_status(Some(&session.account), Some(current_time), Some("session"));
    match local_eval.get("active").and_then(Value::as_bool) {
        Some(true) => return with_flags(&local_eval, true, 0),
        Some(false) => {
            let state = local_eval
                .get("state")
                .and_then(Value::as_str)
                .unwrap_or("");
            if state != "expired" {
                return with_flags(&local_eval, false, 0);
            }
            // 缓存的过期时间可能在续订后变旧；在线核实。
            stale_local = Some(local_eval);
        }
        None => {}
    }

    if !options.allow_online || options.max_requests == 0 {
        if let Some(stale) = stale_local {
            return with_flags(&stale, false, 0);
        }
        return json!({
            "ok": true,
            "state": "unknown",
            "active": Value::Null,
            "raw_status": Value::Null,
            "expires_at": Value::Null,
            "reason": Value::Null,
            "source": "session",
            "requests": 0,
            "skipped": false,
        });
    }

    let mut requests_used = 0usize;
    if requests_used < options.max_requests {
        // 预加载 URL bag（相对端点经 bag 解析）；加载失败时下面的 request 会报错并被忽略。
        let _ = client.load_bag(None);
        let mut headers = BTreeMap::new();
        headers.insert("Accept".to_owned(), "application/json, text/xml, */*".to_owned());
        if let Ok(response) = client.request(
            session,
            ACCOUNT_FLAGS_ENDPOINT,
            b"",
            "GET",
            Some(&headers),
            None,
            false,
        ) {
            requests_used += 1;
            let status = response.status;
            if status == 401 || status == 403 {
                let failure_info = classify_session_failure(None, Some(status as i64), None);
                let reason = failure_info
                    .as_ref()
                    .and_then(|info| info.get("reason"))
                    .and_then(Value::as_str)
                    .filter(|text| !text.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("HTTP {status}"));
                return session_expired_result(
                    failure_info.as_ref(),
                    Some(json!(format!("HTTP {status}"))),
                    Some(&reason),
                    ACCOUNT_FLAGS_ENDPOINT,
                    requests_used,
                );
            }
            if status == 200 && !response.body.iter().all(u8::is_ascii_whitespace) {
                if let Ok(doc) = decode_probe_body(&response.body) {
                    if doc.as_object().is_some() {
                        if let Some(failure_info) =
                            classify_session_failure(Some(&doc), Some(status as i64), None)
                        {
                            let raw_status = failure_info
                                .get("failure_type")
                                .and_then(Value::as_str)
                                .filter(|text| !text.is_empty())
                                .or_else(|| {
                                    failure_info
                                        .get("error_code")
                                        .and_then(Value::as_str)
                                        .filter(|text| !text.is_empty())
                                })
                                .map(|text| json!(text))
                                .unwrap_or(Value::Null);
                            let reason = failure_info
                                .get("reason")
                                .and_then(Value::as_str)
                                .map(str::to_owned);
                            return session_expired_result(
                                Some(&failure_info),
                                Some(raw_status),
                                reason.as_deref(),
                                ACCOUNT_FLAGS_ENDPOINT,
                                requests_used,
                            );
                        }
                        let signals = doc_service_codes(&doc);
                        let mut playback: Vec<&str> = signals
                            .iter()
                            .map(String::as_str)
                            .filter(|code| PLAYBACK_AUTH_CODES.contains(code))
                            .collect();
                        if !playback.is_empty() {
                            playback.sort_unstable();
                            let reason =
                                playback_authorization_reason(playback[0], Some(ACCOUNT_FLAGS_ENDPOINT));
                            return state_result(
                                "authorization_refused",
                                Some(json!(false)),
                                Some(playback[0].to_owned()),
                                Some(reason),
                                ACCOUNT_FLAGS_ENDPOINT,
                                requests_used,
                            );
                        }
                        if !signals.is_empty() {
                            let mut sorted = signals.clone();
                            sorted.sort_unstable();
                            let reason =
                                playback_authorization_reason(&sorted[0], Some(ACCOUNT_FLAGS_ENDPOINT));
                            return state_result(
                                "service_error",
                                Some(json!(false)),
                                Some(sorted[0].clone()),
                                Some(reason),
                                ACCOUNT_FLAGS_ENDPOINT,
                                requests_used,
                            );
                        }
                        let evaluated = evaluate_subscription_status(
                            Some(&doc),
                            Some(current_time),
                            Some(ACCOUNT_FLAGS_ENDPOINT),
                        );
                        match evaluated.get("active").and_then(Value::as_bool) {
                            Some(true) => {
                                let sanitized = match doc.get("subscriptionStatus") {
                                    Some(sub) => sanitize_subscription_status(sub),
                                    None => Value::Object(Map::new()),
                                };
                                if sanitize_nonempty(&sanitized) {
                                    if let Some(account) = session.account.as_object_mut() {
                                        account.insert("subscriptionStatus".to_owned(), sanitized);
                                    }
                                }
                                return with_flags(&evaluated, true, requests_used);
                            }
                            Some(false) => return with_flags(&evaluated, false, requests_used),
                            None => {
                                if let Some(flags) =
                                    doc.get("accountFlags").filter(|value| value.is_object())
                                {
                                    let sanitized_flags = sanitize_account_flags(flags);
                                    if sanitize_nonempty(&sanitized_flags) {
                                        if let Some(account) = session.account.as_object_mut() {
                                            account.insert("accountFlags".to_owned(), sanitized_flags);
                                        }
                                    }
                                    if let Some(stale) = stale_local {
                                        return with_flags(&stale, false, requests_used);
                                    }
                                    let mut out = evaluated;
                                    if let Some(map) = out.as_object_mut() {
                                        map.insert("ok".into(), json!(true));
                                        map.insert("state".into(), json!("account_ok"));
                                        map.insert("requests".into(), json!(requests_used));
                                        map.insert("skipped".into(), json!(false));
                                    }
                                    return out;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if let Some(stale) = stale_local {
        return with_flags(&stale, false, requests_used);
    }
    json!({
        "ok": true,
        "state": "unavailable",
        "active": Value::Null,
        "raw_status": Value::Null,
        "expires_at": Value::Null,
        "reason": "subscription precheck endpoint unavailable",
        "source": "none",
        "requests": requests_used,
        "skipped": false,
    })
}

/// 在评估结果上追加 `ok`/`requests`/`skipped`（hiro `{**eval, ...}`）。
fn with_flags(eval: &Value, ok: bool, requests: usize) -> Value {
    let mut out = eval.clone();
    if let Some(map) = out.as_object_mut() {
        map.insert("ok".into(), json!(ok));
        map.insert("requests".into(), json!(requests));
        map.insert("skipped".into(), json!(false));
    }
    out
}

/// 非会话过期的失败状态 dict（authorization_refused / service_error）。
fn state_result(
    state: &str,
    active: Option<Value>,
    raw_status: Option<String>,
    reason: Option<String>,
    source: &str,
    requests: usize,
) -> Value {
    json!({
        "ok": false,
        "state": state,
        "active": active,
        "raw_status": raw_status,
        "expires_at": Value::Null,
        "reason": reason,
        "source": source,
        "requests": requests,
        "skipped": false,
    })
}

/// 会话过期结果 dict（hiro 的 `session_expired` 分支）。
fn session_expired_result(
    failure_info: Option<&Value>,
    raw_status: Option<Value>,
    reason: Option<&str>,
    source: &str,
    requests: usize,
) -> Value {
    json!({
        "ok": false,
        "state": "session_expired",
        "active": Value::Null,
        "raw_status": raw_status,
        "expires_at": Value::Null,
        "reason": reason,
        "source": source,
        "requests": requests,
        "skipped": false,
        "session_expired": true,
        "failure_info": failure_info.cloned().unwrap_or(Value::Null),
    })
}

/// 非空对象判定（hiro 的 `if sanitized:` 真值判断）。
fn sanitize_nonempty(value: &Value) -> bool {
    value.as_object().map(|map| !map.is_empty()).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso8601_known_values() {
        assert_eq!(unix_secs_to_iso8601(1_797_368_100.0), "2026-12-15T20:55:00Z");
        assert_eq!(unix_secs_to_iso8601(1_715_502_600.0), "2024-05-12T08:30:00Z");
    }

    #[test]
    fn atomic_write_overwrites_and_leaves_no_tmp() {
        let dir = std::env::temp_dir().join(format!("reprise-atomic-{}", std::process::id()));
        let target = dir.join("session.json");
        atomic_write_text(&target, "first").unwrap();
        atomic_write_text(&target, "second").unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "second");
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.path().extension().map(|x| x == "tmp").unwrap_or(false))
            .collect();
        assert!(leftovers.is_empty(), "tmp leftovers: {leftovers:?}");
        std::fs::remove_dir_all(&dir).ok();
    }
}