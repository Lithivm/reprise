//! subPlaybackDispatch request/response handling and subscription lease state.
//!
//! Rust port of the dispatch portions of hiro/live.py and hiro/subplayback.py
//! (AGPL-3.0, reimplemented).

use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::prelude::{Engine as _, BASE64_STANDARD};
use plist::Value;
use reprise_crypto::sbsync::{generate_sbsync, machine_id18_from_guid, SbsyncOptions};

use crate::classic::parse_dispatch_document;
use crate::error::{service_error_hint, Error, Result};
use crate::http::{HttpPost, HttpResponse};

pub const PLAY_HOST: &str = "https://play.itunes.apple.com";
pub const DISPATCH_URL: &str =
    "https://play.itunes.apple.com/WebObjects/MZPlay.woa/wa/subPlaybackDispatch";
pub const SYNC_TYPE_TRACK: i64 = 302;
pub const SYNC_TYPE_LEASE: i64 = 308;
pub const LEASE_ACTION_START: &str = "lease-start";
pub const LEASE_ACTION_RENEW: &str = "lease-renew";
pub const DEFAULT_LEASE_RENEW_BUFFER_SECONDS: f64 = 60.0;
pub const DEFAULT_DISPATCH_FAILURE_MESSAGE: &str = "subPlaybackDispatch returned no playlist URL";

#[derive(Debug, Clone)]
pub struct DispatchBodyOptions<'a> {
    pub kbsync: &'a [u8],
    pub sbsync: &'a str,
    pub price: &'a str,
    pub pricing_parameters: &'a str,
    pub product_type: &'a str,
}

impl Default for DispatchBodyOptions<'_> {
    fn default() -> Self {
        Self {
            kbsync: &[],
            sbsync: "",
            price: "0",
            pricing_parameters: "SUBS",
            product_type: "S",
        }
    }
}

/// Build the XML plist request body for `subPlaybackDispatch`.
pub fn build_dispatch_body(guid: &str, adam_id: &str, options: &DispatchBodyOptions<'_>) -> Vec<u8> {
    let mut document = plist::Dictionary::new();
    document.insert("guid".to_owned(), Value::String(guid.to_owned()));
    document.insert(
        "salableAdamId".to_owned(),
        Value::String(adam_id.to_owned()),
    );
    document.insert(
        "productType".to_owned(),
        Value::String(options.product_type.to_owned()),
    );
    document.insert(
        "pricingParameters".to_owned(),
        Value::String(options.pricing_parameters.to_owned()),
    );
    document.insert("price".to_owned(), Value::String(options.price.to_owned()));
    if !options.kbsync.is_empty() {
        document.insert("kbsync".to_owned(), Value::Data(options.kbsync.to_vec()));
    }
    if !options.sbsync.is_empty() {
        document.insert("sbsync".to_owned(), Value::String(options.sbsync.to_owned()));
    }
    let mut body = Vec::new();
    Value::Dictionary(document)
        .to_writer_xml(&mut body)
        .expect("XML plist serialization into a Vec cannot fail");
    body
}

/// Build the JSON request body for a subPlaybackDispatch subscription lease action.
pub fn build_lease_body(
    guid: &str,
    action: &str,
    sbsync: &str,
    adam_id: Option<&str>,
) -> Result<Vec<u8>> {
    let action = action.trim();
    if action.is_empty() {
        return Err(Error::new("lease action must be a non-empty string"));
    }
    let mut document = serde_json::Map::new();
    document.insert("guid".to_owned(), guid.into());
    document.insert("action".to_owned(), action.into());
    if !sbsync.is_empty() {
        document.insert("sbsync".to_owned(), sbsync.into());
    }
    if let Some(raw) = adam_id.map(str::trim).filter(|id| !id.is_empty()) {
        let value = match raw.parse::<i64>() {
            Ok(number) if raw.bytes().all(|b| b.is_ascii_digit()) => serde_json::Value::from(number),
            _ => serde_json::Value::from(raw),
        };
        document.insert("salableAdamId".to_owned(), value);
    }
    serde_json::to_vec(&serde_json::Value::Object(document))
        .map_err(|e| Error::new(format!("failed to encode lease body: {e}")))
}

