//! Device profile representation and OTP/AMD header generation.
//!
//! Rust port of hiro/auth/profile.py (AGPL-3.0, reimplemented).

use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::prelude::{Engine as _, BASE64_STANDARD};
use rand::RngCore;
use reprise_crypto::{Error, Result};
use reprise_net::{HttpGet, HttpPost, HttpResponse};
use sha1::{Digest, Sha1};
use sha2::Sha256;

use crate::adi_arithmetic::generate_store_otp;
use crate::adi_core::{generate_android_otp, otp_header, time_counter};
use crate::adi_device::decode_android_device_key;
use crate::adi_mac::{decode_mac_device_key, generate_mac_otp};
use crate::adi_state::{StateBody, PROFILE_GRANDSLAM, PROFILE_STORE};
use crate::adi_store::{decode_store_device_key, decode_store_secondary};
use crate::adi_windows::{
    decode_windows_device_key, generate_windows_otp, windows_machine_guid,
};
use crate::identity::{
    android_client_info, android_user_agent, device_id_from_android_id,
    normalize_android_user_agent, store_guid_from_android_id, DeviceIdentity, STORE_GUID_LEN,
};
use crate::provisioning_messages::BodyEntropy;
use crate::provisioning_session::{
    GrandSlamProvisioningSession, StoreProvisioningSession, PLATFORM_WINDOWS,
};

pub const GSA_LOOKUP: &str = "https://gsa.apple.com/grandslam/GsService2/lookup";
pub const STORE_BAG_URL: &str = "https://init.itunes.apple.com/bag.xml?ix=6";
pub const CONTROL_AGENT: &str = "akd/1.0";
pub const CLIENT_INFO: &str =
    "<MacBookPro18,3> <macOS;13.1;22C65> <com.apple.AuthKit/1 (com.apple.akd/1.0)>";

pub const CLIENT_ENVIRONMENTS: [(&str, (&str, &str, &str)); 4] = [
    ("mac", ("akd/1.0", CLIENT_INFO, "akd")),
    (
        "iphone",
        (
            "akd/1.0",
            "<iPhone15,2> <iPhone OS;17.4;21E219> <com.apple.AuthKit/1 (com.apple.akd/1.0)>",
            "akd",
        ),
    ),
    (
        "windows",
        (
            "iCloud/7.4",
            "<PC> <Windows;6.2(0,0);9200> <com.apple.AuthKitWin/1 (com.apple.iCloud/1)>",
            "Setup",
        ),
    ),
    (
        "android",
        (
            "AppleMusic/4.9.6",
            "<Pixel 8> <Android;14;UQ1A.240205.004> <com.apple.AuthKit/1 (com.apple.android.music/4.9.6)>",
            "Music",
        ),
    ),
];

pub const STOREFRONT_COUNTRY_CODES: [(&str, &str); 52] = [
    ("143441", "us"),
    ("143442", "fr"),
    ("143443", "de"),
    ("143444", "gb"),
    ("143445", "at"),
    ("143446", "be"),
    ("143447", "fi"),
    ("143448", "gr"),
    ("143449", "ie"),
    ("143450", "it"),
    ("143451", "lu"),
    ("143452", "nl"),
    ("143453", "pt"),
    ("143454", "es"),
    ("143455", "ca"),
    ("143456", "se"),
    ("143457", "no"),
    ("143458", "dk"),
    ("143459", "ch"),
    ("143460", "au"),
    ("143461", "nz"),
    ("143462", "jp"),
    ("143463", "hk"),
    ("143464", "sg"),
    ("143465", "cn"),
    ("143466", "kr"),
    ("143467", "in"),
    ("143468", "mx"),
    ("143469", "ru"),
    ("143470", "tw"),
    ("143471", "vn"),
    ("143472", "za"),
    ("143473", "my"),
    ("143474", "ph"),
    ("143475", "th"),
    ("143476", "id"),
    ("143478", "pl"),
    ("143479", "sa"),
    ("143480", "tr"),
    ("143481", "ae"),
    ("143482", "hu"),
    ("143483", "cl"),
    ("143489", "cz"),
    ("143491", "il"),
    ("143492", "ua"),
    ("143501", "co"),
    ("143503", "br"),
    ("143505", "ar"),
    ("143507", "pe"),
    ("143515", "mo"),
    ("143516", "eg"),
    ("143561", "ng"),
];

