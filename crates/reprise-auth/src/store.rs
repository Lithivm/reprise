use std::collections::BTreeMap;
use std::sync::Mutex;

use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use reprise_crypto::{Error, Result};
use reprise_net::error::service_error_hint;
use reprise_net::{HttpGet, HttpPost, HttpResponse};
use serde_json::{Map, Value};

use crate::adi_state::{PROFILE_GRANDSLAM, PROFILE_STORE};
use crate::identity::normalize_android_user_agent;
use crate::profile::{decode_document, storefront_region, DeviceProfile};
use crate::sap::SapSession;

pub use crate::profile::STORE_BAG_URL;

pub const DEFAULT_STOREFRONT: &str = "143441";
pub const AMD_DATA_HEADER: &str = "X-Apple-AMD-Data";
pub const AMD_ACTION_HEADER: &str = "X-Apple-AMD-Action";
pub const DEFAULT_AGENT: &str = "Music/6.0 Android/14 model/Pixel 8 build/1447 (dt:66)";

fn current_time() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs_f64())
        .unwrap_or(0.0)
}

fn py_str(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Bool(true)) => "True".to_owned(),
        Some(Value::Bool(false)) => "False".to_owned(),
        Some(other) => other.to_string(),
    }
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Number(number)) => number.as_f64().map(|n| n != 0.0).unwrap_or(false),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(map)) => !map.is_empty(),
    }
}

fn header(headers: &[(String, String)], name: &str) -> String {
    headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.clone())
        .unwrap_or_default()
}

fn b64decode_padded(text: &str) -> Result<Vec<u8>> {
    let padding = (4 - text.len() % 4) % 4;
    let padded = format!("{text}{}", "=".repeat(padding));
    BASE64_STANDARD
        .decode(padded)
        .map_err(|e| Error::new(e.to_string()))
}

/// Split a URL into `(host, path)` using hostnames without ports.
fn url_host_path(url: &str) -> (String, String) {
    let without_scheme = url.split_once("://").map(|(_, rest)| rest).unwrap_or(url);
    let (authority, raw_path) = match without_scheme.split_once('/') {
        Some((authority, rest)) => (authority, format!("/{rest}")),
        None => (without_scheme, "/".to_owned()),
    };
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let host = if let Some(stripped) = host_port.strip_prefix('[') {
        stripped.split(']').next().unwrap_or(stripped).to_owned()
    } else {
        host_port.split(':').next().unwrap_or(host_port).to_owned()
    };
    let path = raw_path
        .split(['?', '#'])
        .next()
        .unwrap_or(&raw_path)
        .to_owned();
    let path = if path.is_empty() { "/".to_owned() } else { path };
    (host, path)
}

/// Single HTTP cookie entry with domain, path, and optional expiry timestamp.
#[derive(Debug, Clone, PartialEq)]
pub struct Cookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    pub expires: Option<f64>,
}

impl Cookie {
    /// Return `true` if this cookie is valid at `now` for `host` and `path`.
    pub fn matches(&self, host: &str, path: &str, now: f64) -> bool {
        if let Some(expires) = self.expires {
            if expires <= now {
                return false;
            }
        }
        let domain = self.domain.trim_start_matches('.').to_lowercase();
        let host = host.to_lowercase();
        if !(host == domain || host.ends_with(&format!(".{domain}"))) {
            return false;
        }
        path.starts_with(&self.path)
    }
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = year - if month <= 2 { 1 } else { 0 };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = year - era * 400;
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn parse_cookie_time(value: &str) -> Option<f64> {
    let cleaned = value.replace(',', " ");
    let parts: Vec<&str> = cleaned.split_whitespace().collect();
    let index = parts.iter().position(|part| {
        !part.is_empty() && part.len() <= 2 && part.chars().all(|c| c.is_ascii_digit())
    })?;
    if index + 3 >= parts.len() {
        return None;
    }
    let day: i64 = parts[index].parse().ok()?;
    let month_name = parts[index + 1].to_ascii_lowercase();
    let month = match month_name.get(..3)? {
        "jan" => 1,
        "feb" => 2,
        "mar" => 3,
        "apr" => 4,
        "may" => 5,
        "jun" => 6,
        "jul" => 7,
        "aug" => 8,
        "sep" => 9,
        "oct" => 10,
        "nov" => 11,
        "dec" => 12,
        _ => return None,
    };
    let year: i64 = parts[index + 2].parse().ok()?;
    let mut clock = parts[index + 3].split(':');
    let hour: i64 = clock.next()?.parse().ok()?;
    let minute: i64 = clock.next()?.parse().ok()?;
    let second: i64 = clock.next().unwrap_or("0").parse().ok()?;
    if !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let days = days_from_civil(year, month, day);
    Some((days * 86400 + hour * 3600 + minute * 60 + second) as f64)
}

/// Lock a shared mutex, recovering from poisoning so one failed request cannot
/// wedge the whole session (mirrors the runtime's `lock_mutex`).
fn lock_mutex<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Minimal in-memory cookie jar supporting `Set-Cookie` updates and header formatting.
#[derive(Debug, Clone, Default)]
pub struct CookieJar {
    pub cookies: Vec<Cookie>,
}

impl CookieJar {
    pub fn new() -> Self {
        Self::default()
    }