fn json_to_plist(value: &serde_json::Value) -> Option<Value> {
    match value {
        serde_json::Value::Null => None,
        serde_json::Value::Bool(flag) => Some(Value::Boolean(*flag)),
        serde_json::Value::Number(number) => {
            if let Some(n) = number.as_i64() {
                Some(Value::Integer(n.into()))
            } else if let Some(n) = number.as_u64() {
                Some(Value::Integer(n.into()))
            } else {
                number.as_f64().map(Value::Real)
            }
        }
        serde_json::Value::String(text) => Some(Value::String(text.clone())),
        serde_json::Value::Array(items) => Some(Value::Array(
            items.iter().filter_map(json_to_plist).collect(),
        )),
        serde_json::Value::Object(map) => {
            let mut dict = plist::Dictionary::new();
            for (key, item) in map {
                if let Some(converted) = json_to_plist(item) {
                    dict.insert(key.clone(), converted);
                }
            }
            Some(Value::Dictionary(dict))
        }
    }
}

/// Convert a parsed plist dispatch document into a serde_json value so the
/// reprise-auth metadata/verification helpers can consume it (hiro keeps a
/// single dict; binary plist data becomes a base64 string, matching hiro's
/// `key_bag`-style str branch).
pub fn plist_to_json(document: &Value) -> serde_json::Value {
    match document {
        Value::Dictionary(dict) => {
            let mut map = serde_json::Map::new();
            for (key, item) in dict {
                map.insert(key.clone(), plist_to_json(item));
            }
            serde_json::Value::Object(map)
        }
        Value::Array(items) => {
            serde_json::Value::Array(items.iter().map(plist_to_json).collect())
        }
        Value::String(text) => serde_json::Value::String(text.clone()),
        Value::Integer(number) => {
            if let Some(number) = number.as_signed() {
                serde_json::Value::from(number)
            } else if let Some(number) = number.as_unsigned() {
                serde_json::Value::from(number)
            } else {
                serde_json::Value::Null
            }
        }
        Value::Real(number) => serde_json::Number::from_f64(*number)
            .map(serde_json::Value::Number)
            .unwrap_or(serde_json::Value::Null),
        Value::Boolean(flag) => serde_json::Value::Bool(*flag),
        Value::Data(bytes) => serde_json::Value::String(BASE64_STANDARD.encode(bytes)),
        Value::Date(date) => serde_json::Value::String(date.to_xml_format()),
        Value::Uid(uid) => serde_json::Value::from(uid.get()),
        _ => serde_json::Value::Null,
    }
}

fn parse_lease_document(body: &[u8]) -> Result<Value> {
    let stripped = body
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .map(|idx| &body[idx..])
        .unwrap_or(body);
    if stripped.first() == Some(&b'{') {
        let parsed: serde_json::Value = serde_json::from_slice(body)
            .map_err(|e| Error::new(format!("subPlaybackDispatch lease returned an unreadable body: {e}")))?;
        return json_to_plist(&parsed)
            .ok_or_else(|| Error::new("subPlaybackDispatch lease returned an unexpected document"));
    }
    plist::Value::from_reader(std::io::Cursor::new(body))
        .map_err(|e| Error::new(format!("subPlaybackDispatch lease returned an unreadable body: {e}")))
}

fn dispatch_headers(content_type: &str) -> BTreeMap<String, String> {
    let mut headers = BTreeMap::new();
    headers.insert("Content-Type".to_owned(), content_type.to_owned());
    headers.insert("Accept".to_owned(), "*/*".to_owned());
    headers
}

fn post_dispatch(client: &dyn HttpPost, body: &[u8], content_type: &str) -> Result<HttpResponse> {
    client
        .post(DISPATCH_URL, &dispatch_headers(content_type), body)
        .map_err(|e| Error::new(format!("subPlaybackDispatch request failed: {e}")))
}