pub const STOREFRONT_REGION: [(&str, (&str, &str)); 52] = [
    ("us", ("en_US", "America/New_York")),
    ("gb", ("en_GB", "Europe/London")),
    ("cn", ("zh_CN", "Asia/Shanghai")),
    ("jp", ("ja_JP", "Asia/Tokyo")),
    ("hk", ("zh_HK", "Asia/Hong_Kong")),
    ("mo", ("zh_MO", "Asia/Macau")),
    ("tw", ("zh_TW", "Asia/Taipei")),
    ("kr", ("ko_KR", "Asia/Seoul")),
    ("de", ("de_DE", "Europe/Berlin")),
    ("fr", ("fr_FR", "Europe/Paris")),
    ("au", ("en_AU", "Australia/Sydney")),
    ("ca", ("en_CA", "America/Toronto")),
    ("it", ("it_IT", "Europe/Rome")),
    ("es", ("es_ES", "Europe/Madrid")),
    ("nl", ("nl_NL", "Europe/Amsterdam")),
    ("br", ("pt_BR", "America/Sao_Paulo")),
    ("mx", ("es_MX", "America/Mexico_City")),
    ("in", ("en_IN", "Asia/Kolkata")),
    ("sg", ("en_SG", "Asia/Singapore")),
    ("nz", ("en_NZ", "Pacific/Auckland")),
    ("se", ("sv_SE", "Europe/Stockholm")),
    ("no", ("nb_NO", "Europe/Oslo")),
    ("dk", ("da_DK", "Europe/Copenhagen")),
    ("fi", ("fi_FI", "Europe/Helsinki")),
    ("at", ("de_AT", "Europe/Vienna")),
    ("ch", ("de_CH", "Europe/Zurich")),
    ("be", ("nl_BE", "Europe/Brussels")),
    ("ie", ("en_IE", "Europe/Dublin")),
    ("pt", ("pt_PT", "Europe/Lisbon")),
    ("gr", ("el_GR", "Europe/Athens")),
    ("lu", ("fr_LU", "Europe/Luxembourg")),
    ("tr", ("tr_TR", "Europe/Istanbul")),
    ("ru", ("ru_RU", "Europe/Moscow")),
    ("vn", ("vi_VN", "Asia/Ho_Chi_Minh")),
    ("za", ("en_ZA", "Africa/Johannesburg")),
    ("my", ("ms_MY", "Asia/Kuala_Lumpur")),
    ("ph", ("en_PH", "Asia/Manila")),
    ("th", ("th_TH", "Asia/Bangkok")),
    ("id", ("id_ID", "Asia/Jakarta")),
    ("pl", ("pl_PL", "Europe/Warsaw")),
    ("sa", ("ar_SA", "Asia/Riyadh")),
    ("ae", ("ar_AE", "Asia/Dubai")),
    ("hu", ("hu_HU", "Europe/Budapest")),
    ("cl", ("es_CL", "America/Santiago")),
    ("cz", ("cs_CZ", "Europe/Prague")),
    ("il", ("he_IL", "Asia/Jerusalem")),
    ("ua", ("uk_UA", "Europe/Kyiv")),
    ("co", ("es_CO", "America/Bogota")),
    ("ar", ("es_AR", "America/Argentina/Buenos_Aires")),
    ("pe", ("es_PE", "America/Lima")),
    ("eg", ("ar_EG", "Africa/Cairo")),
    ("ng", ("en_NG", "Africa/Lagos")),
];

/// Reduce a numeric storefront header or a two-letter code to a country code.
pub fn storefront_country(storefront: Option<&str>, fallback: &str) -> String {
    let Some(storefront) = storefront else {
        return fallback.to_owned();
    };
    let raw = storefront.trim();
    if raw.is_empty() {
        return fallback.to_owned();
    }
    if raw.len() == 2 && raw.bytes().all(|b| b.is_ascii_alphabetic()) {
        return raw.to_lowercase();
    }
    let head = raw
        .split('-')
        .next()
        .unwrap_or("")
        .split(',')
        .next()
        .unwrap_or("")
        .trim();
    if let Some((_, code)) = STOREFRONT_COUNTRY_CODES.iter().find(|(id, _)| *id == head) {
        return (*code).to_owned();
    }
    if head.len() == 2 && head.bytes().all(|b| b.is_ascii_alphabetic()) {
        return head.to_lowercase();
    }
    fallback.to_owned()
}

/// Return the locale and IANA time zone for a storefront header.
pub fn storefront_region(storefront: Option<&str>, fallback: &str) -> (&'static str, &'static str) {
    let country = storefront_country(storefront, fallback);
    STOREFRONT_REGION
        .iter()
        .find(|(code, _)| *code == country)
        .map(|(_, region)| *region)
        .or_else(|| {
            STOREFRONT_REGION
                .iter()
                .find(|(code, _)| *code == "us")
                .map(|(_, region)| *region)
        })
        .unwrap_or(("en_US", "America/New_York"))
}

/// Derive a deterministic 20-byte hardware binding digest from `android_id`.
pub fn hardware_hash(android_id: &str) -> [u8; 20] {
    let digest = Sha1::digest(format!("hiro:hardware:v1:{android_id}").as_bytes());
    digest.into()
}

fn system_time_seconds() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (y + if m <= 2 { 1 } else { 0 }, m as i64, d as i64)
}

