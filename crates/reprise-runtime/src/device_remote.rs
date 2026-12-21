//! Remote account device-slot management (hiro `device_admin.py` remote-slot ops).
//!
//! Read-only `slots` listing via `manageDevicesSlotInfo`. The destructive
//! `unbind` (remove slot) and `new` (provision) commands build on the same
//! session/bag/SAP plumbing.
//!
//! Deviations from hiro (documented):
//! - Redirects are left to ureq (hiro re-signs each hop manually via
//!   `_request_with_redirects`). Bag/pod resolution already yields a pod-specific
//!   buy host, so redirects are the exception; `endpoint` therefore reports the
//!   request URL, not a post-redirect final URL. `HttpResponse` carries no
//!   headers, so the `Location` hop cannot be inspected anyway.
//! - No fresh-auth (email/password) branch: `device slots` reuses the stored
//!   session; a reauth-required response (5008 / AuthDialogAdaptor) is surfaced
//!   as an actionable error instead.
//! - `service_error_hint` guidance is omitted; the core error summary
//!   (failureType/errorCode/status/key/message/dialog) is preserved.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use serde_json::{json, Map, Value};

use reprise_auth::store::{StoreClient, StoreSession};
use reprise_net::error::{Error, Result};
use reprise_net::http::HttpAll;

use crate::device_admin::mask_identifier;
use crate::port;
use crate::run_context::lock_mutex;
use crate::runtime::Runtime;
use crate::session::classify_guid_shape;
use crate::traced_http::TracedHttp;

pub const MAX_DEVICE_SLOTS: i64 = 10;
const MIN_GUID_PREFIX_LEN: usize = 6;

const MANAGE_DEVICES_SLOT_INFO_PATH: &str = "/account/v1/devices/manageDevicesSlotInfo";
const REMOVE_DEVICE_SLOT_PATH: &str = "/account/v1/devices/removeDeviceSlot/{guid}";
const DEFAULT_BUY_HOST: &str = "buy.itunes.apple.com";
const REMOTE_SLOT_REAUTH_GUIDANCE: &str = "Remote device slot management requires fresh authentication and SAP signing (AuthDialogAdaptor / 5008). Next: run `reprise login` or sign in from the GUI account page, then retry immediately.";

/// A single device slot returned by `manageDevicesSlotInfo` (hiro `RemoteDeviceSlot`).
#[derive(Debug, Clone)]
pub struct RemoteDeviceSlot {
    pub guid: String,
    pub device_name: String,
    pub product_name: String,
    pub register_date: String,
    pub unlink_disabled: bool,
    pub days_remaining: Option<String>,
    pub raw: Value,
}

impl RemoteDeviceSlot {
    /// Whether this slot is eligible for unlinking (hiro `removable`).
    pub fn removable(&self) -> bool {
        !self.unlink_disabled
    }

    /// Sanitized display dict (hiro `RemoteDeviceSlot.to_dict`).
    pub fn to_dict(
        &self,
        index: Option<usize>,
        full_guid: bool,
        is_current_device: bool,
    ) -> Value {
        let mut payload = Map::new();
        if let Some(index) = index {
            payload.insert("index".to_owned(), json!(index));
        }
        payload.insert("product_name".to_owned(), json!(self.product_name));
        payload.insert("device_name".to_owned(), json!(self.device_name));
        payload.insert("register_date".to_owned(), json!(self.register_date));
        payload.insert("unlink_disabled".to_owned(), json!(self.unlink_disabled));
        payload.insert("removable".to_owned(), json!(self.removable()));
        payload.insert(
            "days_remaining".to_owned(),
            match &self.days_remaining {
                Some(value) => json!(value),
                None => Value::Null,
            },
        );
        payload.insert(
            "guid_preview".to_owned(),
            json!(mask_identifier(&self.guid)),
        );
        payload.insert(
            "guid_shape".to_owned(),
            json!(classify_guid_shape(Some(&self.guid))),
        );
        payload.insert("guid_length".to_owned(), json!(self.guid.chars().count()));
        payload.insert("is_current_device".to_owned(), json!(is_current_device));
        if full_guid {
            payload.insert("guid".to_owned(), json!(self.guid));
        }
        Value::Object(payload)
    }
}

/// Numeric pod id from the session's `itspod`/`pod` cookie (hiro `resolve_store_pod`).
pub fn resolve_store_pod(session: &StoreSession) -> Option<String> {
    let jar = lock_mutex(&session.cookies);
    for cookie in &jar.cookies {
        if cookie.name.eq_ignore_ascii_case("itspod") || cookie.name.eq_ignore_ascii_case("pod") {
            let value = cookie.value.trim();
            if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) {
                return Some(value.to_owned());
            }
        }
    }
    None
}

/// Lowercased host of an `https://` URL, else `None` (tolerates `user@host:port`).
fn https_host(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://")?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let authority = authority.rsplit_once('@').map(|(_, h)| h).unwrap_or(authority);
    let host = authority.split(':').next().unwrap_or("");
    if host.is_empty() {
        None
    } else {
        Some(host.to_ascii_lowercase())
    }
}