    /// Parse `Set-Cookie` headers from a response for `url` into the jar.
    pub fn update_from_headers<K: AsRef<str>, V: AsRef<str>>(
        &mut self,
        url: &str,
        headers: impl IntoIterator<Item = (K, V)>,
    ) {
        let (host, path) = url_host_path(url);
        for (name, value) in headers {
            if !name.as_ref().eq_ignore_ascii_case("set-cookie") {
                continue;
            }
            let value = value.as_ref();
            let parts: Vec<&str> = value.split(';').map(str::trim).collect();
            let Some(first) = parts.first() else {
                continue;
            };
            let Some((key, cookie_value)) = first.split_once('=') else {
                continue;
            };
            let mut cookie = Cookie {
                name: key.trim().to_owned(),
                value: cookie_value.trim().to_owned(),
                domain: host.clone(),
                path: path.clone(),
                expires: None,
            };
            for attribute in &parts[1..] {
                let lowered = attribute.to_lowercase();
                if lowered.starts_with("domain=") {
                    cookie.domain = attribute.split_once('=').map(|(_, v)| v.trim()).unwrap_or("").to_owned();
                } else if lowered.starts_with("path=") {
                    cookie.path = attribute.split_once('=').map(|(_, v)| v.trim()).unwrap_or("").to_owned();
                } else if lowered.starts_with("expires=") {
                    if let Some((_, raw)) = attribute.split_once('=') {
                        cookie.expires = parse_cookie_time(raw.trim());
                    }
                } else if lowered.starts_with("max-age=") {
                    if let Some((_, raw)) = attribute.split_once('=') {
                        if let Ok(seconds) = raw.trim().parse::<i64>() {
                            cookie.expires = Some(current_time() + seconds as f64);
                        }
                    }
                }
            }
            self.cookies
                .retain(|existing| existing.name != cookie.name || existing.domain != cookie.domain);
            self.cookies.push(cookie);
        }
    }

    /// Build the `Cookie` request header value matching `url` at `now`.
    pub fn header_for(&self, url: &str, now: Option<f64>) -> String {
        let now = now.unwrap_or_else(current_time);
        let (host, path) = url_host_path(url);
        let mut matching: Vec<&Cookie> = self
            .cookies
            .iter()
            .filter(|cookie| cookie.matches(&host, &path, now))
            .collect();
        matching.sort_by_key(|cookie| std::cmp::Reverse(cookie.path.len()));
        matching
            .iter()
            .map(|cookie| format!("{}={}", cookie.name, cookie.value))
            .collect::<Vec<_>>()
            .join("; ")
    }

    /// Serialize all cookies in the jar into a list of JSON objects.
    pub fn to_list(&self) -> Vec<Value> {
        self.cookies
            .iter()
            .map(|cookie| {
                serde_json::json!({
                    "name": cookie.name,
                    "value": cookie.value,
                    "domain": cookie.domain,
                    "path": cookie.path,
                    "expires": cookie.expires,
                })
            })
            .collect()
    }

    /// Restore a `CookieJar` from a serialized list of cookie objects.
    pub fn from_list(items: &[Value]) -> Self {
        let mut jar = CookieJar::new();
        for item in items {
            let name = item.get("name").and_then(Value::as_str).unwrap_or("").to_owned();
            let value = item.get("value").and_then(Value::as_str).unwrap_or("").to_owned();
            let domain = item.get("domain").and_then(Value::as_str).unwrap_or("").to_owned();
            let path = item
                .get("path")
                .and_then(Value::as_str)
                .unwrap_or("/")
                .to_owned();
            let expires = item.get("expires").and_then(Value::as_f64);
            jar.cookies.push(Cookie {
                name,
                value,
                domain,
                path,
                expires,
            });
        }
        jar
    }
}

/// Authenticated store session carrying device headers, cookies, and account metadata.
#[derive(Debug)]
pub struct StoreSession {
    pub guid: String,
    pub user_agent: String,
    pub machine_id: String,
    pub storefront: String,
    pub cookies: Mutex<CookieJar>,
    pub account: Value,
}

impl Clone for StoreSession {
    fn clone(&self) -> Self {
        Self {
            guid: self.guid.clone(),
            user_agent: self.user_agent.clone(),
            machine_id: self.machine_id.clone(),
            storefront: self.storefront.clone(),
            cookies: Mutex::new(lock_mutex(&self.cookies).clone()),
            account: self.account.clone(),
        }
    }
}

impl StoreSession {
    /// Return the account directory-services identifier (DSID).
    pub fn dsid(&self) -> String {
        let account = self.account.as_object();
        py_str(account.and_then(|map| map.get("dsPersonId")))
    }