/// Send a `subPlaybackDispatch` plist request and return the parsed response document.
pub fn request_sub_playback_dispatch(
    client: &dyn HttpPost,
    guid: &str,
    adam_id: &str,
    kbsync: &[u8],
    sbsync: &str,
    require_items: bool,
) -> Result<Value> {
    let body = build_dispatch_body(
        guid,
        adam_id,
        &DispatchBodyOptions {
            kbsync,
            sbsync,
            ..DispatchBodyOptions::default()
        },
    );
    let response = post_dispatch(client, &body, "application/x-apple-plist")?;
    if response.status != 200 {
        return Err(Error::new(format!(
            "subPlaybackDispatch HTTP {}",
            response.status
        )));
    }
    let document = parse_dispatch_document(&response.body)
        .map_err(|_| Error::new("subPlaybackDispatch returned an unreadable body"))?;
    if document.as_dictionary().is_none() {
        return Err(Error::new(
            "subPlaybackDispatch returned an unexpected document",
        ));
    }
    if require_items && !plist_truthy(document.as_dictionary().and_then(|d| d.get("songList"))) {
        return Err(Error::new("subPlaybackDispatch returned no items"));
    }
    Ok(document)
}

/// POST the JSON lease form of subPlaybackDispatch and return the decoded document.
pub fn request_lease_dispatch(
    client: &dyn HttpPost,
    guid: &str,
    action: &str,
    sbsync: &str,
    adam_id: Option<&str>,
) -> Result<Value> {
    let body = build_lease_body(guid, action, sbsync, adam_id)?;
    let response = post_dispatch(client, &body, "application/json")?;
    if response.status != 200 {
        return Err(Error::new(format!(
            "subPlaybackDispatch lease HTTP {}",
            response.status
        )));
    }
    let document = parse_lease_document(&response.body)?;
    if document.as_dictionary().is_none() {
        return Err(Error::new(
            "subPlaybackDispatch lease returned an unexpected document",
        ));
    }
    Ok(document)
}

fn plist_truthy(value: Option<&Value>) -> bool {
    match value {
        None => false,
        Some(Value::Boolean(flag)) => *flag,
        Some(Value::Integer(number)) => number
            .as_signed()
            .map(|n| n != 0)
            .or_else(|| number.as_unsigned().map(|n| n != 0))
            .unwrap_or(false),
        Some(Value::Real(number)) => *number != 0.0,
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Data(data)) => !data.is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Dictionary(dict)) => !dict.is_empty(),
        _ => false,
    }
}

fn song_item(document: &Value) -> Option<&plist::Dictionary> {
    let root = document.as_dictionary()?;
    let items = root.get("songList")?.as_array()?;
    items.first()?.as_dictionary()
}