/// `^p\d+-buy\.itunes\.apple\.com$` (hiro `_POD_BUY_HOST_RE`); input assumed lowercased.
fn is_pod_buy_host(host: &str) -> bool {
    let Some(rest) = host.strip_prefix('p') else {
        return false;
    };
    let Some((digits, suffix)) = rest.split_once("-buy.itunes.apple.com") else {
        return false;
    };
    // `suffix` empty == host ends exactly at the pattern (the regex `$` anchor).
    suffix.is_empty() && !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

/// Rewrite a generic `buy.itunes.apple.com` URL to `p<pod>-buy…`
/// (hiro `_apply_pod_to_buy_url`), preserving any port.
fn apply_pod_to_buy_url(url: &str, pod: Option<&str>) -> String {
    let clean_pod = pod.unwrap_or("").trim();
    if clean_pod.is_empty() || !clean_pod.bytes().all(|b| b.is_ascii_digit()) {
        return url.to_owned();
    }
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_owned();
    };
    let (authority, tail) = match rest.find(['/', '?', '#']) {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => (h, Some(p)),
        _ => (authority, None),
    };
    if !host.eq_ignore_ascii_case(DEFAULT_BUY_HOST) {
        return url.to_owned();
    }
    let mut netloc = format!("p{clean_pod}-{DEFAULT_BUY_HOST}");
    if let Some(port) = port {
        netloc.push(':');
        netloc.push_str(port);
    }
    format!("{scheme}://{netloc}{tail}")
}

/// Resolve (manageDevicesSlotInfo URL, removeDeviceSlot template URL)
/// (hiro `resolve_device_slot_urls`).
pub fn resolve_device_slot_urls(pod: Option<&str>, bag: &Value) -> Result<(String, String)> {
    let clean_pod = pod.unwrap_or("").trim().to_owned();
    if !clean_pod.is_empty() && !clean_pod.bytes().all(|b| b.is_ascii_digit()) {
        return Err(Error::new(format!("invalid pod identifier: {pod:?}")));
    }
    let default_host = if clean_pod.is_empty() {
        DEFAULT_BUY_HOST.to_owned()
    } else {
        format!("p{clean_pod}-{DEFAULT_BUY_HOST}")
    };
    let bag_remove = bag.get("removeDeviceSlot").and_then(Value::as_str);
    let bag_list = bag.get("manageDevicesSlotInfo").and_then(Value::as_str);
    let bag_summary = bag.get("accountSummary").and_then(Value::as_str);

    let mut derived_host = default_host.clone();
    for candidate in [bag_remove, bag_summary].into_iter().flatten() {
        if let Some(host) = https_host(candidate) {
            if is_pod_buy_host(&host) {
                derived_host = host;
                break;
            }
            if host == DEFAULT_BUY_HOST && clean_pod.is_empty() {
                derived_host = host;
            }
        }
    }

    let list_path = MANAGE_DEVICES_SLOT_INFO_PATH;
    let remove_path = REMOVE_DEVICE_SLOT_PATH;
    let list_url = match bag_list {
        Some(url) if url.starts_with("https://") => apply_pod_to_buy_url(url, Some(&clean_pod)),
        _ => format!("https://{derived_host}{list_path}"),
    };
    let remove_template = match bag_remove {
        Some(url) if url.starts_with("https://") => apply_pod_to_buy_url(url, Some(&clean_pod)),
        _ => format!("https://{derived_host}{remove_path}"),
    };
    Ok((list_url, remove_template))
}

/// Decode a remote response body (JSON or plist) into a JSON value
/// (hiro `_decode_remote_body`). `None` for unparseable/unsupported bodies.
pub fn decode_remote_body(body: &[u8]) -> Option<Value> {
    let trimmed = trim_ascii_start(body);
    if trimmed.is_empty() {
        return Some(json!({}));
    }
    match trimmed[0] {
        b'{' | b'[' => serde_json::from_slice(trimmed).ok(),
        b'<' => {
            let parsed = plist::from_bytes::<plist::Value>(body).ok()?;
            serde_json::to_value(parsed).ok()
        }
        _ => None,
    }
}

fn trim_ascii_start(bytes: &[u8]) -> &[u8] {
    let mut start = 0;
    while start < bytes.len() && bytes[start].is_ascii_whitespace() {
        start += 1;
    }
    &bytes[start..]
}

/// Whether a rendered device-slot error is the fresh-authentication refusal
/// produced by [`parse_device_slots_response`] / [`parse_remove_slot_response`].
pub fn is_reauth_error(message: &str) -> bool {
    message.contains("fresh authentication and SAP signing")
}

/// Whether the response signals a fresh-authentication requirement
/// (hiro `_is_reauth_required`).
pub fn is_reauth_required(status: u16, doc: &Value) -> bool {
    if status == 401 {
        return true;
    }
    let Some(doc) = doc.as_object() else {
        return false;
    };
    if str_field(doc, "failureType") == "5008" {
        return true;
    }
    if str_field(doc, "errorMessageKey") == "MZCommerce.NoAuthorization" {
        return true;
    }
    if let Some(dialog) = doc.get("dialog").and_then(Value::as_object) {
        if str_field(dialog, "explanationKey") == "AuthDialogAdaptor.AuthRequired_explanation" {
            return true;
        }
        if str_field(dialog, "kind").eq_ignore_ascii_case("authorization") {
            return true;
        }
    }
    if let Some(metrics) = doc.get("metrics").and_then(Value::as_object) {
        if str_field(metrics, "dialogId") == "MZFinance.AccountSummaryLoginRequired" {
            return true;
        }
    }
    false
}