    /// Return the store password token from `account` metadata.
    pub fn password_token(&self) -> String {
        let account = self.account.as_object();
        py_str(account.and_then(|map| map.get("passwordToken")))
    }

    /// Serialize the store session into a JSON object.
    pub fn to_dict(&self) -> Value {
        serde_json::json!({
            "guid": self.guid,
            "user_agent": self.user_agent,
            "machine_id": self.machine_id,
            "storefront": self.storefront,
            "cookies": Value::Array(lock_mutex(&self.cookies).to_list()),
            "account": self.account,
        })
    }

    /// Deserialize a `StoreSession` from a persisted session object.
    pub fn from_dict(data: &Value) -> Result<StoreSession> {
        let guid = data
            .get("guid")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::new("store session is missing guid"))?
            .to_owned();
        let raw_agent = data
            .get("user_agent")
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .unwrap_or(DEFAULT_AGENT);
        let user_agent = normalize_android_user_agent(raw_agent);
        let machine_id = data
            .get("machine_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let storefront = data
            .get("storefront")
            .and_then(Value::as_str)
            .unwrap_or(DEFAULT_STOREFRONT)
            .to_owned();
        let cookies = data
            .get("cookies")
            .and_then(Value::as_array)
            .map(|items| CookieJar::from_list(items))
            .unwrap_or_default();
        let account = data
            .get("account")
            .cloned()
            .unwrap_or_else(|| Value::Object(Map::new()));
        Ok(StoreSession {
            guid,
            user_agent,
            machine_id,
            storefront,
            cookies: Mutex::new(cookies),
            account,
        })
    }
}

/// Decode a JSON or XML plist store HTTP response body.
pub fn decode_store_body(body: &[u8]) -> Result<Value> {
    let first = body.iter().find(|byte| !byte.is_ascii_whitespace());
    match first {
        None => Err(Error::new("empty store response")),
        Some(b'{') | Some(b'[') | Some(b'<') => decode_document(body),
        Some(_) => Err(Error::new("unrecognised store response format")),
    }
}

/// Format the storefront header string from a store URL bag dictionary.
pub fn storefront_from_bag(bag: &Value) -> String {
    let Some(object) = bag.as_object() else {
        return DEFAULT_STOREFRONT.to_owned();
    };
    let Some(front) = object.get("storeFrontId") else {
        return DEFAULT_STOREFRONT.to_owned();
    };
    let suffix = object.get("storefront-header-suffix");
    format!("{}{}", py_str(Some(front)), py_str(suffix))
}

/// Return a human-readable label describing the device profile type.
pub fn describe_profile_kind(profile: &DeviceProfile) -> String {
    let kind = profile.state.profile;
    if kind == PROFILE_STORE {
        "store".to_owned()
    } else if kind == PROFILE_GRANDSLAM {
        format!("GSA (secondary={}B)", profile.state.secondary.len())
    } else {
        format!("unknown profile (0x{kind:016X})")
    }
}

/// Ensure `profile` is a store-capable device profile.
pub fn validate_store_profile(profile: &DeviceProfile) -> Result<()> {
    if profile.state.profile == PROFILE_STORE {
        return Ok(());
    }
    Err(Error::new(format!(
        "Store login requires a store device profile, got {}. Next: provision or select a store profile via --store-state <dir>.",
        describe_profile_kind(profile)
    )))
}

/// Request signer abstraction used for `X-Apple-ActionSignature`.
pub trait StoreSigner: Send + Sync {
    fn sign(&self, body: &[u8]) -> Result<Vec<u8>>;
}

impl StoreSigner for SapSession {
    fn sign(&self, body: &[u8]) -> Result<Vec<u8>> {
        SapSession::sign(self, body, None)
    }
}

pub type StoreProvisioner =
    Box<dyn Fn(&[u8], &Value, &HttpResponse) -> Result<DeviceProfile> + Send + Sync>;
type OtpProvider = Box<dyn Fn() -> String + Send + Sync>;
type Clock = Box<dyn Fn() -> f64 + Send + Sync>;

fn encode_plist_strings(pairs: &[(&str, &str)]) -> Result<Vec<u8>> {
    let mut dict = plist::Dictionary::new();
    for (key, value) in pairs {
        dict.insert((*key).to_owned(), plist::Value::String((*value).to_owned()));
    }
    let mut output = Vec::new();
    plist::to_writer_xml(&mut output, &plist::Value::Dictionary(dict))
        .map_err(|e| Error::new(e.to_string()))?;
    Ok(output)
}

fn is_sp_challenge(result: &Value, headers: &[(String, String)]) -> bool {
    if let Some(message) = result.get("customerMessage").and_then(Value::as_str) {
        if message.starts_with("AMD-Action::SP") {
            return true;
        }
    }
    header(headers, AMD_ACTION_HEADER).trim().eq_ignore_ascii_case("SP")
}

fn is_native_2fa_challenge(result: &Value) -> bool {
    let error_code = py_str(result.get("errorCode"));
    let failure = py_str(result.get("failureType"));
    if error_code == "-22947" {
        return true;
    }
    failure.is_empty()
        && result.get("customerMessage").and_then(Value::as_str)
            == Some("MZFinance.BadLogin.Configurator_message")
}

fn hint_suffix(hint: &str) -> String {
    if hint.is_empty() {
        String::new()
    } else {
        format!(" — {hint}")
    }
}

pub(crate) fn format_store_rejection(result: &Value) -> String {
    let action = result.get("action").and_then(Value::as_object);
    let failure = py_str(result.get("failureType"));
    let error_code = py_str(result.get("errorCode"));
    let status = result.get("status");
    let mut parts = vec![format!(
        "failure {}",
        if failure.is_empty() {
            "unknown"
        } else {
            failure.as_str()
        }
    )];
    if !error_code.is_empty() {
        parts.push(format!("errorCode {error_code}"));
    }
    let message = result
        .get("customerMessage")
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .unwrap_or("-");
    parts.push(format!("customer {message}"));
    let kind = action
        .and_then(|map| map.get("kind"))
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .unwrap_or("-");
    parts.push(format!("action {kind}"));
    if matches!(result.get("m-allowed"), Some(Value::Bool(false))) {
        parts.push("m-allowed false".to_owned());
    } else if action.and_then(|map| map.get("kind")).and_then(Value::as_str) == Some("SetUserAndReset") {
        let missing: Vec<&str> = ["m-allowed", "dsPersonId", "passwordToken"]
            .into_iter()
            .filter(|key| !truthy(result.get(key)))
            .collect();
        if !missing.is_empty() {
            parts.push(format!("missing {}", missing.join("/")));
        }
    }
    if let Some(status) = status {
        if !matches!(status, Value::Null) {
            let text = py_str(Some(status));
            if text != "" && text != "0" {
                parts.push(format!("status {text}"));
            }
        }
    }
    match result.get("dialog") {
        Some(Value::Object(dialog)) => {
            let kind = dialog
                .get("kind")
                .or_else(|| dialog.get("type"))
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty());
            if let Some(kind) = kind {
                parts.push(format!("dialog {kind}"));
            }
            for key in ["message", "explanation", "title"] {
                if let Some(text) = dialog.get(key).and_then(Value::as_str) {
                    let trimmed = text.trim();
                    if !trimmed.is_empty() {
                        let snippet: String = trimmed.chars().take(200).collect();
                        parts.push(format!("{key} '{snippet}'"));
                        break;
                    }
                }
            }
        }
        Some(Value::String(dialog)) => {
            let trimmed = dialog.trim();
            if !trimmed.is_empty() {
                let snippet: String = trimmed.chars().take(200).collect();
                parts.push(format!("dialog '{snippet}'"));
            }
        }
        _ => {}
    }
    let mut message = format!("store authentication rejected ({})", parts.join(", "));
    let status_text = status.map(|value| py_str(Some(value)));
    let hint = service_error_hint(&[
        error_code.as_str(),
        failure.as_str(),
        status_text.as_deref().unwrap_or(""),
    ]);
    if !hint.is_empty() {
        message.push_str(" — ");
        message.push_str(&hint);
    }
    message
}