/// Format Unix seconds as `YYYY-MM-DDTHH:MM:SSZ` in UTC.
pub fn utc_timestamp(seconds: f64) -> String {
    let whole = seconds.floor() as i64;
    let days = whole.div_euclid(86400);
    let secs_of_day = whole.rem_euclid(86400);
    let (year, month, day) = civil_from_days(days);
    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;
    let second = secs_of_day % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceProfile {
    pub android_id: String,
    pub guid: String,
    pub state: StateBody,
    pub storefront: String,
    pub store_guid: String,
    pub device_id: String,
    pub local_user_hash: String,
    pub routing_info: String,
    pub platform_name: String,
    pub agent: String,
}

impl DeviceProfile {
    pub fn new(android_id: impl Into<String>, guid: impl Into<String>, state: StateBody) -> Self {
        Self {
            android_id: android_id.into(),
            guid: guid.into(),
            state,
            storefront: "143441-1,29".to_owned(),
            store_guid: String::new(),
            device_id: String::new(),
            local_user_hash: String::new(),
            routing_info: String::new(),
            platform_name: "store".to_owned(),
            agent: String::new(),
        }
    }

    /// Return `(user_agent, client_info, app_name)` matched to `platform_name`.
    pub fn client_environment(&self) -> (&'static str, &'static str, &'static str) {
        CLIENT_ENVIRONMENTS
            .iter()
            .find(|(name, _)| *name == self.platform_name)
            .map(|(_, env)| *env)
            .unwrap_or(CLIENT_ENVIRONMENTS[0].1)
    }

    /// Return this profile's User-Agent, deriving a per-device Android agent when unset.
    pub fn user_agent(&self) -> String {
        let platform = self.platform_name.to_lowercase();
        let android_platform = platform.is_empty() || platform == "store" || platform == "android";
        if !self.agent.is_empty() {
            if android_platform {
                return normalize_android_user_agent(&self.agent);
            }
            return self.agent.clone();
        }
        if platform == "store" || platform == "android" {
            return android_user_agent(&self.android_id);
        }
        self.client_environment().0.to_owned()
    }

    /// Return the 36-character UUID device identifier for store and control requests.
    pub fn store_device_id(&self) -> Result<String> {
        if self.device_id.len() == 36 {
            return Ok(self.device_id.clone());
        }
        if self.android_id.is_empty() {
            return Err(Error::new("store requests need a 36-character device id"));
        }
        Ok(device_id_from_android_id(&self.android_id))
    }

    /// Return the 12-character uppercase hex store GUID.
    pub fn store_id(&self) -> Result<String> {
        let value = if !self.store_guid.is_empty() {
            self.store_guid.clone()
        } else if self.guid.len() == STORE_GUID_LEN {
            self.guid.clone()
        } else {
            String::new()
        };
        if value.len() == STORE_GUID_LEN {
            return Ok(value.to_uppercase());
        }
        if self.android_id.is_empty() {
            return Err(Error::new(
                "store requests need a 12-character store GUID",
            ));
        }
        Ok(store_guid_from_android_id(&self.android_id))
    }

    /// Recover the 16-byte AES-128 OTP device key for this profile.
    pub fn device_key(&self) -> Result<[u8; 16]> {
        if self.state.profile == PROFILE_STORE {
            let decoded = decode_store_secondary(&self.state.secondary)?;
            return decode_store_device_key(&decoded);
        }
        match self.state.secondary.len() {
            384 => decode_android_device_key(&self.state.secondary),
            400 => decode_mac_device_key(&self.state.secondary),
            208 => decode_windows_device_key(&self.state.secondary),
            other => Err(Error::new(format!(
                "device key decoding is not implemented for a {other}-byte GSA profile"
            ))),
        }
    }

    /// Return the base64-encoded `profile_data` machine identifier header.
    pub fn machine_id_header(&self) -> String {
        BASE64_STANDARD.encode(&self.state.profile_data)
    }

    /// Generate a time-based base64 OTP header for `seconds` (default current time).
    pub fn otp_header(&self, seconds: Option<f64>) -> Result<String> {
        let now = seconds.unwrap_or_else(system_time_seconds);
        let counter = time_counter(now as i64)? as u64;
        if self.state.profile == PROFILE_STORE {
            let payload = generate_store_otp(&self.state.seed()?, counter, &self.device_key()?)?;
            return Ok(otp_header(&payload, false, 1));
        }
        if self.state.secondary.len() == 400 {
            let payload = generate_mac_otp(&self.state.seed()?, counter, &self.device_key()?)?;
            return Ok(otp_header(&payload, true, 1));
        }
        if self.state.secondary.len() == 208 {
            let payload =
                generate_windows_otp(&self.state.seed()?, counter, &self.device_key()?)?;
            return Ok(otp_header(&payload, true, 2));
        }
        let payload = generate_android_otp(&self.state.seed()?, counter, &self.device_key()?)?;
        let grandslam = self.state.profile != PROFILE_STORE;
        let platform = if self.state.secondary.len() == 384 {
            4
        } else {
            1
        };
        Ok(otp_header(&payload, grandslam, platform))
    }

    /// Build the GrandSlam anisette header bundle (X-Apple-I-MD*) for this profile.
    pub fn anisette_headers(&self, seconds: Option<f64>) -> Result<BTreeMap<String, String>> {
        if self.state.profile != PROFILE_GRANDSLAM {
            return Err(Error::new("anisette_headers requires a GrandSlam ADI profile"));
        }
        let now = seconds.unwrap_or_else(system_time_seconds);
        let (user_agent, client_info, app_name) = self.client_environment();
        let mut headers = BTreeMap::new();
        headers.insert("X-Apple-I-MD".to_owned(), self.otp_header(Some(now))?);
        headers.insert("X-Apple-I-MD-M".to_owned(), self.machine_id_header());
        headers.insert("X-Apple-I-Client-Time".to_owned(), utc_timestamp(now));
        headers.insert("X-Apple-I-TimeZone".to_owned(), "UTC".to_owned());
        headers.insert("X-Apple-Locale".to_owned(), "en_US".to_owned());
        headers.insert("X-MMe-Client-Info".to_owned(), client_info.to_owned());
        headers.insert(
            "X-Apple-Client-App-Name".to_owned(),
            app_name.to_owned(),
        );
        headers.insert("User-Agent".to_owned(), user_agent.to_owned());
        if !self.routing_info.is_empty() {
            headers.insert(
                "X-Apple-I-MD-RINFO".to_owned(),
                self.routing_info.clone(),
            );
        }
        if !self.device_id.is_empty() {
            headers.insert("X-Mme-Device-Id".to_owned(), self.device_id.clone());
        }
        if !self.local_user_hash.is_empty() {
            headers.insert(
                "X-Apple-I-MD-LU".to_owned(),
                self.local_user_hash.clone(),
            );
        }
        Ok(headers)
    }

    /// Serialize the device profile and embedded state body to a JSON value.
    pub fn to_dict(&self) -> serde_json::Value {
        serde_json::json!({
            "android_id": self.android_id,
            "device_id": self.device_id,
            "store_guid": self.store_guid,
            "guid": self.guid,
            "storefront": self.storefront,
            "local_user_hash": self.local_user_hash,
            "routing_info": self.routing_info,
            "platform_name": self.platform_name,
            "user_agent": self.agent,
            "state": self.state.to_dict(),
        })
    }

    /// Deserialize a `DeviceProfile` from a JSON value.
    pub fn from_dict(data: &serde_json::Value) -> Result<DeviceProfile> {
        let map = data
            .as_object()
            .ok_or_else(|| Error::new("device profile must be a JSON object"))?;
        let string = |key: &str, default: &str| -> String {
            map.get(key)
                .and_then(|v| v.as_str())
                .unwrap_or(default)
                .to_owned()
        };
        let required = |key: &str| -> Result<String> {
            map.get(key)
                .and_then(|v| v.as_str())
                .map(str::to_owned)
                .ok_or_else(|| Error::new(format!("device profile lacks {key}")))
        };
        let state = map
            .get("state")
            .ok_or_else(|| Error::new("device profile lacks state"))?;
        Ok(DeviceProfile {
            android_id: required("android_id")?,
            guid: required("guid")?,
            state: StateBody::from_dict(state)?,
            storefront: string("storefront", "143441-1,29"),
            store_guid: string("store_guid", ""),
            device_id: string("device_id", ""),
            local_user_hash: string("local_user_hash", ""),
            routing_info: string("routing_info", ""),
            platform_name: string("platform_name", "store"),
            agent: string("user_agent", ""),
        })
    }
}

fn random_bytes(count: usize) -> Vec<u8> {
    let mut buffer = vec![0u8; count];
    rand::thread_rng().fill_bytes(&mut buffer);
    buffer
}

fn hex_lower(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn random_uuid() -> String {
    let mut bytes = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut bytes);
    bytes[6] = (bytes[6] & 0x0F) | 0x40;
    bytes[8] = (bytes[8] & 0x3F) | 0x80;
    let hex = hex_lower(&bytes);
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

fn plist_value_to_json(value: plist::Value) -> serde_json::Value {
    use serde_json::Value as Json;
    match value {
        plist::Value::Array(items) => {
            Json::Array(items.into_iter().map(plist_value_to_json).collect())
        }
        plist::Value::Dictionary(map) => {
            let mut object = serde_json::Map::new();
            for (key, value) in map {
                object.insert(key, plist_value_to_json(value));
            }
            Json::Object(object)
        }
        plist::Value::Boolean(value) => Json::Bool(value),
        plist::Value::Data(bytes) => {
            Json::Array(bytes.into_iter().map(Json::from).collect())
        }
        plist::Value::Date(date) => Json::String(date.to_xml_format()),
        plist::Value::Real(value) => serde_json::Number::from_f64(value)
            .map(Json::Number)
            .unwrap_or(Json::Null),
        plist::Value::Integer(value) => {
            if let Some(signed) = value.as_signed() {
                Json::from(signed)
            } else if let Some(unsigned) = value.as_unsigned() {
                Json::from(unsigned)
            } else {
                Json::Null
            }
        }
        plist::Value::String(value) => Json::String(value),
        plist::Value::Uid(value) => Json::from(value.get()),
        _ => Json::Null,
    }
}

pub(crate) fn decode_document(body: &[u8]) -> Result<serde_json::Value> {
    let trimmed = body
        .iter()
        .skip_while(|byte| byte.is_ascii_whitespace())
        .copied()
        .collect::<Vec<u8>>();
    if matches!(trimmed.first(), Some(b'{') | Some(b'[')) {
        let text = std::str::from_utf8(&trimmed).map_err(|e| Error::new(e.to_string()))?;
        return serde_json::from_str(text).map_err(|e| Error::new(e.to_string()));
    }
    let value = plist::Value::from_reader(std::io::Cursor::new(body))
        .map_err(|e| Error::new(e.to_string()))?;
    Ok(plist_value_to_json(value))
}

fn encode_plist(value: &plist::Value) -> Result<Vec<u8>> {
    let mut output = Vec::new();
    plist::to_writer_xml(&mut output, value).map_err(|e| Error::new(e.to_string()))?;
    Ok(output)
}

fn empty_plist_request() -> Result<Vec<u8>> {
    let mut body = plist::Dictionary::new();
    body.insert(
        "Header".to_owned(),
        plist::Value::Dictionary(plist::Dictionary::new()),
    );
    body.insert(
        "Request".to_owned(),
        plist::Value::Dictionary(plist::Dictionary::new()),
    );
    encode_plist(&plist::Value::Dictionary(body))
}

fn bytes_field(document: &serde_json::Value, key: &str) -> Result<Vec<u8>> {
    match document.get(key) {
        Some(serde_json::Value::String(text)) => {
            let cleaned: String = text
                .chars()
                .filter(|c| !c.is_ascii_whitespace())
                .collect();
            let padding = (4 - cleaned.len() % 4) % 4;
            let padded = format!("{cleaned}{}", "=".repeat(padding));
            BASE64_STANDARD
                .decode(padded)
                .map_err(|e| Error::new(e.to_string()))
        }
        Some(serde_json::Value::Array(items)) => items
            .iter()
            .map(|item| {
                item.as_u64()
                    .and_then(|value| u8::try_from(value).ok())
                    .ok_or_else(|| Error::new(format!("binary field {key} contains a non-byte")))
            })
            .collect(),
        _ => Err(Error::new(format!("missing binary field: {key}"))),
    }
}

fn status_ok(response: &serde_json::Value) -> Result<()> {
    if let Some(status) = response.get("Status").and_then(|value| value.as_object()) {
        let ec = match status.get("ec") {
            None => 0,
            Some(serde_json::Value::Number(number)) => number
                .as_i64()
                .or_else(|| number.as_u64().map(|value| value as i64))
                .unwrap_or(1),
            Some(serde_json::Value::Null) => 0,
            Some(_) => 1,
        };
        if ec != 0 {
            return Err(Error::new(format!(
                "provisioning step rejected (code {ec})"
            )));
        }
    }
    Ok(())
}

fn get_checked<H: HttpGet>(
    http: &H,
    url: &str,
    headers: &BTreeMap<String, String>,
    label: &str,
) -> Result<HttpResponse> {
    let response = http
        .get(url, headers, None)
        .map_err(|e| Error::new(e.to_string()))?;
    if response.status != 200 {
        return Err(Error::new(format!(
            "{label} failed (HTTP {})",
            response.status
        )));
    }
    Ok(response)
}

fn post_checked<H: HttpPost>(
    http: &H,
    url: &str,
    headers: &BTreeMap<String, String>,
    body: &[u8],
    label: &str,
) -> Result<HttpResponse> {
    let response = http
        .post(url, headers, body)
        .map_err(|e| Error::new(e.to_string()))?;
    if response.status != 200 {
        return Err(Error::new(format!(
            "{label} failed (HTTP {})",
            response.status
        )));
    }
    Ok(response)
}

fn response_object(document: &serde_json::Value) -> serde_json::Value {
    document
        .get("Response")
        .filter(|value| value.is_object())
        .cloned()
        .unwrap_or_else(|| serde_json::json!({}))
}

fn string_field(document: &serde_json::Value, key: &str) -> String {
    match document.get(key) {
        None | Some(serde_json::Value::Null) => String::new(),
        Some(serde_json::Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
    }
}

fn finish_store_session<H: HttpGet + HttpPost>(
    http: &H,
    session: &StoreProvisioningSession,
    finish_url: &str,
    adi_headers: &BTreeMap<String, String>,
    store_guid: &str,
    identity: &DeviceIdentity,
    storefront: &str,
    device_id: &str,
    local_user_hash: &str,
    agent: &str,
) -> Result<DeviceProfile> {
    let mut body = plist::Dictionary::new();
    body.insert(
        "clientData".to_owned(),
        plist::Value::String(BASE64_STANDARD.encode(session.request())),
    );
    body.insert(
        "guid".to_owned(),
        plist::Value::String(store_guid.to_owned()),
    );
    let finish_body = encode_plist(&plist::Value::Dictionary(body))?;
    let finish_response = post_checked(
        http,
        finish_url,
        adi_headers,
        &finish_body,
        "finish provisioning",
    )?;
    let finished = decode_document(&finish_response.body)?;
    let trust_key = bytes_field(&finished, "transportKey")?;
    let setting_info = bytes_field(&finished, "settingInfo")?;
    if trust_key.len() != 16 {
        return Err(Error::new("transport key must be 16 bytes"));
    }
    let state = session.finish(&setting_info, &trust_key)?;
    Ok(DeviceProfile {
        android_id: identity.android_id.clone(),
        guid: identity.guid.clone(),
        state,
        storefront: storefront.to_owned(),
        store_guid: store_guid.to_owned(),
        device_id: device_id.to_owned(),
        local_user_hash: local_user_hash.to_owned(),
        routing_info: String::new(),
        platform_name: "store".to_owned(),
        agent: agent.to_owned(),
    })
}

/// Execute the start/finish store provisioning flow and return a `DeviceProfile`.
pub fn provision_store<H: HttpGet + HttpPost>(
    http: &H,
    identity: &DeviceIdentity,
    now: f64,
    hardware: Option<[u8; 20]>,
    entropy: Option<BodyEntropy>,
    storefront: &str,
    start_url: Option<&str>,
    start_headers: Option<&BTreeMap<String, String>>,
) -> Result<DeviceProfile> {
    let hardware = hardware.unwrap_or_else(|| hardware_hash(&identity.android_id));
    let entropy = entropy.unwrap_or_else(|| BodyEntropy {
        session_random: random_bytes(32),
        first_nonce: random_bytes(20),
        second_nonce: random_bytes(20),
        padding: random_bytes(12),
    });
    let store_guid = store_guid_from_android_id(&identity.android_id);
    let device_id = if identity.device_id.is_empty() {
        device_id_from_android_id(&identity.android_id)
    } else {
        identity.device_id.clone()
    };
    let store_agent = android_user_agent(&identity.android_id);
    let (locale, tz_name) = storefront_region(Some(storefront), "en_US");
    let local_user_hash = hex_lower(&Sha256::digest(device_id.as_bytes()));
    let mut adi_headers = BTreeMap::new();
    adi_headers.insert("User-Agent".to_owned(), store_agent.clone());
    adi_headers.insert(
        "Content-Type".to_owned(),
        "application/x-apple-plist".to_owned(),
    );
    adi_headers.insert(
        "Accept-Language".to_owned(),
        locale.replace('_', "-"),
    );
    let mut control = BTreeMap::new();
    control.insert("User-Agent".to_owned(), "AppleMusic/6.0".to_owned());
    control.insert(
        "Content-Type".to_owned(),
        "application/x-www-form-urlencoded".to_owned(),
    );
    control.insert("X-Mme-Device-Id".to_owned(), device_id.clone());
    control.insert("X-Apple-I-MD-LU".to_owned(), local_user_hash.clone());
    control.insert("X-Apple-Client-App-Name".to_owned(), "Music".to_owned());
    control.insert(
        "X-Apple-I-Client-Time".to_owned(),
        utc_timestamp(now),
    );
    control.insert("X-Apple-I-TimeZone".to_owned(), tz_name.to_owned());
    control.insert("X-Apple-Locale".to_owned(), locale.to_owned());
    control.insert(
        "X-MMe-Client-Info".to_owned(),
        android_client_info(&identity.android_id),
    );
    let bag_response = get_checked(http, STORE_BAG_URL, &adi_headers, "bag request")?;
    let mut bag = decode_document(&bag_response.body)?;
    if let Some(inner) = bag.get("urlBag").filter(|value| value.is_object()) {
        bag = inner.clone();
    }
    let mut start_url = start_url.map(str::to_owned);
    if start_url.is_none() {
        let lookup_response = get_checked(http, GSA_LOOKUP, &control, "GS lookup")?;
        let lookup = decode_document(&lookup_response.body)?;
        start_url = lookup
            .get("urls")
            .and_then(|urls| urls.get("midStartProvisioning"))
            .and_then(|value| value.as_str())
            .map(str::to_owned);
    }
    if let Some(extra) = start_headers {
        for (key, value) in extra {
            control.insert(key.clone(), value.clone());
        }
    }
    let mut effective_lu = local_user_hash.clone();
    for (key, value) in &control {
        if key.eq_ignore_ascii_case("x-apple-i-md-lu") {
            effective_lu = value.clone();
        }
    }
    let finish_url = bag
        .get("amd-finish-provisioning")
        .and_then(|value| value.as_str())
        .map(str::to_owned);
    let start_url = start_url.filter(|value| !value.is_empty());
    let finish_url = finish_url.filter(|value| !value.is_empty());
    let (start_url, finish_url) = match (start_url, finish_url) {
        (Some(start), Some(finish)) => (start, finish),
        _ => return Err(Error::new("provisioning endpoints are missing")),
    };
    let empty = empty_plist_request()?;
    let start_response = post_checked(
        http,
        &start_url,
        &control,
        &empty,
        "start provisioning",
    )?;
    let started = response_object(&decode_document(&start_response.body)?);
    status_ok(&started)?;
    let spim = bytes_field(&started, "spim")?;
    let selector_random = random_bytes(64);
    let nonce = random_bytes(16);
    let session = StoreProvisioningSession::new(
        &spim,
        &selector_random,
        &hardware,
        &entropy,
        &nonce,
        now as u64,
    )?;
    finish_store_session(
        http,
        &session,
        &finish_url,
        &adi_headers,
        &store_guid,
        identity,
        storefront,
        &device_id,
        &effective_lu,
        &store_agent,
    )
}

/// Provision a fresh store profile from an AMD SP challenge captured at login
/// (hiro `provision_store_from_challenge`). `spim` 是原生 `AMD-Action::SP` 响应中
/// 解码的 `x-...-amd-data` 头（约 347B）。finish 步骤仅用 Android adi 头 POST
/// 260B `clientData`，并复用与 `provision_store` 相同的 272B store 次级块提取；
/// 与 `provision_store` 的区别：challenge 由登录响应提供，无需 GSA lookup + start POST。
#[allow(clippy::too_many_arguments)]
pub fn provision_store_from_challenge<H: HttpGet + HttpPost>(
    http: &H,
    identity: &DeviceIdentity,
    spim: &[u8],
    now: f64,
    hardware: Option<[u8; 20]>,
    entropy: Option<BodyEntropy>,
    storefront: &str,
    finish_url: Option<&str>,
    user_agent: Option<&str>,
    locale: Option<&str>,
) -> Result<DeviceProfile> {
    let hardware = hardware.unwrap_or_else(|| hardware_hash(&identity.android_id));
    let entropy = entropy.unwrap_or_else(|| BodyEntropy {
        session_random: random_bytes(32),
        first_nonce: random_bytes(20),
        second_nonce: random_bytes(20),
        padding: random_bytes(12),
    });
    let store_guid = store_guid_from_android_id(&identity.android_id);
    let device_id = if identity.device_id.is_empty() {
        device_id_from_android_id(&identity.android_id)
    } else {
        identity.device_id.clone()
    };
    if device_id.is_empty() {
        return Err(Error::new("store provisioning needs a device id or android id"));
    }
    let store_agent = user_agent
        .map(str::to_owned)
        .unwrap_or_else(|| android_user_agent(&identity.android_id));
    let (region_locale, _tz) = storefront_region(Some(storefront), "en_US");
    let accept_language = locale
        .map(str::to_owned)
        .unwrap_or_else(|| region_locale.replace('_', "-"));
    let mut adi_headers = BTreeMap::new();
    adi_headers.insert("User-Agent".to_owned(), store_agent.clone());
    adi_headers.insert(
        "Content-Type".to_owned(),
        "application/x-apple-plist".to_owned(),
    );
    adi_headers.insert("Accept-Language".to_owned(), accept_language);

    let mut finish_url = finish_url.map(str::to_owned);
    if finish_url.is_none() {
        let bag_response = get_checked(http, STORE_BAG_URL, &adi_headers, "bag request")?;
        let mut bag = decode_document(&bag_response.body)?;
        if let Some(inner) = bag.get("urlBag").filter(|value| value.is_object()) {
            bag = inner.clone();
        }
        finish_url = bag
            .get("amd-finish-provisioning")
            .and_then(|value| value.as_str())
            .map(str::to_owned);
    }
    let finish_url = finish_url
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Error::new("store provisioning endpoint is missing"))?;

    let selector_random = random_bytes(64);
    let nonce = random_bytes(16);
    let session = StoreProvisioningSession::new(
        spim,
        &selector_random,
        &hardware,
        &entropy,
        &nonce,
        now as u64,
    )?;
    finish_store_session(
        http,
        &session,
        &finish_url,
        &adi_headers,
        &store_guid,
        identity,
        storefront,
        &device_id,
        "",
        &store_agent,
    )
}

/// Provision a fresh Windows GrandSlam ADI device profile (platform=2, 208-byte secondary).
#[allow(clippy::too_many_arguments)]
pub fn provision_windows_device<H: HttpGet + HttpPost>(
    http: &H,
    device_id: Option<&str>,
    local_user_hash: Option<&str>,
    hardware: Option<[u8; 20]>,
    machine_guid: Option<&str>,
    storefront: &str,
    now: Option<f64>,
    start_url: Option<&str>,
    finish_url: Option<&str>,
    entropy: Option<BodyEntropy>,
    start_headers: Option<&BTreeMap<String, String>>,
) -> Result<DeviceProfile> {
    let now = now.unwrap_or_else(system_time_seconds);
    let resolved_device_id = device_id
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(random_uuid)
        .to_uppercase();
    let resolved_lu_hash = local_user_hash
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| hex_lower(&random_bytes(32)))
        .to_uppercase();
    let hardware = match hardware {
        Some(value) => value,
        None => Sha1::digest(format!("hiro:win-hardware:v1:{resolved_device_id}").as_bytes())
            .into(),
    };
    let resolved_guid = machine_guid
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| windows_machine_guid(Some(&hardware)));
    let entropy = entropy.unwrap_or_else(|| BodyEntropy {
        session_random: random_bytes(32),
        first_nonce: random_bytes(20),
        second_nonce: random_bytes(20),
        padding: random_bytes(12),
    });
    let (user_agent, client_info, app_name) = CLIENT_ENVIRONMENTS
        .iter()
        .find(|(name, _)| *name == "windows")
        .map(|(_, environment)| *environment)
        .ok_or_else(|| Error::new("windows client environment is missing"))?;
    let mut control = BTreeMap::new();
    control.insert("User-Agent".to_owned(), user_agent.to_owned());
    control.insert(
        "Content-Type".to_owned(),
        "application/x-www-form-urlencoded".to_owned(),
    );
    control.insert("X-Mme-Device-Id".to_owned(), resolved_device_id.clone());
    control.insert("X-Apple-I-MD-LU".to_owned(), resolved_lu_hash.clone());
    control.insert("X-MMe-Client-Info".to_owned(), client_info.to_owned());
    control.insert("X-Apple-Client-App-Name".to_owned(), app_name.to_owned());
    control.insert(
        "X-Apple-I-Client-Time".to_owned(),
        utc_timestamp(now),
    );
    control.insert("X-Apple-I-TimeZone".to_owned(), "UTC".to_owned());
    control.insert("X-Apple-Locale".to_owned(), "en_US".to_owned());
    if let Some(extra) = start_headers {
        for (key, value) in extra {
            control.insert(key.clone(), value.clone());
        }
    }
    let mut start_url = start_url.map(str::to_owned);
    let mut finish_url = finish_url.map(str::to_owned);
    if start_url.is_none() || finish_url.is_none() {
        let lookup_response = get_checked(http, GSA_LOOKUP, &control, "GS lookup")?;
        let lookup = decode_document(&lookup_response.body)?;
        let urls = lookup.get("urls");
        if start_url.is_none() {
            start_url = urls
                .and_then(|value| value.get("midStartProvisioning"))
                .and_then(|value| value.as_str())
                .map(str::to_owned);
        }
        if finish_url.is_none() {
            finish_url = urls
                .and_then(|value| value.get("midFinishProvisioning"))
                .and_then(|value| value.as_str())
                .map(str::to_owned);
        }
    }
    let start_url = start_url.filter(|value| !value.is_empty());
    let finish_url = finish_url.filter(|value| !value.is_empty());
    let (start_url, finish_url) = match (start_url, finish_url) {
        (Some(start), Some(finish)) => (start, finish),
        _ => return Err(Error::new("windows provisioning endpoints are missing")),
    };
    let empty = empty_plist_request()?;
    let start_response = post_checked(
        http,
        &start_url,
        &control,
        &empty,
        "windows start provisioning",
    )?;
    let started = response_object(&decode_document(&start_response.body)?);
    status_ok(&started)?;
    let spim = bytes_field(&started, "spim")?;
    let selector_random = random_bytes(64);
    let nonce = random_bytes(16);
    let session = GrandSlamProvisioningSession::new(
        &spim,
        &selector_random,
        &hardware,
        &entropy,
        &nonce,
        now as u64,
        PLATFORM_WINDOWS,
    )?;
    let mut request = plist::Dictionary::new();
    request.insert(
        "cpim".to_owned(),
        plist::Value::String(BASE64_STANDARD.encode(session.request())),
    );
    let mut finish_plist = plist::Dictionary::new();
    finish_plist.insert(
        "Header".to_owned(),
        plist::Value::Dictionary(plist::Dictionary::new()),
    );
    finish_plist.insert(
        "Request".to_owned(),
        plist::Value::Dictionary(request),
    );
    let finish_body = encode_plist(&plist::Value::Dictionary(finish_plist))?;
    let finish_response = post_checked(
        http,
        &finish_url,
        &control,
        &finish_body,
        "windows finish provisioning",
    )?;
    let finished = response_object(&decode_document(&finish_response.body)?);
    status_ok(&finished)?;
    let trust_key = bytes_field(&finished, "tk")?;
    let ptm = bytes_field(&finished, "ptm")?;
    if trust_key.len() != 16 {
        return Err(Error::new("trust key must be 16 bytes"));
    }
    let routing_info = string_field(&finished, "X-Apple-I-MD-RINFO");
    if routing_info.is_empty() {
        return Err(Error::new(
            "windows finish provisioning missing X-Apple-I-MD-RINFO",
        ));
    }
    let state = session.finish(&ptm, &trust_key)?;
    Ok(DeviceProfile {
        android_id: String::new(),
        guid: resolved_guid,
        state,
        storefront: storefront.to_owned(),
        store_guid: String::new(),
        device_id: resolved_device_id,
        local_user_hash: resolved_lu_hash,
        routing_info,
        platform_name: "windows".to_owned(),
        agent: String::new(),
    })
}