fn str_field(obj: &Map<String, Value>, key: &str) -> String {
    match obj.get(key) {
        Some(Value::String(s)) => s.trim().to_owned(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

fn scalar_to_string(value: &Value) -> String {
    match value {
        Value::String(s) => s.trim().to_owned(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn first_non_empty(obj: &Map<String, Value>, keys: &[&str]) -> String {
    for key in keys {
        let value = str_field(obj, key);
        if !value.is_empty() {
            return value;
        }
    }
    String::new()
}

/// Summarize a remote error document (hiro `_extract_remote_error`, minus hints).
pub fn extract_remote_error(doc: &Value) -> String {
    let Some(doc) = doc.as_object() else {
        return String::new();
    };
    let mut parts: Vec<String> = Vec::new();
    let failure = str_field(doc, "failureType");
    if !failure.is_empty() {
        parts.push(format!("failureType={failure}"));
    }
    let error_code = match doc.get("errorCode") {
        Some(v) if !v.is_boolean() => scalar_to_string(v),
        _ => String::new(),
    };
    if !error_code.is_empty() && error_code != "0" {
        parts.push(format!("errorCode={error_code}"));
    }
    if let Some(Value::Number(n)) = doc.get("status") {
        if let Some(i) = n.as_i64() {
            if i != 0 {
                parts.push(format!("status={i}"));
            }
        }
    }
    let msg_key = str_field(doc, "errorMessageKey");
    if !msg_key.is_empty() {
        parts.push(format!("key={msg_key}"));
    }
    let msg = first_non_empty(doc, &["customerMessage", "errorMessage", "message"]);
    if !msg.is_empty() {
        parts.push(msg.clone());
    }
    if let Some(dialog) = doc.get("dialog").and_then(Value::as_object) {
        let dmsg = str_field(dialog, "message");
        let dexp = str_field(dialog, "explanation");
        if !dmsg.is_empty() && !msg.contains(&dmsg) {
            parts.push(dmsg);
        }
        if !dexp.is_empty() {
            parts.push(dexp);
        }
    }
    parts.join("; ")
}

/// Parse a `manageDevicesSlotInfo` response into slots
/// (hiro `parse_device_slots_response`).
pub fn parse_device_slots_response(status: u16, body: &[u8]) -> Result<Vec<RemoteDeviceSlot>> {
    let doc = decode_remote_body(body).unwrap_or(Value::Null);
    if is_reauth_required(status, &doc) {
        return Err(Error::new(format!(
            "Remote device slot query requires fresh authentication: {REMOTE_SLOT_REAUTH_GUIDANCE}"
        )));
    }
    if status != 200 {
        let detail = extract_remote_error(&doc);
        let mut msg = format!("Remote device slot query failed (HTTP {status})");
        if !detail.is_empty() {
            msg.push_str(": ");
            msg.push_str(&detail);
        }
        return Err(Error::new(msg));
    }
    let Some(doc_obj) = doc.as_object() else {
        return Err(Error::new(
            "Remote device slot response is not a valid JSON/plist object",
        ));
    };
    let err_detail = extract_remote_error(&doc);
    if !err_detail.is_empty() && !doc_obj.contains_key("devicesSlotInfo") {
        return Err(Error::new(format!(
            "Remote device slot query was rejected: {err_detail}"
        )));
    }
    let Some(raw_slots) = doc_obj.get("devicesSlotInfo").and_then(Value::as_array) else {
        return Err(Error::new(
            "Remote response is missing the devicesSlotInfo list field",
        ));
    };
    let mut slots: Vec<RemoteDeviceSlot> = Vec::new();
    for entry in raw_slots {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let guid = str_field(obj, "guid");
        if guid.is_empty() {
            continue;
        }
        let days_remaining = match obj.get("daysRemaining") {
            Some(v) if !v.is_null() => {
                let s = scalar_to_string(v);
                if s.is_empty() {
                    None
                } else {
                    Some(s)
                }
            }
            _ => None,
        };
        slots.push(RemoteDeviceSlot {
            guid,
            device_name: str_field(obj, "deviceName"),
            product_name: str_field(obj, "productName"),
            register_date: str_field(obj, "registerDate"),
            unlink_disabled: obj
                .get("isUnlinkDisabled")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            days_remaining,
            raw: entry.clone(),
        });
    }
    // Server ordering is non-deterministic; sort stably (newest register_date
    // first, guid ascending tie-breaker) so 1-based indices are reproducible.
    slots.sort_by(|a, b| a.guid.to_lowercase().cmp(&b.guid.to_lowercase()));
    slots.sort_by(|a, b| b.register_date.cmp(&a.register_date));
    Ok(slots)
}

/// Collect lowercase local guid/store_guid identifiers from `device.json` files
/// (hiro `_collect_local_device_guids`), used to flag the current device.
pub fn collect_local_device_guids(dirs: &[Option<&Path>]) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    for dir in dirs.iter().filter_map(|d| *d) {
        let dev_path = dir.join(crate::device_admin::DEVICE_FILE);
        if !dev_path.is_file() {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&dev_path) else {
            continue;
        };
        let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        for key in ["guid", "store_guid"] {
            if let Some(v) = obj.get(key).and_then(Value::as_str) {
                let v = v.trim();
                if !v.is_empty() {
                    found.insert(v.to_lowercase());
                }
            }
        }
    }
    found
}

/// Query remote account bound device slots via `manageDevicesSlotInfo`
/// (hiro `list_remote_device_slots`). Assembles the store client (bag + SAP,
/// degrading to no-SAP on handshake failure) from the stored session, then
/// lists and summarizes the slots.
pub fn list_device_slots(
    runtime: &Runtime,
    store_state: Option<&str>,
    full_guid: bool,
    local_guid_dirs: &[Option<&Path>],
) -> Result<Value> {
    let (client, session, bag, pod) = open_slot_context(runtime, store_state)?;
    let (list_url, _remove_template) = resolve_device_slot_urls(pod.as_deref(), &bag)?;

    let mut headers = BTreeMap::new();
    headers.insert("Accept".to_owned(), "application/json".to_owned());
    let response = client.request(&session, &list_url, b"", "GET", Some(&headers), None, true)?;
    let slots = parse_device_slots_response(response.status, &response.body)?;

    let local_guids = collect_local_device_guids(local_guid_dirs);
    let removable_count = slots.iter().filter(|s| s.removable()).count();
    let slot_dicts: Vec<Value> = slots
        .iter()
        .enumerate()
        .map(|(idx, slot)| {
            slot.to_dict(
                Some(idx + 1),
                full_guid,
                local_guids.contains(&slot.guid.to_lowercase()),
            )
        })
        .collect();
    Ok(json!({
        "endpoint": list_url,
        "pod": pod,
        "total": slots.len(),
        "limit": MAX_DEVICE_SLOTS,
        "removable_count": removable_count,
        "locked_count": slots.len().saturating_sub(removable_count),
        "at_limit": (slots.len() as i64) >= MAX_DEVICE_SLOTS,
        "slots": slot_dicts,
    }))
}

/// Assemble the store client (bag + SAP, degrading to no-SAP on handshake
/// failure) + session + pod from the stored session (shared by `list_device_slots`
/// and `remove_device_slot`).
fn open_slot_context(
    runtime: &Runtime,
    store_state: Option<&str>,
) -> Result<(StoreClient<TracedHttp>, StoreSession, Value, Option<String>)> {
    let profile = runtime.store_profile(store_state)?.ok_or_else(|| {
        Error::new("no store profile found; run `reprise login` (or `reprise device new`) first")
    })?;
    let inner: Arc<dyn HttpAll> = Arc::clone(&runtime.http);
    let traced = TracedHttp::new(inner, Arc::clone(&runtime.clock), true);
    let mut client = port::make_store_client(
        traced,
        &profile,
        None,
        Some(Arc::clone(&runtime.clock)),
        &runtime.user_agent,
    )?;
    let bag = client.load_bag(None)?;
    // Open SAP so slot requests are signed; on handshake failure keep going
    // without it (hiro) — the server response will report auth status.
    if let Ok(sap) = port::open_sap_via_port(&runtime.http, &mut client, "android") {
        client.set_sap(Box::new(sap));
    }
    let session = runtime.store_session()?;
    let pod = resolve_store_pod(&session);
    Ok((client, session, bag, pod))
}

/// Percent-encode for URL path segments (hiro `quote(guid, safe=".")`):
/// unreserved characters and `.` pass through, everything else becomes `%XX`.
fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'.' | b'-' | b'_' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Safely substitute `{guid}` into the removeDeviceSlot template
/// (hiro `format_remove_slot_url`).
pub fn format_remove_slot_url(template: &str, guid: &str) -> Result<String> {
    let clean = guid.trim();
    if clean.is_empty() {
        return Err(Error::new("device slot guid must not be empty"));
    }
    // hiro `_GUID_UNSAFE_RE = [\s/\\?#%]`
    if clean
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '/' | '\\' | '?' | '#' | '%'))
    {
        return Err(Error::new("device slot guid contains invalid URL characters"));
    }
    let encoded = percent_encode(clean);
    if template.contains("{guid}") {
        Ok(template.replace("{guid}", &encoded))
    } else {
        Ok(format!("{}/{}", template.trim_end_matches('/'), encoded))
    }
}

/// Select exactly one slot by 1-based index or exact/prefix GUID
/// (hiro `_match_slot_target`).
pub fn match_slot_target(
    slots: &[RemoteDeviceSlot],
    guid: Option<&str>,
    index: Option<usize>,
) -> Result<(usize, RemoteDeviceSlot)> {
    let clean_guid = guid.unwrap_or("").trim();
    if !clean_guid.is_empty() && index.is_some() {
        return Err(Error::new("specify either guid or slot_index, not both"));
    }
    if clean_guid.is_empty() && index.is_none() {
        return Err(Error::new("must specify a target --guid or --index to unbind"));
    }
    if slots.is_empty() {
        return Err(Error::new("account currently has no bound remote device slots"));
    }
    if let Some(slot_index) = index {
        if slot_index < 1 || slot_index > slots.len() {
            return Err(Error::new(format!(
                "slot index {slot_index} out of range (1..{})",
                slots.len()
            )));
        }
        return Ok((slot_index, slots[slot_index - 1].clone()));
    }
    let target_lower = clean_guid.to_lowercase();
    for (idx, slot) in slots.iter().enumerate() {
        if slot.guid.to_lowercase() == target_lower {
            return Ok((idx + 1, slot.clone()));
        }
    }
    if clean_guid.chars().count() < MIN_GUID_PREFIX_LEN {
        return Err(Error::new(format!(
            "no exact GUID match and prefix too short (need at least {MIN_GUID_PREFIX_LEN} characters)"
        )));
    }
    let matches: Vec<(usize, RemoteDeviceSlot)> = slots
        .iter()
        .enumerate()
        .filter(|(_, slot)| slot.guid.to_lowercase().starts_with(&target_lower))
        .map(|(idx, slot)| (idx + 1, slot.clone()))
        .collect();
    if matches.len() == 1 {
        return Ok(matches.into_iter().next().expect("single match"));
    }
    if !matches.is_empty() {
        return Err(Error::new(format!(
            "GUID prefix matched {} slots; provide a longer prefix or full GUID",
            matches.len()
        )));
    }
    Err(Error::new(format!(
        "no remote device slot matches GUID {}",
        mask_identifier(clean_guid)
    )))
}

/// Validate and parse a removeDeviceSlot response (hiro `parse_remove_slot_response`).
pub fn parse_remove_slot_response(status: u16, body: &[u8], guid: &str) -> Result<Value> {
    let doc = decode_remote_body(body).unwrap_or(Value::Null);
    if is_reauth_required(status, &doc) {
        return Err(Error::new(format!(
            "Remote device slot unbind requires fresh authentication: {REMOTE_SLOT_REAUTH_GUIDANCE}"
        )));
    }
    if status != 200 && status != 204 {
        let detail = extract_remote_error(&doc);
        let mut msg = format!("Remote device slot unbind failed (HTTP {status})");
        if !detail.is_empty() {
            msg.push_str(": ");
            msg.push_str(&detail);
        }
        return Err(Error::new(msg));
    }
    if let Some(doc_obj) = doc.as_object() {
        let err_detail = extract_remote_error(&doc);
        if !err_detail.is_empty() {
            return Err(Error::new(format!(
                "Remote device slot unbind was rejected: {err_detail}"
            )));
        }
        let success_false = doc_obj.get("success").and_then(Value::as_bool) == Some(false);
        let removed_false = doc_obj.get("removed").and_then(Value::as_bool) == Some(false);
        if success_false || removed_false {
            return Err(Error::new("Remote device slot unbind reported a failure status"));
        }
    }
    Ok(json!({
        "removed": true,
        "http_status": status,
        "guid_preview": mask_identifier(guid),
        "response": if doc.is_object() { doc } else { json!({}) },
    }))
}

/// Unbind a remote device slot via `removeDeviceSlot/{guid}`
/// (hiro `remove_remote_device_slot`). Destructive: requires `yes`. By default
/// queries `manageDevicesSlotInfo` first to verify the target, resolve an index
/// prefix, and fail fast on cooldown-locked slots (`isUnlinkDisabled`).
pub fn remove_device_slot(
    runtime: &Runtime,
    store_state: Option<&str>,
    guid: Option<&str>,
    index: Option<usize>,
    skip_preflight: bool,
    yes: bool,
    local_guid_dirs: &[Option<&Path>],
) -> Result<Value> {
    if !yes {
        return Err(Error::new(
            "Remote device slot unbind is irreversible and requires --yes. Next: pass --yes to confirm.",
        ));
    }
    let clean_guid = guid.unwrap_or("").trim().to_owned();
    if !clean_guid.is_empty() && index.is_some() {
        return Err(Error::new(
            "Cannot specify both --guid and --index. Next: pass only one selector.",
        ));
    }
    if clean_guid.is_empty() && index.is_none() {
        return Err(Error::new(
            "A target slot selector is required. Next: pass either --guid or --index.",
        ));
    }
    if skip_preflight && clean_guid.is_empty() {
        return Err(Error::new(
            "--index requires querying the slot list first and cannot be combined with --skip-preflight. Next: pass --guid or omit --skip-preflight.",
        ));
    }

    let (client, session, bag, pod) = open_slot_context(runtime, store_state)?;
    let (list_url, remove_template) = resolve_device_slot_urls(pod.as_deref(), &bag)?;

    let mut matched_guid = clean_guid.clone();
    let mut matched_index = index;
    let mut matched_slot: Option<RemoteDeviceSlot> = None;
    let mut total_before: Option<usize> = None;

    if !skip_preflight {
        let mut headers = BTreeMap::new();
        headers.insert("Accept".to_owned(), "application/json".to_owned());
        let list_resp =
            client.request(&session, &list_url, b"", "GET", Some(&headers), None, true)?;
        let slots = parse_device_slots_response(list_resp.status, &list_resp.body)?;
        total_before = Some(slots.len());
        let guid_arg = if clean_guid.is_empty() {
            None
        } else {
            Some(clean_guid.as_str())
        };
        let (idx, slot) = match_slot_target(&slots, guid_arg, index)?;
        matched_index = Some(idx);
        matched_guid = slot.guid.clone();
        matched_slot = Some(slot);
    }

    let remove_url = format_remove_slot_url(&remove_template, &matched_guid)?;
    let local_guids = collect_local_device_guids(local_guid_dirs);

    if let Some(slot) = matched_slot.as_ref() {
        if slot.unlink_disabled {
            let rem = slot
                .days_remaining
                .as_deref()
                .map(|d| format!(" ({d})"))
                .unwrap_or_default();
            let label = if slot.device_name.is_empty() {
                mask_identifier(&slot.guid)
            } else {
                slot.device_name.clone()
            };
            return Err(Error::new(format!(
                "Target device {label} is in an unbind cooldown lock{rem} and cannot be removed yet. Next: wait for the cooldown period to expire or unbind a different slot."
            )));
        }
    }

    // Try POST then DELETE (hiro): some endpoints answer 405 to one of them.
    let attempt_methods = ["POST", "DELETE"];
    let attempt_count = attempt_methods.len();
    let mut last_status = 0u16;
    let mut last_body: Vec<u8> = Vec::new();
    let mut used_method = "POST";
    for (i, http_method) in attempt_methods.into_iter().enumerate() {
        used_method = http_method;
        let req_body: &[u8] = if http_method == "POST" { b"{}" } else { b"" };
        let mut req_headers = BTreeMap::new();
        req_headers.insert("Accept".to_owned(), "application/json".to_owned());
        if !req_body.is_empty() {
            req_headers.insert("Content-Type".to_owned(), "application/json".to_owned());
        }
        let resp = client.request(
            &session,
            &remove_url,
            req_body,
            http_method,
            Some(&req_headers),
            None,
            true,
        )?;
        last_status = resp.status;
        last_body = resp.body;
        if resp.status == 405 && i + 1 < attempt_count {
            continue;
        }
        break;
    }

    let parsed = parse_remove_slot_response(last_status, &last_body, &matched_guid)?;
    let target_summary = match matched_slot.as_ref() {
        Some(slot) => slot.to_dict(
            matched_index,
            false,
            local_guids.contains(&slot.guid.to_lowercase()),
        ),
        None => json!({
            "guid_preview": mask_identifier(&matched_guid),
            "guid_shape": classify_guid_shape(Some(&matched_guid)),
            "guid_length": matched_guid.chars().count(),
            "is_current_device": local_guids.contains(&matched_guid.to_lowercase()),
        }),
    };
    Ok(json!({
        "removed": true,
        "method": used_method,
        "http_status": parsed["http_status"],
        "pod": pod,
        "endpoint": remove_template,
        "target": target_summary,
        "total_slots_before": total_before,
        "response": parsed["response"],
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use reprise_auth::store::{Cookie, CookieJar, StoreSession};
    use serde_json::json;
    use std::sync::Mutex;

    fn session_with_pod(cookie: Option<(&str, &str)>) -> StoreSession {
        let mut jar = CookieJar::new();
        if let Some((name, value)) = cookie {
            jar.cookies.push(Cookie {
                name: name.to_owned(),
                value: value.to_owned(),
                domain: "apple.com".to_owned(),
                path: "/".to_owned(),
                expires: None,
            });
        }
        StoreSession {
            guid: "g".to_owned(),
            user_agent: "ua".to_owned(),
            machine_id: "m".to_owned(),
            storefront: "143465-2,31".to_owned(),
            cookies: Mutex::new(jar),
            account: json!({}),
        }
    }

    #[test]
    fn resolve_pod_reads_itspod_cookie() {
        assert_eq!(
            resolve_store_pod(&session_with_pod(Some(("itspod", "31")))).as_deref(),
            Some("31")
        );
        assert_eq!(
            resolve_store_pod(&session_with_pod(Some(("pod", "42")))).as_deref(),
            Some("42")
        );
        assert_eq!(
            resolve_store_pod(&session_with_pod(Some(("POD", "7")))).as_deref(),
            Some("7")
        );
        assert_eq!(resolve_store_pod(&session_with_pod(Some(("itspod", "abc")))), None);
        assert_eq!(resolve_store_pod(&session_with_pod(None)), None);
    }

    #[test]
    fn slot_urls_use_pod_host() {
        let (list, remove) = resolve_device_slot_urls(Some("31"), &json!({})).unwrap();
        assert_eq!(
            list,
            "https://p31-buy.itunes.apple.com/account/v1/devices/manageDevicesSlotInfo"
        );
        assert_eq!(
            remove,
            "https://p31-buy.itunes.apple.com/account/v1/devices/removeDeviceSlot/{guid}"
        );
    }

    #[test]
    fn slot_urls_prefer_bag_endpoints() {
        let bag = json!({
            "manageDevicesSlotInfo": "https://p99-buy.itunes.apple.com/account/v1/devices/manageDevicesSlotInfo",
            "removeDeviceSlot": "https://p99-buy.itunes.apple.com/account/v1/devices/removeDeviceSlot/{guid}",
        });
        let (list, remove) = resolve_device_slot_urls(Some("31"), &bag).unwrap();
        assert!(list.starts_with("https://p99-buy.itunes.apple.com/"));
        assert!(remove.contains("removeDeviceSlot"));
    }

    #[test]
    fn slot_urls_derive_host_from_account_summary() {
        let bag = json!({"accountSummary": "https://p77-buy.itunes.apple.com/accountSummary"});
        let (list, _) = resolve_device_slot_urls(None, &bag).unwrap();
        assert!(list.starts_with("https://p77-buy.itunes.apple.com/"));
    }

    #[test]
    fn slot_urls_reject_non_numeric_pod() {
        assert!(resolve_device_slot_urls(Some("abc"), &json!({})).is_err());
    }

    #[test]
    fn apply_pod_rewrites_buy_host() {
        assert_eq!(
            apply_pod_to_buy_url("https://buy.itunes.apple.com/account/v1/x", Some("31")),
            "https://p31-buy.itunes.apple.com/account/v1/x"
        );
        assert_eq!(
            apply_pod_to_buy_url("https://p99-buy.itunes.apple.com/x", Some("31")),
            "https://p99-buy.itunes.apple.com/x"
        );
        assert_eq!(
            apply_pod_to_buy_url("https://buy.itunes.apple.com/x", None),
            "https://buy.itunes.apple.com/x"
        );
    }

    #[test]
    fn parse_slots_sorts_by_register_date_desc() {
        let body = json!({
            "devicesSlotInfo": [
                {"guid": "aaa", "deviceName": "Old", "registerDate": "2020-01-01", "productName": "iPhone"},
                {"guid": "bbb", "deviceName": "New", "registerDate": "2024-01-01", "productName": "Mac"},
                {"guid": "ccc", "deviceName": "Mid", "registerDate": "2024-01-01", "productName": "iPad", "isUnlinkDisabled": true}
            ]
        });
        let slots = parse_device_slots_response(200, body.to_string().as_bytes()).unwrap();
        assert_eq!(slots[0].guid, "bbb");
        assert_eq!(slots[1].guid, "ccc");
        assert_eq!(slots[2].guid, "aaa");
        assert!(slots[1].unlink_disabled);
        assert!(slots[0].removable());
    }

    #[test]
    fn parse_slots_reauth_5008() {
        let body = json!({"failureType": "5008"});
        let err = parse_device_slots_response(200, body.to_string().as_bytes()).unwrap_err();
        assert!(err.to_string().contains("fresh authentication"));
    }

    #[test]
    fn parse_slots_http_error() {
        let err = parse_device_slots_response(500, b"{}").unwrap_err();
        assert!(err.to_string().contains("HTTP 500"));
    }

    #[test]
    fn parse_slots_missing_field() {
        let err = parse_device_slots_response(200, b"{\"other\":1}").unwrap_err();
        assert!(err.to_string().contains("devicesSlotInfo"));
    }

    #[test]
    fn decode_body_variants() {
        assert_eq!(decode_remote_body(b""), Some(json!({})));
        assert_eq!(decode_remote_body(b"   "), Some(json!({})));
        assert_eq!(decode_remote_body(b"{\"a\":1}"), Some(json!({"a":1})));
        assert_eq!(decode_remote_body(b"[1,2]"), Some(json!([1,2])));
        assert_eq!(decode_remote_body(b"not json"), None);
        let plist = b"<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\">\n<dict><key>a</key><string>b</string></dict>\n</plist>";
        assert!(decode_remote_body(plist).is_some(), "plist body should decode");
    }

    #[test]
    fn reauth_detection() {
        assert!(is_reauth_required(401, &json!({})));
        assert!(is_reauth_required(200, &json!({"failureType": "5008"})));
        assert!(is_reauth_required(
            200,
            &json!({"errorMessageKey": "MZCommerce.NoAuthorization"})
        ));
        assert!(is_reauth_required(200, &json!({"dialog": {"kind": "Authorization"}})));
        assert!(is_reauth_required(
            200,
            &json!({"metrics": {"dialogId": "MZFinance.AccountSummaryLoginRequired"}})
        ));
        assert!(!is_reauth_required(200, &json!({"devicesSlotInfo": []})));
    }

    #[test]
    fn reauth_error_message_is_recognized() {
        let body = json!({"failureType": "5008"});
        let err = parse_device_slots_response(200, body.to_string().as_bytes()).unwrap_err();
        assert!(is_reauth_error(&err.to_string()));
        assert!(!is_reauth_error("Remote device slot query failed (HTTP 500)"));
    }

    #[test]
    fn extract_error_summarizes() {
        let doc = json!({"failureType": "5000", "errorCode": 100, "customerMessage": "Nope", "errorMessageKey": "MZCommerce.X"});
        let s = extract_remote_error(&doc);
        assert!(s.contains("failureType=5000"));
        assert!(s.contains("errorCode=100"));
        assert!(s.contains("key=MZCommerce.X"));
        assert!(s.contains("Nope"));
    }

    #[test]
    fn slot_to_dict_masks_guid() {
        let slot = RemoteDeviceSlot {
            guid: "abcdef1234567890abcdef1234567890abcdef12".to_owned(),
            device_name: "My iPhone".to_owned(),
            product_name: "iPhone".to_owned(),
            register_date: "2024-01-01".to_owned(),
            unlink_disabled: false,
            days_remaining: Some("30".to_owned()),
            raw: json!({}),
        };
        let d = slot.to_dict(Some(1), false, true);
        assert_eq!(d["index"], json!(1));
        assert_eq!(d["device_name"], json!("My iPhone"));
        assert_eq!(d["removable"], json!(true));
        assert_eq!(d["is_current_device"], json!(true));
        assert_eq!(d["guid_length"], json!(40));
        assert!(d["guid_preview"].as_str().unwrap().contains("..."));
        assert!(d.get("guid").is_none());
        let d2 = slot.to_dict(None, true, false);
        assert_eq!(d2["guid"], json!(slot.guid));
        assert!(d2.get("index").is_none());
    }

    #[test]
    fn collect_local_guids_from_device_json() {
        let dir =
            std::env::temp_dir().join(format!("reprise_dev_remote_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("device.json"), r#"{"guid": "ABCDEF", "store_guid": "12345"}"#)
            .unwrap();
        let guids = collect_local_device_guids(&[Some(dir.as_path())]);
        assert!(guids.contains("abcdef"));
        assert!(guids.contains("12345"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn sample_slots() -> Vec<RemoteDeviceSlot> {
        vec![
            RemoteDeviceSlot {
                guid: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned(),
                device_name: "A".to_owned(),
                product_name: "iPhone".to_owned(),
                register_date: "2024-01-01".to_owned(),
                unlink_disabled: false,
                days_remaining: None,
                raw: json!({}),
            },
            RemoteDeviceSlot {
                guid: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".to_owned(),
                device_name: "B".to_owned(),
                product_name: "Mac".to_owned(),
                register_date: "2023-01-01".to_owned(),
                unlink_disabled: true,
                days_remaining: Some("5".to_owned()),
                raw: json!({}),
            },
            RemoteDeviceSlot {
                guid: "cccccccccccccccc".to_owned(),
                device_name: "C".to_owned(),
                product_name: "iPad".to_owned(),
                register_date: "2022-01-01".to_owned(),
                unlink_disabled: false,
                days_remaining: None,
                raw: json!({}),
            },
        ]
    }

    #[test]
    fn match_target_by_index() {
        let slots = sample_slots();
        let (idx, slot) = match_slot_target(&slots, None, Some(2)).unwrap();
        assert_eq!(idx, 2);
        assert_eq!(slot.guid, "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb");
        assert!(match_slot_target(&slots, None, Some(0)).is_err());
        assert!(match_slot_target(&slots, None, Some(4)).is_err());
    }

    #[test]
    fn match_target_by_guid_exact_and_prefix() {
        let slots = sample_slots();
        // Exact match (case-insensitive).
        let (idx, _) = match_slot_target(&slots, Some(slots[0].guid.as_str()), None).unwrap();
        assert_eq!(idx, 1);
        let upper = slots[0].guid.to_uppercase();
        let (idx, _) = match_slot_target(&slots, Some(upper.as_str()), None).unwrap();
        assert_eq!(idx, 1);
        // Unique prefix (>= MIN_GUID_PREFIX_LEN chars).
        let (idx, _) = match_slot_target(&slots, Some("bbbbbb"), None).unwrap();
        assert_eq!(idx, 2);
        // Prefix too short (< MIN_GUID_PREFIX_LEN).
        assert!(match_slot_target(&slots, Some("bb"), None).is_err());
        // No match.
        assert!(match_slot_target(&slots, Some("zzzzzz"), None).is_err());
    }

    #[test]
    fn match_target_validation() {
        let slots = sample_slots();
        assert!(match_slot_target(&slots, Some("aaaa"), Some(1)).is_err());
        assert!(match_slot_target(&slots, None, None).is_err());
        assert!(match_slot_target(&[], None, Some(1)).is_err());
    }

    #[test]
    fn format_remove_url_substitutes_guid() {
        let url = format_remove_slot_url(
            "https://p31-buy.itunes.apple.com/account/v1/devices/removeDeviceSlot/{guid}",
            "abc123",
        )
        .unwrap();
        assert_eq!(
            url,
            "https://p31-buy.itunes.apple.com/account/v1/devices/removeDeviceSlot/abc123"
        );
        let url2 = format_remove_slot_url("https://x.com/removeDeviceSlot/", "abc").unwrap();
        assert_eq!(url2, "https://x.com/removeDeviceSlot/abc");
        assert!(format_remove_slot_url("https://x.com/{guid}", "").is_err());
        assert!(format_remove_slot_url("https://x.com/{guid}", "a/b").is_err());
        assert!(format_remove_slot_url("https://x.com/{guid}", "a b").is_err());
    }

    #[test]
    fn parse_remove_response_ok_and_errors() {
        let r = parse_remove_slot_response(200, b"{}", "abc").unwrap();
        assert_eq!(r["removed"], json!(true));
        assert_eq!(r["http_status"], json!(200));
        assert!(parse_remove_slot_response(204, b"", "abc").is_ok());
        assert!(parse_remove_slot_response(200, b"{\"failureType\":\"5008\"}", "abc")
            .unwrap_err()
            .to_string()
            .contains("fresh authentication"));
        assert!(parse_remove_slot_response(500, b"{}", "abc")
            .unwrap_err()
            .to_string()
            .contains("HTTP 500"));
        assert!(parse_remove_slot_response(200, b"{\"success\":false}", "abc")
            .unwrap_err()
            .to_string()
            .contains("failure status"));
    }
}