fn clean_code(value: &str) -> Result<String> {
    let code: String = value.chars().filter(|c| !c.is_whitespace()).collect();
    if code.len() != 6 || !code.chars().all(|c| c.is_ascii_digit()) {
        return Err(Error::new("the verification code must contain six digits"));
    }
    Ok(code)
}

/// HTTP store client handling URL bags, login flows, cookies, and SAP request signing.
pub struct StoreClient<H> {
    pub http: H,
    pub profile: Option<DeviceProfile>,
    pub provisioner: Option<StoreProvisioner>,
    pub guid: String,
    pub machine_id_header: String,
    pub otp_header: Option<OtpProvider>,
    pub sap: Mutex<Option<Box<dyn StoreSigner>>>,
    pub clock: Option<Clock>,
    pub user_agent: String,
    pub protocol: String,
    pub bag_url: String,
    pub bag: Mutex<Option<Value>>,
    pub storefront: Mutex<String>,
}

impl<H: HttpGet + HttpPost> StoreClient<H> {
    pub fn new(http: H) -> Self {
        Self {
            http,
            profile: None,
            provisioner: None,
            guid: String::new(),
            machine_id_header: String::new(),
            otp_header: None,
            sap: Mutex::new(None),
            clock: None,
            user_agent: DEFAULT_AGENT.to_owned(),
            protocol: "android_amp".to_owned(),
            bag_url: STORE_BAG_URL.to_owned(),
            bag: Mutex::new(None),
            storefront: Mutex::new(DEFAULT_STOREFRONT.to_owned()),
        }
    }