/// Return the HLS master playlist URL from a subPlaybackDispatch plist, or None if absent.
pub fn dispatch_hls_playlist_url(document: &Value) -> Option<String> {
    let item = song_item(document)?;
    for key in ["mp-hls-playlist-url", "hls-playlist-url"] {
        if let Some(Value::String(value)) = item.get(key) {
            let trimmed = value.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

/// Extract the HLS playlist or asset URL from a subPlaybackDispatch document.
pub fn dispatch_playlist_url(document: &Value) -> Result<String> {
    if let Some(item) = song_item(document) {
        for key in ["mp-hls-playlist-url", "hls-playlist-url"] {
            if let Some(Value::String(value)) = item.get(key) {
                if !value.is_empty() {
                    return Ok(value.clone());
                }
            }
        }
        if let Some(assets) = item.get("assets").and_then(|v| v.as_array()) {
            for asset in assets {
                if let Some(url) = asset.as_dictionary().and_then(|a| a.get("URL")) {
                    if plist_truthy(Some(url)) {
                        if let Some(text) = url.as_string() {
                            return Ok(text.to_owned());
                        }
                    }
                }
            }
        }
    }
    Err(Error::new(DEFAULT_DISPATCH_FAILURE_MESSAGE))
}

/// Decode the inline CKC payload from a subPlaybackDispatch document, if present.
pub fn dispatch_ckc(document: &Value) -> Result<Option<Vec<u8>>> {
    let Some(encoded) = song_item(document)
        .and_then(|item| item.get("ckc"))
        .and_then(|value| value.as_string())
        .filter(|text| !text.is_empty())
    else {
        return Ok(None);
    };
    let decoded = BASE64_STANDARD
        .decode(encoded)
        .map_err(|e| Error::new(format!("invalid base64 CKC payload: {e}")))?;
    Ok(Some(decoded))
}

/// Extract and base64-decode the subscription key bag from a dispatch document, if present.
pub fn key_bag(document: &Value) -> Option<Vec<u8>> {
    let Some(root) = document.as_dictionary() else {
        return None;
    };
    let item = song_item(document);
    for source in [Some(root), item] {
        let Some(source) = source else {
            continue;
        };
        for key in ["subKeyBag", "sub-key-bag", "subscription-key-bag"] {
            match source.get(key) {
                Some(Value::Data(data)) if !data.is_empty() => return Some(data.clone()),
                Some(Value::String(text)) if !text.trim().is_empty() => {
                    let Ok(decoded) = BASE64_STANDARD.decode(text.trim()) else {
                        continue;
                    };
                    if !decoded.is_empty() {
                        return Some(decoded);
                    }
                }
                _ => {}
            }
        }
    }
    None
}

fn clean_doc_str(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.trim().to_owned(),
        Some(Value::Integer(number)) => number
            .as_signed()
            .map(|n| n.to_string())
            .or_else(|| number.as_unsigned().map(|n| n.to_string()))
            .unwrap_or_default(),
        Some(Value::Real(number)) => number.to_string(),
        _ => String::new(),
    }
}

fn extract_dialog_message(document: &plist::Dictionary) -> String {
    let Some(dialog) = document.get("dialog").and_then(|v| v.as_dictionary()) else {
        return String::new();
    };
    let mut parts: Vec<String> = Vec::new();
    for key in ["message", "explanation"] {
        let value = clean_doc_str(dialog.get(key));
        if !value.is_empty() && !parts.contains(&value) {
            parts.push(value);
        }
    }
    parts.join(" — ")
}

/// Return true when subPlaybackDispatch returned a transient AMD-Action:subPlaybackDispatch* refusal.
pub fn is_amd_clock_retryable(document: Option<&Value>) -> bool {
    let Some(document) = document.and_then(|d| d.as_dictionary()) else {
        return false;
    };
    if plist_truthy(document.get("songList")) {
        return false;
    }
    if !matches!(document.get("m-allowed"), Some(Value::Boolean(false))) {
        return false;
    }
    if !clean_doc_str(document.get("failureType")).is_empty() {
        return false;
    }
    clean_doc_str(document.get("customerMessage")).starts_with("AMD-Action:subPlaybackDispatch")
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DispatchDiagnosis {
    pub failure_type: Option<String>,
    pub error_code: Option<String>,
    pub status: Option<String>,
    pub m_allowed: Option<bool>,
    pub customer_message: Option<String>,
    pub dialog_message: Option<String>,
    pub hint: Option<String>,
}

fn non_empty(text: String) -> Option<String> {
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

/// Extract structured server refusal fields and recovery guidance from a dispatch response.
pub fn diagnose_dispatch_document(document: Option<&Value>) -> Option<DispatchDiagnosis> {
    let document = document?.as_dictionary()?;
    let failure_type = clean_doc_str(document.get("failureType"));
    let error_code = clean_doc_str(document.get("errorCode"));
    let status_str = clean_doc_str(document.get("status"));
    let has_nonzero_err = !error_code.is_empty() && error_code != "0";
    let has_nonzero_status = !status_str.is_empty() && status_str != "0";
    let m_allowed = matches!(document.get("m-allowed"), Some(Value::Boolean(false)));
    let customer_msg = clean_doc_str(document.get("customerMessage"));
    let dialog_msg = extract_dialog_message(document);
    let hint = service_error_hint(&[
        &error_code,
        &failure_type,
        &status_str,
        &customer_msg,
    ]);
    if !(non_empty(failure_type.clone()).is_some()
        || has_nonzero_err
        || has_nonzero_status
        || m_allowed
        || non_empty(customer_msg.clone()).is_some()
        || non_empty(dialog_msg.clone()).is_some()
        || non_empty(hint.clone()).is_some())
    {
        return None;
    }
    Some(DispatchDiagnosis {
        failure_type: non_empty(failure_type),
        error_code: if has_nonzero_err {
            non_empty(error_code)
        } else {
            None
        },
        status: if has_nonzero_status {
            non_empty(status_str)
        } else {
            None
        },
        m_allowed: if m_allowed { Some(false) } else { None },
        customer_message: non_empty(customer_msg),
        dialog_message: non_empty(dialog_msg),
        hint: non_empty(hint),
    })
}

/// Format a user-facing error message and structured detail for a failed dispatch document.
pub fn format_dispatch_failure(
    document: Option<&Value>,
    default_message: &str,
) -> (String, DispatchDiagnosis) {
    let Some(diag) = diagnose_dispatch_document(document) else {
        return (default_message.to_owned(), DispatchDiagnosis::default());
    };
    let mut parts: Vec<String> = Vec::new();
    if let Some(value) = &diag.failure_type {
        parts.push(format!("failureType={value}"));
    }
    if let Some(value) = &diag.error_code {
        parts.push(format!("errorCode={value}"));
    }
    if let Some(value) = &diag.status {
        parts.push(format!("status={value}"));
    }
    if diag.m_allowed == Some(false) {
        parts.push("m-allowed=false".to_owned());
    }
    if let Some(value) = &diag.customer_message {
        parts.push(format!("customerMessage={value}"));
    }
    if let Some(value) = &diag.dialog_message {
        parts.push(format!("dialog={value}"));
    }
    let base = if parts.is_empty() {
        default_message.to_owned()
    } else {
        format!("subPlaybackDispatch rejected ({})", parts.join(", "))
    };
    let mut detail = diag.clone();
    detail.hint = None;
    match diag.hint.as_deref().filter(|hint| !hint.is_empty()) {
        Some(hint) => (format!("{base} — {hint}"), detail),
        None => (base, detail),
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ValidatedLease {
    pub duration_seconds: i64,
    pub offline_slot_available: Option<bool>,
    pub sub_key_bag: Option<Vec<u8>>,
}

/// Validate a lease dispatch document; returns duration, offline slot flag, and key bag.
pub fn validate_lease_document(document: &Value, action: &str) -> Result<ValidatedLease> {
    let dict = document
        .as_dictionary()
        .ok_or_else(|| Error::new("subPlaybackDispatch lease returned an unexpected document"))?;
    let failure_type = match dict.get("failureType") {
        None => None,
        Some(value) => {
            let text = match value {
                Value::Boolean(flag) => flag.to_string(),
                _ => clean_doc_str(Some(value)),
            };
            non_empty(text)
        }
    };
    let m_allowed = matches!(dict.get("m-allowed"), Some(Value::Boolean(false)));
    if failure_type.is_some() || m_allowed {
        let code_str = failure_type.unwrap_or_default();
        let customer_msg = clean_doc_str(dict.get("customerMessage"));
        let hint = service_error_hint(&[
            &clean_doc_str(dict.get("errorCode")),
            &code_str,
            &clean_doc_str(dict.get("status")),
        ]);
        let mut parts = vec![format!("subPlaybackDispatch {action} rejected")];
        if !code_str.is_empty() {
            parts.push(format!("failureType={code_str}"));
        }
        if !customer_msg.is_empty() {
            parts.push(customer_msg);
        }
        let mut message = parts.join(": ");
        if !hint.is_empty() {
            message = format!("{message} — {hint}");
        }
        return Err(Error::new(message));
    }
    let duration = match dict.get("leaseDurationInSeconds") {
        Some(Value::Integer(number)) => number
            .as_signed()
            .or_else(|| number.as_unsigned().and_then(|n| i64::try_from(n).ok())),
        Some(Value::Real(number)) => Some(*number as i64),
        _ => None,
    }
    .filter(|duration| *duration > 0)
    .ok_or_else(|| {
        Error::new(format!(
            "subPlaybackDispatch {action} returned no valid leaseDurationInSeconds"
        ))
    })?;
    let offline_slot = match dict.get("offlineSlotAvailable") {
        Some(Value::Boolean(flag)) => Some(*flag),
        _ => None,
    };
    Ok(ValidatedLease {
        duration_seconds: duration,
        offline_slot_available: offline_slot,
        sub_key_bag: key_bag(document),
    })
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct LeaseState {
    pub guid: String,
    pub active: bool,
    pub started_at: f64,
    pub renewed_at: f64,
    pub duration_seconds: i64,
    pub expires_at: f64,
    pub offline_slot_available: Option<bool>,
    pub renew_count: u32,
    pub stopped_at: Option<f64>,
    pub stop_mode: Option<String>,
    pub sub_key_bag: Option<Vec<u8>>,
    pub sub_key_bag_bytes: usize,
    pub last_document: Option<Value>,
}

fn now_seconds() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|delta| delta.as_secs_f64())
        .unwrap_or(0.0)
}

fn round3(value: f64) -> Option<f64> {
    if value != 0.0 {
        Some((value * 1000.0).round() / 1000.0)
    } else {
        None
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct LeaseSummary {
    pub active: bool,
    pub duration_seconds: i64,
    pub started_at: Option<f64>,
    pub renewed_at: Option<f64>,
    pub expires_at: Option<f64>,
    pub stopped_at: Option<f64>,
    pub renew_count: u32,
    pub offline_slot_available: Option<bool>,
    pub has_sub_key_bag: bool,
    pub sub_key_bag_bytes: usize,
    pub stop_mode: Option<String>,
}

impl LeaseState {
    /// Return true when an active lease is within the renewal buffer of expiry.
    pub fn needs_renew(&self, now: Option<f64>, buffer_seconds: f64) -> bool {
        if !self.active || self.duration_seconds <= 0 || self.expires_at <= 0.0 {
            return false;
        }
        let current = now.unwrap_or_else(now_seconds);
        let effective_buffer = buffer_seconds
            .max(0.0)
            .min(self.duration_seconds as f64 / 2.0);
        current >= self.expires_at - effective_buffer
    }

    /// Return a credential-free summary suitable for run reports and logs.
    pub fn to_summary(&self) -> LeaseSummary {
        LeaseSummary {
            active: self.active,
            duration_seconds: self.duration_seconds,
            started_at: round3(self.started_at),
            renewed_at: round3(self.renewed_at),
            expires_at: round3(self.expires_at),
            stopped_at: self.stopped_at.and_then(round3),
            renew_count: self.renew_count,
            offline_slot_available: self.offline_slot_available,
            has_sub_key_bag: self.sub_key_bag_bytes > 0,
            sub_key_bag_bytes: self.sub_key_bag_bytes,
            stop_mode: self.stop_mode.clone(),
        }
    }
}

/// Release local subscription lease state and drop cached keybag material.
pub fn lease_stop(lease: Option<LeaseState>, now: Option<f64>) -> LeaseState {
    let ts = now.unwrap_or_else(now_seconds);
    let Some(mut lease) = lease else {
        return LeaseState {
            guid: String::new(),
            active: false,
            started_at: 0.0,
            renewed_at: 0.0,
            duration_seconds: 0,
            expires_at: 0.0,
            offline_slot_available: None,
            renew_count: 0,
            stopped_at: Some(ts),
            stop_mode: Some("local".to_owned()),
            sub_key_bag: None,
            sub_key_bag_bytes: 0,
            last_document: None,
        };
    };
    if lease.active || lease.stopped_at.is_none() {
        lease.stopped_at = Some(ts);
    }
    lease.active = false;
    lease.expires_at = 0.0;
    lease.stop_mode = Some("local".to_owned());
    lease.sub_key_bag = None;
    lease.last_document = None;
    lease
}

/// Store profile/session fields needed to build a lease sbsync packet.
pub struct SbsyncIdentity<'a> {
    pub profile_guid: &'a str,
    pub profile_data: &'a [u8],
    pub session_dsid: u64,
    pub session_guid: &'a str,
}

pub struct LeaseRequestOptions<'a> {
    pub sync_type: i64,
    pub guid: Option<&'a str>,
    pub now: Option<f64>,
}

impl Default for LeaseRequestOptions<'_> {
    fn default() -> Self {
        Self {
            sync_type: SYNC_TYPE_LEASE,
            guid: None,
            now: None,
        }
    }
}

fn build_lease_sbsync(
    identity: &SbsyncIdentity<'_>,
    sync_type: i64,
    bootstrap: bool,
) -> Result<String> {
    let machine_id18 = machine_id18_from_guid(identity.profile_guid)?;
    let options = SbsyncOptions {
        bootstrap,
        ..SbsyncOptions::default()
    };
    let packet = generate_sbsync(
        identity.session_dsid,
        sync_type as u64,
        identity.profile_data,
        &machine_id18,
        &options,
    )?;
    Ok(BASE64_STANDARD.encode(packet))
}

fn non_empty_str(value: &str) -> Option<&str> {
    if value.is_empty() {
        None
    } else {
        Some(value)
    }
}

/// POST `subPlaybackDispatch` and return `(document, sbsync_packet)`
/// (hiro `subplayback.dispatch_document_with_sbsync`).
///
/// The sbsync packet is built from the store profile + session (708 bytes, or
/// the 628-byte bootstrap packet when `bootstrap`) and base64-encoded into the
/// dispatch body. The raw packet is returned so the classic-fallback path can
/// bind it later. `effective_guid` is the first non-empty of
/// `guid` / profile guid / session guid (hiro `guid or profile.guid or
/// session.guid`).
/// Build the sbsync packet and XML plist body for a `subPlaybackDispatch`
/// track request, without sending it. Returns `(body, sbsync_packet)`.
///
/// Split out from [`dispatch_document_with_sbsync`] for callers that POST
/// through an authenticated store client (hiro `store_client.request(session,
/// ...)` adds X-Dsid/X-Token/X-Apple-Store-Front/Cookie headers plus the SAP
/// signature); the plain `&dyn HttpPost` path cannot carry session auth, and
/// Apple rejects such dispatch with `MZFinance.NoAccount` / `m-allowed=false`.
pub fn build_track_dispatch(
    identity: &SbsyncIdentity<'_>,
    adam_id: &str,
    kbsync: &[u8],
    sync_type: i64,
    guid: Option<&str>,
    bootstrap: bool,
) -> Result<(Vec<u8>, Vec<u8>)> {
    let machine_id18 = machine_id18_from_guid(identity.profile_guid)?;
    let options = SbsyncOptions {
        bootstrap,
        ..SbsyncOptions::default()
    };
    let packet = generate_sbsync(
        identity.session_dsid,
        sync_type as u64,
        identity.profile_data,
        &machine_id18,
        &options,
    )?;
    let sbsync = BASE64_STANDARD.encode(&packet);
    let effective_guid = non_empty_str(guid.unwrap_or(""))
        .or_else(|| non_empty_str(identity.profile_guid))
        .or_else(|| non_empty_str(identity.session_guid))
        .unwrap_or("");
    let body = build_dispatch_body(
        effective_guid,
        adam_id,
        &DispatchBodyOptions {
            kbsync,
            sbsync: &sbsync,
            ..DispatchBodyOptions::default()
        },
    );
    Ok((body, packet))
}

pub fn dispatch_document_with_sbsync(
    client: &dyn HttpPost,
    identity: &SbsyncIdentity<'_>,
    adam_id: &str,
    kbsync: &[u8],
    sync_type: i64,
    guid: Option<&str>,
    bootstrap: bool,
) -> Result<(Value, Vec<u8>)> {
    let machine_id18 = machine_id18_from_guid(identity.profile_guid)?;
    let options = SbsyncOptions {
        bootstrap,
        ..SbsyncOptions::default()
    };
    let packet = generate_sbsync(
        identity.session_dsid,
        sync_type as u64,
        identity.profile_data,
        &machine_id18,
        &options,
    )?;
    let sbsync = BASE64_STANDARD.encode(&packet);
    let effective_guid = non_empty_str(guid.unwrap_or(""))
        .or_else(|| non_empty_str(identity.profile_guid))
        .or_else(|| non_empty_str(identity.session_guid))
        .unwrap_or("");
    let document =
        request_sub_playback_dispatch(client, effective_guid, adam_id, kbsync, &sbsync, false)?;
    Ok((document, packet))
}

fn effective_lease_guid<'a>(
    identity: &'a SbsyncIdentity<'a>,
    override_guid: Option<&'a str>,
    lease_guid: Option<&'a str>,
) -> &'a str {
    override_guid
        .and_then(non_empty_str)
        .or_else(|| lease_guid.and_then(non_empty_str))
        .or_else(|| non_empty_str(identity.profile_guid))
        .unwrap_or(identity.session_guid)
}

/// Start a subscription playback lease via subPlaybackDispatch (sync_type=308 JSON).
pub fn lease_start(
    client: &dyn HttpPost,
    identity: &SbsyncIdentity<'_>,
    options: &LeaseRequestOptions<'_>,
) -> Result<LeaseState> {
    let sbsync = build_lease_sbsync(identity, options.sync_type, false)?;
    let effective_guid = effective_lease_guid(identity, options.guid, None);
    let document = request_lease_dispatch(
        client,
        effective_guid,
        LEASE_ACTION_START,
        &sbsync,
        None,
    )?;
    let validated = validate_lease_document(&document, LEASE_ACTION_START)?;
    let ts = options.now.unwrap_or_else(now_seconds);
    let bag_bytes = validated
        .sub_key_bag
        .as_ref()
        .map(|bag| bag.len())
        .unwrap_or(0);
    Ok(LeaseState {
        guid: effective_guid.to_owned(),
        active: true,
        started_at: ts,
        renewed_at: ts,
        duration_seconds: validated.duration_seconds,
        expires_at: ts + validated.duration_seconds as f64,
        offline_slot_available: validated.offline_slot_available,
        renew_count: 0,
        stopped_at: None,
        stop_mode: None,
        sub_key_bag: validated.sub_key_bag,
        sub_key_bag_bytes: bag_bytes,
        last_document: Some(document),
    })
}

/// Renew an active subscription playback lease via subPlaybackDispatch (sync_type=308 JSON).
pub fn lease_renew(
    client: &dyn HttpPost,
    identity: &SbsyncIdentity<'_>,
    lease: Option<LeaseState>,
    adam_id: Option<&str>,
    options: &LeaseRequestOptions<'_>,
) -> Result<LeaseState> {
    let sbsync = build_lease_sbsync(identity, options.sync_type, false)?;
    let lease_guid = lease.as_ref().map(|state| state.guid.as_str());
    let effective_guid = effective_lease_guid(identity, options.guid, lease_guid);
    let document = request_lease_dispatch(
        client,
        effective_guid,
        LEASE_ACTION_RENEW,
        &sbsync,
        adam_id,
    )?;
    let validated = validate_lease_document(&document, LEASE_ACTION_RENEW)?;
    let ts = options.now.unwrap_or_else(now_seconds);
    let Some(mut lease) = lease else {
        let bag_bytes = validated
            .sub_key_bag
            .as_ref()
            .map(|bag| bag.len())
            .unwrap_or(0);
        return Ok(LeaseState {
            guid: effective_guid.to_owned(),
            active: true,
            started_at: ts,
            renewed_at: ts,
            duration_seconds: validated.duration_seconds,
            expires_at: ts + validated.duration_seconds as f64,
            offline_slot_available: validated.offline_slot_available,
            renew_count: 1,
            stopped_at: None,
            stop_mode: None,
            sub_key_bag: validated.sub_key_bag,
            sub_key_bag_bytes: bag_bytes,
            last_document: Some(document),
        });
    };
    lease.active = true;
    lease.renewed_at = ts;
    lease.duration_seconds = validated.duration_seconds;
    lease.expires_at = ts + validated.duration_seconds as f64;
    if let Some(slot) = validated.offline_slot_available {
        lease.offline_slot_available = Some(slot);
    }
    lease.renew_count += 1;
    lease.stopped_at = None;
    lease.stop_mode = None;
    if let Some(bag) = validated.sub_key_bag {
        lease.sub_key_bag_bytes = bag.len();
        lease.sub_key_bag = Some(bag);
    }
    lease.last_document = Some(document);
    Ok(lease)
}