    pub fn from_profile(
        http: H,
        profile: DeviceProfile,
        sap: Option<Box<dyn StoreSigner>>,
        clock: Option<Clock>,
    ) -> Result<Self> {
        validate_store_profile(&profile)?;
        let guid = profile.store_id()?;
        let machine_id_header = profile.machine_id_header();
        let user_agent = profile.user_agent();
        let mut client = Self::new(http);
        client.profile = Some(profile);
        client.guid = guid;
        client.machine_id_header = machine_id_header;
        *lock_mutex(&client.sap) = sap;
        client.clock = clock;
        client.user_agent = user_agent;
        Ok(client)
    }

    pub fn with_guid(mut self, guid: impl Into<String>) -> Self {
        self.guid = guid.into();
        self
    }

    pub fn with_machine_id_header(mut self, header: impl Into<String>) -> Self {
        self.machine_id_header = header.into();
        self
    }

    pub fn with_otp_header<F>(mut self, provider: F) -> Self
    where
        F: Fn() -> String + Send + Sync + 'static,
    {
        self.otp_header = Some(Box::new(provider));
        self
    }

    pub fn with_signer(self, signer: Box<dyn StoreSigner>) -> Self {
        *lock_mutex(&self.sap) = Some(signer);
        self
    }

    pub fn with_sap(self, sap: SapSession) -> Self {
        *lock_mutex(&self.sap) = Some(Box::new(sap));
        self
    }

    /// Replace the SAP signer after lazily opening a session (thread-safe).
    pub fn set_sap(&self, sap: Box<dyn StoreSigner>) {
        *lock_mutex(&self.sap) = Some(sap);
    }

    /// Whether a SAP signer is already installed.
    pub fn has_sap(&self) -> bool {
        lock_mutex(&self.sap).is_some()
    }

    /// Cached store URL bag, if already loaded.
    pub fn cached_bag(&self) -> Option<Value> {
        lock_mutex(&self.bag).as_ref().cloned()
    }

    /// Replace the cached store URL bag (tests and explicit preloads).
    pub fn set_bag(&self, bag: Value) {
        *lock_mutex(&self.bag) = Some(bag);
    }

    /// Current storefront header value.
    pub fn storefront_value(&self) -> String {
        lock_mutex(&self.storefront).clone()
    }

    /// Replace the storefront header value.
    pub fn set_storefront(&self, storefront: String) {
        *lock_mutex(&self.storefront) = storefront;
    }

    pub fn with_clock<F>(mut self, clock: F) -> Self
    where
        F: Fn() -> f64 + Send + Sync + 'static,
    {
        self.clock = Some(Box::new(clock));
        self
    }

    pub fn with_user_agent(mut self, user_agent: impl Into<String>) -> Self {
        self.user_agent = user_agent.into();
        self
    }

    pub fn with_protocol(mut self, protocol: impl Into<String>) -> Self {
        self.protocol = protocol.into();
        self
    }

    pub fn with_bag_url(mut self, bag_url: impl Into<String>) -> Self {
        self.bag_url = bag_url.into();
        self
    }

    pub fn with_provisioner(mut self, provisioner: StoreProvisioner) -> Self {
        self.provisioner = Some(provisioner);
        self
    }

    fn now(&self) -> Option<f64> {
        self.clock.as_ref().map(|clock| clock())
    }

    /// Return the bag URL with the JSON/locale query a real Android client sends.
    pub fn bag_request_url(&self) -> String {
        if self.protocol == "windows" || self.bag_url.contains("format=json") {
            return self.bag_url.clone();
        }
        let storefront = self
            .profile
            .as_ref()
            .map(|profile| profile.storefront.clone())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| lock_mutex(&self.storefront).clone());
        let (locale, _) = storefront_region(Some(&storefront), "en_US");
        let separator = if self.bag_url.contains('?') { "&" } else { "?" };
        format!(
            "{}{}format=json&locale={}",
            self.bag_url,
            separator,
            locale.replace('_', "-")
        )
    }

    /// Fetch and cache the store URL bag dictionary and storefront identifier.
    pub fn load_bag(&self, extra_headers: Option<&BTreeMap<String, String>>) -> Result<Value> {
        if let Some(bag) = lock_mutex(&self.bag).as_ref().cloned() {
            return Ok(bag);
        }
        let mut headers = BTreeMap::new();
        headers.insert("User-Agent".to_owned(), self.user_agent.clone());
        if let Some(extra) = extra_headers {
            for (key, value) in extra {
                headers.insert(key.clone(), value.clone());
            }
        }
        let url = self.bag_request_url();
        let response = self
            .http
            .get(&url, &headers, None)
            .map_err(|e| Error::new(e.to_string()))?;
        if response.status != 200 {
            return Err(Error::new(format!(
                "bag request failed (HTTP {})",
                response.status
            )));
        }
        let mut bag = decode_store_body(&response.body)?;
        if !bag.is_object() {
            return Err(Error::new("bag is not a dictionary"));
        }
        if bag
            .get("urlBag")
            .map(|inner| inner.is_object())
            .unwrap_or(false)
        {
            bag = bag["urlBag"].clone();
        }
        *lock_mutex(&self.storefront) = storefront_from_bag(&bag);
        *lock_mutex(&self.bag) = Some(bag.clone());
        Ok(bag)
    }

    /// Build default store request headers with storefront, AMD proofs and a locale-matched language.
    pub fn base_headers(&self) -> Result<BTreeMap<String, String>> {
        let storefront = lock_mutex(&self.storefront).clone();
        let locale = if self.protocol == "windows" {
            "en_US"
        } else {
            storefront_region(Some(&storefront), "en_US").0
        };
        let mut headers = BTreeMap::new();
        headers.insert("User-Agent".to_owned(), self.user_agent.clone());
        headers.insert(
            "Content-Type".to_owned(),
            "application/x-apple-plist".to_owned(),
        );
        headers.insert(
            "Accept-Language".to_owned(),
            locale.replace('_', "-"),
        );
        headers.insert("X-Apple-Store-Front".to_owned(), storefront);
        if !self.machine_id_header.is_empty() {
            headers.insert("X-Apple-AMD-M".to_owned(), self.machine_id_header.clone());
        }
        let amd = if let Some(provider) = &self.otp_header {
            provider()
        } else if let Some(profile) = &self.profile {
            profile.otp_header(self.now())?
        } else {
            String::new()
        };
        if !amd.is_empty() {
            headers.insert("X-Apple-AMD".to_owned(), amd);
        }
        Ok(headers)
    }

    fn adopt_profile(&mut self, profile: DeviceProfile) {
        if !profile.guid.is_empty() {
            self.guid = profile.guid.clone();
        }
        self.machine_id_header = profile.machine_id_header();
        self.otp_header = None;
        let agent = profile.user_agent();
        if !agent.is_empty() {
            self.user_agent = agent;
        }
        self.profile = Some(profile);
    }

    /// Sign in to the store with account credentials and optional two-factor callback.
    pub fn login(
        &mut self,
        email: &str,
        password: &str,
        two_factor: Option<&mut dyn FnMut() -> String>,
        guid_override: Option<&str>,
        platform: Option<&str>,
    ) -> Result<StoreSession> {
        if email.is_empty() || password.is_empty() {
            return Err(Error::new(
                "store login requires account name and password",
            ));
        }
        let bag = self.load_bag(None)?;
        let authenticate_url = bag
            .get("authenticateAccount")
            .and_then(Value::as_str)
            .filter(|url| url.starts_with("https://"))
            .ok_or_else(|| Error::new("bag has no usable authenticateAccount URL"))?
            .to_owned();
        let is_android = platform == Some("android")
            || (platform.is_none() && self.protocol == "android_amp");
        let mut jar = CookieJar::new();
        let mut url = authenticate_url;
        let mut code = String::new();
        let mut retried = false;
        let mut storefront_switched = false;
        let mut redirects = 0;
        let provisioned_initial = self.profile.is_some() && !self.machine_id_header.is_empty();
        let mut provisioned = provisioned_initial;
        let mut guid_override = guid_override.map(str::to_owned);
        let mut two_factor = two_factor;

        let session = loop {
            let profile_guid = self
                .profile
                .as_ref()
                .map(|profile| profile.guid.clone())
                .unwrap_or_default();
            let effective_guid = if let Some(guid) = &guid_override {
                guid.clone()
            } else if is_android && !profile_guid.is_empty() {
                profile_guid
            } else {
                self.guid.clone()
            };
            let attempt = if code.is_empty() && !retried { "1" } else { "2" };
            let combined_password = format!("{password}{code}");
            let body = encode_plist_strings(&[
                ("attempt", attempt),
                ("appleId", email),
                ("password", combined_password.as_str()),
                ("rmp", "0"),
                ("createSession", "true"),
                ("why", "signIn"),
                ("guid", effective_guid.as_str()),
            ])?;
            let mut headers = self.base_headers()?;
            let cookie_header = jar.header_for(&url, None);
            if !cookie_header.is_empty() {
                headers.insert("Cookie".to_owned(), cookie_header);
            }
            let signature = {
                let sap_guard = lock_mutex(&self.sap);
                let signer = sap_guard
                    .as_ref()
                    .ok_or_else(|| Error::new("store login requires a SAP signer"))?;
                signer.sign(&body)?
            };
            headers.insert(
                "X-Apple-ActionSignature".to_owned(),
                BASE64_STANDARD.encode(signature),
            );
            let response = self
                .http
                .post(&url, &headers, &body)
                .map_err(|e| Error::new(e.to_string()))?;
            jar.update_from_headers(&url, response.headers.clone());
            if response.status == 302 || response.status == 307 {
                let location = header(&response.headers, "location");
                redirects += 1;
                if location.is_empty() || redirects > 3 {
                    return Err(Error::new("invalid store authentication redirect"));
                }
                if location.starts_with('/') {
                    let scheme_end = url.find("://").map(|i| i + 3).unwrap_or(0);
                    let host_end = url[scheme_end..]
                        .find('/')
                        .map(|i| scheme_end + i)
                        .unwrap_or(url.len());
                    url = format!("{}{}", &url[..host_end], location);
                } else {
                    url = location;
                }
                continue;
            }
            if response.status != 200 {
                return Err(Error::new(format!(
                    "store authentication HTTP {}",
                    response.status
                )));
            }
            let result = decode_store_body(&response.body)?;
            if !result.is_object() {
                return Err(Error::new(
                    "store authentication response is not a dictionary",
                ));
            }
            if !provisioned
                && self.provisioner.is_some()
                && is_sp_challenge(&result, &response.headers)
            {
                let blob = header(&response.headers, AMD_DATA_HEADER).trim().to_owned();
                if blob.is_empty() {
                    return Err(Error::new(
                        "AMD provisioning challenge carried no amd-data header",
                    ));
                }
                let spim_bytes = b64decode_padded(&blob)?;
                let provisioner = self.provisioner.as_ref().unwrap();
                let new_profile = provisioner(&spim_bytes, &result, &response)?;
                if !new_profile.guid.is_empty() {
                    guid_override = Some(new_profile.guid.clone());
                }
                self.adopt_profile(new_profile);
                provisioned = true;
                continue;
            }
            let action = result.get("action").and_then(Value::as_object);
            let action_kind = action
                .and_then(|map| map.get("kind"))
                .and_then(Value::as_str);
            let accepted = truthy(result.get("m-allowed"))
                && (action_kind == Some("SetUserAndReset") || action.map(|map| map.is_empty()).unwrap_or(true));
            if accepted
                && result.get("dsPersonId").is_some()
                && result.get("passwordToken").is_some()
            {
                if let Some(body_cookies) = result.get("cookies").and_then(Value::as_object) {
                    let url_host = url_host_path(&url).0;
                    for (cname, cdata) in body_cookies {
                        let Some(cdata) = cdata.as_object() else {
                            continue;
                        };
                        let Some(cvalue) = cdata
                            .get("value")
                            .and_then(Value::as_str)
                            .filter(|text| !text.is_empty())
                        else {
                            continue;
                        };
                        let cdomain = cdata
                            .get("domain")
                            .map(|value| py_str(Some(value)))
                            .filter(|value| !value.is_empty())
                            .unwrap_or_else(|| url_host.clone());
                        let cpath = cdata
                            .get("path")
                            .map(|value| py_str(Some(value)))
                            .filter(|value| !value.is_empty())
                            .unwrap_or_else(|| "/".to_owned());
                        let expires_text = cdata
                            .get("expires")
                            .map(|value| py_str(Some(value)))
                            .filter(|value| !value.is_empty())
                            .unwrap_or_default();
                        let expires = parse_cookie_time(&expires_text);
                        jar.cookies
                            .retain(|existing| existing.name != *cname || existing.domain != cdomain);
                        jar.cookies.push(Cookie {
                            name: cname.clone(),
                            value: cvalue.to_owned(),
                            domain: cdomain,
                            path: cpath,
                            expires,
                        });
                    }
                }
                let mut storefront = header(&response.headers, "x-set-apple-store-front");
                if storefront.is_empty() {
                    storefront = header(&response.headers, "x-apple-store-front");
                    if storefront.is_empty() {
                        storefront = lock_mutex(&self.storefront).clone();
                    }
                }
                break StoreSession {
                    guid: effective_guid,
                    user_agent: self.user_agent.clone(),
                    machine_id: self.machine_id_header.clone(),
                    storefront,
                    cookies: Mutex::new(jar),
                    account: result,
                };
            }
            let failure = py_str(result.get("failureType"));
            let error_code = py_str(result.get("errorCode"));
            let next_storefront = header(&response.headers, "x-set-apple-store-front")
                .trim()
                .to_owned();
            if !storefront_switched
                && action_kind == Some("SetUserAndReset")
                && failure.is_empty()
                && error_code.is_empty()
                && !next_storefront.is_empty()
                && next_storefront != *lock_mutex(&self.storefront)
            {
                *lock_mutex(&self.storefront) = next_storefront;
                storefront_switched = true;
                code.clear();
                continue;
            }
            if is_native_2fa_challenge(&result) {
                if !code.is_empty() {
                    let hint = service_error_hint(&["-22947"]);
                    return Err(Error::new(format!(
                        "store login verification code rejected (attempt=2, errorCode=-22947){}",
                        hint_suffix(&hint)
                    )));
                }
                let Some(callback) = two_factor.as_mut() else {
                    let hint = service_error_hint(&["-22947"]);
                    return Err(Error::new(format!(
                        "store login requires a fresh verification code (errorCode=-22947){}",
                        hint_suffix(&hint)
                    )));
                };
                code = clean_code(&callback())?;
                continue;
            }
            if failure == "-5000" && !retried && code.is_empty() {
                retried = true;
                continue;
            }
            return Err(Error::new(format_store_rejection(&result)));
        };
        Ok(session)
    }

    /// Send an authenticated store request, optionally signing payload/headers with SAP.
    #[allow(clippy::too_many_arguments)]
    pub fn request(
        &self,
        session: &StoreSession,
        url: &str,
        body: &[u8],
        method: &str,
        headers: Option<&BTreeMap<String, String>>,
        sign_data: Option<&[u8]>,
        sign: bool,
    ) -> Result<HttpResponse> {
        let mut url = url.to_owned();
        if !url.contains("://") {
            let bag_guard = lock_mutex(&self.bag);
            let bag = bag_guard.as_ref().ok_or_else(|| {
                Error::new("store bag not loaded; preload the bag before requesting relative endpoints")
            })?;
            let target = bag
                .get(&url)
                .and_then(Value::as_str)
                .ok_or_else(|| Error::new(format!("unknown store bag endpoint: {url}")))?;
            url = target.to_owned();
        }
        let signature = if sign {
            let sap_guard = lock_mutex(&self.sap);
            match sap_guard.as_ref() {
                Some(sap) => Some(BASE64_STANDARD.encode(sap.sign(sign_data.unwrap_or(body))?)),
                None => None,
            }
        } else {
            None
        };
        let mut extra: BTreeMap<String, String> = headers.cloned().unwrap_or_default();
        let has_explicit_ct = extra
            .keys()
            .any(|key| key.eq_ignore_ascii_case("content-type"));
        let stripped = [
            "x-token",
            "x-dsid",
            "cookie",
            "x-apple-actionsignature",
            "x-apple-amd",
            "x-apple-amd-m",
        ];
        extra.retain(|key, _| !stripped.iter().any(|name| key.eq_ignore_ascii_case(name)));
        let mut final_headers = self.base_headers()?;
        if method.eq_ignore_ascii_case("GET") && !has_explicit_ct {
            final_headers.retain(|key, _| !key.eq_ignore_ascii_case("content-type"));
        }
        for (key, value) in extra {
            final_headers.insert(key, value);
        }
        final_headers.insert("X-Dsid".to_owned(), session.dsid());
        final_headers.insert("X-Token".to_owned(), session.password_token());
        final_headers.insert(
            "X-Apple-Store-Front".to_owned(),
            session.storefront.clone(),
        );
        let cookie_header = lock_mutex(&session.cookies).header_for(&url, None);
        if !cookie_header.is_empty() {
            final_headers.insert("Cookie".to_owned(), cookie_header);
        }
        if let Some(signature) = signature {
            final_headers.insert("X-Apple-ActionSignature".to_owned(), signature);
        }
        let response = if method.eq_ignore_ascii_case("GET") {
            self.http
                .get(&url, &final_headers, None)
                .map_err(|e| Error::new(e.to_string()))?
        } else if method.eq_ignore_ascii_case("POST") {
            self.http
                .post(&url, &final_headers, body)
                .map_err(|e| Error::new(e.to_string()))?
        } else {
            return Err(Error::new(format!("unsupported store HTTP method: {method}")));
        };
        lock_mutex(&session.cookies)
            .update_from_headers(&url, response.headers.clone());
        Ok(response)
    }
}
