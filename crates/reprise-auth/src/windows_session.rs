//! Windows-variant GrandSlam SRP -> PET -> Store session authentication flow.
//!
//! Rust port of hiro/auth/windows_session.py (AGPL-3.0, reimplemented).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock};

use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use num_bigint::BigUint;
use rand::RngCore;
use reprise_crypto::aescrypto::aes256_cbc_decrypt_nopad;
use reprise_crypto::{Error, Result};
use reprise_net::http::HttpResponse;
use reprise_net::{HttpGet, HttpPost};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::adi_state::PROFILE_GRANDSLAM;
use crate::profile::{
    decode_document, provision_windows_device, utc_timestamp, DeviceProfile, CLIENT_ENVIRONMENTS,
    GSA_LOOKUP,
};
use crate::sap::{SapEntropy, SapSession};
use crate::sap_driver::open_sap_session;
use crate::store::{
    decode_store_body, describe_profile_kind, format_store_rejection, storefront_from_bag,
    validate_store_profile, CookieJar, StoreClient, StoreSession, StoreSigner,
};

pub const WINDOWS_BAG_URL: &str = "https://init.itunes.apple.com/bag.xml?ix=6&os=windows";
pub const WINDOWS_CLIENT_APPLICATION: &str = "com.apple.AMPLibraryAgent";
pub const WINDOWS_AMD_SYNC_URL: &str = "https://auth.itunes.apple.com/auth/v1/otp/1.5/sync";
pub const WINDOWS_USER_AGENT: &str = "AMPLibraryAgent/1.7 (Windows 10.0.26300 x64; x64) Chromium/158.0.4370.45 build/156 (dt:2)";
pub const WINDOWS_SAP_DEVICE_TYPE: u32 = 1;
pub const WINDOWS_SAP_PLATFORM: &str = "windows";
pub const WINDOWS_DEFAULT_TZ: &str = "28800";
pub const WINDOWS_SECONDARY_SIZE: usize = 208;

pub const AUTOMATIC: &str = "automatic";
pub const TRUSTED_DEVICE: &str = "trusted_device";
pub const SMS: &str = "sms";

pub const XCODE_APP_INFO: &str = "com.apple.gs.xcode.auth";
pub const XCODE_USER_AGENT: &str = "Xcode";
pub const XCODE_VERSION: &str = "27.2 (27B52)";

pub const ANISETTE_KEYS: [&str; 6] = [
    "X-Apple-I-MD",
    "X-Apple-I-MD-M",
    "X-Apple-I-MD-LU",
    "X-Apple-I-MD-RINFO",
    "X-Mme-Device-Id",
    "X-MMe-Client-Info",
];

pub const CPD_KEYS: [&str; 9] = [
    "X-Apple-I-MD",
    "X-Apple-I-MD-M",
    "X-Apple-I-MD-LU",
    "X-Apple-I-MD-RINFO",
    "X-Mme-Device-Id",
    "X-MMe-Client-Info",
    "X-Apple-I-Client-Time",
    "X-Apple-I-TimeZone",
    "X-Apple-Locale",
];

pub const WINDOWS_STORE_ANISETTE_KEYS: [&str; 3] = [
    "X-Apple-I-MD",
    "X-Apple-I-MD-M",
    "X-Apple-I-MD-RINFO",
];

pub const WINDOWS_FAST_ANISETTE_KEYS: [&str; 7] = [
    "X-Apple-I-MD",
    "X-Apple-I-MD-M",
    "X-Apple-I-MD-RINFO",
    "X-Apple-I-MD-LU",
    "X-Apple-I-Client-Time",
    "X-Apple-I-TimeZone",
    "X-Apple-Locale",
];

pub const WINDOWS_AUTH_ANISETTE_KEYS: [&str; 9] = [
    "X-Apple-I-MD",
    "X-Apple-I-MD-M",
    "X-Apple-I-MD-RINFO",
    "X-Apple-I-MD-LU",
    "X-Apple-I-Client-Time",
    "X-Apple-I-TimeZone",
    "X-Apple-Locale",
    "X-Mme-Device-Id",
    "X-MMe-Client-Info",
];

pub const GROUP_PRIME_HEX: &str = concat!(
    "AC6BDB41324A9A9BF166DE5E1389582FAF72B6651987EE07FC3192943DB56050A37329CBB4A099ED8193E0757767A1",
    "3DD52312AB4B03310DCD7F48A9DA04FD50E8083969EDB767B0CF6095179A163AB3661A05FBD5FAAAE82918A9962F0B",
    "93B855F97993EC975EEAA80D740ADBF4FF747359D041D5C33EA71D281E446B14773BCA97B43A23FB801676BD207A43",
    "6C6481F1D2B9078717461A5B9D32E688F87748544523B524B0D57D5EA77A2775D2ECFA032CFBDBF52FB37861602790",
    "04E57AE6AF874E7303CE53299CCC041C7BC308D82A5698F3A8D0C38271AE35F8E9DBFBB694B5C803D89F7AE435DE23",
    "6D525F54759B65E372FCD68EF20FA7111F9E4AFF73"
);
pub const GENERATOR: u32 = 2;

pub type WindowsClock = Arc<dyn Fn() -> f64 + Send + Sync>;

fn current_time() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs_f64())
        .unwrap_or(0.0)
}

pub fn system_clock() -> WindowsClock {
    Arc::new(current_time)
}

fn clock_now(clock: Option<&WindowsClock>) -> f64 {
    clock.map(|clock| clock()).unwrap_or_else(current_time)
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

fn windows_environment() -> Result<(&'static str, &'static str, &'static str)> {
    CLIENT_ENVIRONMENTS
        .iter()
        .find(|(name, _)| *name == "windows")
        .map(|(_, environment)| *environment)
        .ok_or_else(|| Error::new("windows client environment is missing"))
}

pub fn group_prime() -> &'static BigUint {
    static PRIME: OnceLock<BigUint> = OnceLock::new();
    PRIME.get_or_init(|| {
        let bytes: Vec<u8> = (0..GROUP_PRIME_HEX.len() / 2)
            .map(|i| {
                u8::from_str_radix(&GROUP_PRIME_HEX[i * 2..i * 2 + 2], 16)
                    .expect("SRP group prime is valid hex")
            })
            .collect();
        BigUint::from_bytes_be(&bytes)
    })
}

/// Encode a non-negative integer as a minimal big-endian byte string (`0` -> `[0]`).
pub fn encode_number(value: &BigUint) -> Vec<u8> {
    if value == &BigUint::from(0u32) {
        return vec![0];
    }
    value.to_bytes_be()
}

/// Concatenate `parts` and return their SHA-256 digest.
pub fn sha256_parts(parts: &[&[u8]]) -> [u8; 32] {
    let mut digest = Sha256::new();
    for part in parts {
        digest.update(part);
    }
    digest.finalize().into()
}

pub fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    const BLOCK: usize = 64;
    let mut padded = [0u8; BLOCK];
    if key.len() > BLOCK {
        let digest = sha256_parts(&[key]);
        padded[..32].copy_from_slice(&digest);
    } else {
        padded[..key.len()].copy_from_slice(key);
    }
    let mut inner = Vec::with_capacity(BLOCK + data.len());
    for byte in padded {
        inner.push(byte ^ 0x36);
    }
    inner.extend_from_slice(data);
    let inner_digest = sha256_parts(&[&inner]);
    let mut outer = Vec::with_capacity(BLOCK + 32);
    for byte in padded {
        outer.push(byte ^ 0x5c);
    }
    outer.extend_from_slice(&inner_digest);
    sha256_parts(&[&outer])
}

fn pbkdf2_hmac_sha256(password: &[u8], salt: &[u8], iterations: u32) -> [u8; 32] {
    let mut input = Vec::with_capacity(salt.len() + 4);
    input.extend_from_slice(salt);
    input.extend_from_slice(&1u32.to_be_bytes());
    let mut block = hmac_sha256(password, &input);
    let mut result = block;
    for _ in 1..iterations {
        block = hmac_sha256(password, &block);
        for i in 0..32 {
            result[i] ^= block[i];
        }
    }
    result
}

/// Derive the SRP password key with PBKDF2-HMAC-SHA256.
pub fn password_key(
    password: &str,
    salt: &[u8],
    iterations: u32,
    hex_password: bool,
) -> Result<[u8; 32]> {
    if password.is_empty() || password.chars().count() > 4096 || salt.is_empty() || salt.len() > 1024 {
        return Err(Error::new("invalid password derivation input"));
    }
    if iterations == 0 || iterations > 1_000_000 {
        return Err(Error::new("invalid password derivation iterations"));
    }
    let hashed = sha256_parts(&[password.as_bytes()]);
    let derived_input: Vec<u8> = if hex_password {
        hashed
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
            .into_bytes()
    } else {
        hashed.to_vec()
    };
    Ok(pbkdf2_hmac_sha256(&derived_input, salt, iterations))
}

pub struct SrpClient {
    a: BigUint,
    public: BigUint,
}

impl SrpClient {
    pub fn new(secret: Option<&[u8]>) -> Result<Self> {
        let secret: Vec<u8> = match secret {
            Some(value) if !value.is_empty() => value.to_vec(),
            _ => {
                let mut buffer = vec![0u8; 32];
                rand::rngs::OsRng.fill_bytes(&mut buffer);
                buffer
            }
        };
        if secret.len() > 32 {
            return Err(Error::new("SRP ephemeral must be at most 32 bytes"));
        }
        let a = BigUint::from_bytes_be(&secret);
        if a == BigUint::from(0u32) {
            return Err(Error::new("invalid SRP ephemeral"));
        }
        let public = BigUint::from(GENERATOR).modpow(&a, group_prime());
        Ok(Self { a, public })
    }

    pub fn public_bytes(&self) -> Vec<u8> {
        encode_number(&self.public)
    }

    pub fn compute_proof(
        &self,
        server_public: &[u8],
        salt: &[u8],
        iterations: u32,
        username: &str,
        password: &str,
        protocol: &str,
    ) -> Result<(Vec<u8>, Vec<u8>, Vec<u8>)> {
        if protocol != "s2k" && protocol != "s2k_fo" {
            return Err(Error::new("invalid SRP challenge"));
        }
        let modulus = group_prime();
        let server = BigUint::from_bytes_be(server_public) % modulus;
        if server == BigUint::from(0u32) {
            return Err(Error::new("invalid SRP server public key"));
        }
        let encoded_client = encode_number(&self.public);
        let encoded_server = encode_number(&server);
        let encoded_modulus = encode_number(modulus);
        let mut padded_generator = vec![0u8; encoded_modulus.len()];
        if let Some(last) = padded_generator.last_mut() {
            *last = GENERATOR as u8;
        }
        let scrambling =
            BigUint::from_bytes_be(&sha256_parts(&[&encoded_client, &encoded_server]));
        if scrambling == BigUint::from(0u32) {
            return Err(Error::new("invalid SRP scrambling parameter"));
        }
        let multiplier =
            BigUint::from_bytes_be(&sha256_parts(&[&encoded_modulus, &padded_generator]));
        let derived = password_key(password, salt, iterations, protocol == "s2k_fo")?;
        let password_hash = sha256_parts(&[b":", &derived]);
        let exponent = BigUint::from_bytes_be(&sha256_parts(&[salt, &password_hash]));
        let verifier = BigUint::from(GENERATOR).modpow(&exponent, modulus);
        let product = (&multiplier * &verifier) % modulus;
        let shared_base = (&server + modulus - product) % modulus;
        let shared_exponent = &self.a + &scrambling * &exponent;
        let premaster = shared_base.modpow(&shared_exponent, modulus);
        let session_key = sha256_parts(&[&encode_number(&premaster)]);
        let group_hash = sha256_parts(&[&encoded_modulus]);
        let generator_hash = sha256_parts(&[&padded_generator]);
        let mixed: Vec<u8> = group_hash
            .iter()
            .zip(generator_hash.iter())
            .map(|(left, right)| left ^ right)
            .collect();
        let username_hash = sha256_parts(&[username.as_bytes()]);
        let client_proof = sha256_parts(&[
            &mixed,
            &username_hash,
            salt,
            &encoded_client,
            &encoded_server,
            &session_key,
        ]);
        let server_proof = sha256_parts(&[&encoded_client, &client_proof, &session_key]);
        Ok((
            client_proof.to_vec(),
            server_proof.to_vec(),
            session_key.to_vec(),
        ))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustedPhoneNumber {
    pub id: i64,
    pub number: String,
}

pub type PhoneSelector = Arc<dyn Fn(&[TrustedPhoneNumber]) -> i64 + Send + Sync>;

#[derive(Clone)]
pub struct VerificationOptions {
    pub method: String,
    pub phone_number_id: i64,
    pub select_phone: Option<PhoneSelector>,
}

impl Default for VerificationOptions {
    fn default() -> Self {
        Self {
            method: AUTOMATIC.to_owned(),
            phone_number_id: 0,
            select_phone: None,
        }
    }
}

impl VerificationOptions {
    pub fn new(method: &str, phone_number_id: i64) -> Self {
        Self {
            method: method.to_owned(),
            phone_number_id,
            select_phone: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct WindowsTwoFactorChallenge {
    pub channel: String,
    pub already_sent: bool,
    pub adsid: String,
    pub status: Value,
    pub session: Value,
    pub urls: BTreeMap<String, String>,
    pub trusted_phones: Vec<TrustedPhoneNumber>,
}

impl std::fmt::Display for WindowsTwoFactorChallenge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "two-factor verification required ({})", self.channel)
    }
}

#[derive(Debug, Clone)]
pub struct WindowsGsaLoginResult {
    pub session: Value,
    pub adsid: String,
    pub dsid: String,
    pub pet: String,
}

#[derive(Debug, Clone)]
pub enum WindowsLoginOutcome {
    Authenticated(WindowsGsaLoginResult),
    Challenge(WindowsTwoFactorChallenge),
}

pub struct WindowsSessionBundle<H> {
    pub windows_profile: DeviceProfile,
    pub store_profile: DeviceProfile,
    pub store_client: StoreClient<H>,
    pub store_session: StoreSession,
    pub gsa: WindowsGsaLoginResult,
}

/// Format Unix epoch `seconds` as UTC ISO-8601 `YYYY-MM-DDTHH:MM:SSZ`.
pub fn iso_timestamp(seconds: f64) -> String {
    utc_timestamp(seconds)
}

/// Ensure `profile` is a Windows GrandSlam (208-byte secondary) device profile.
pub fn validate_windows_profile(profile: &DeviceProfile) -> Result<()> {
    if profile.state.profile != PROFILE_GRANDSLAM {
        return Err(Error::new(format!(
            "Windows GrandSlam auth requires a GrandSlam device profile, got {}",
            describe_profile_kind(profile)
        )));
    }
    if profile.state.secondary.len() != WINDOWS_SECONDARY_SIZE {
        return Err(Error::new(format!(
            "Windows GrandSlam auth requires a 208B secondary profile, got {}B",
            profile.state.secondary.len()
        )));
    }
    Ok(())
}

/// Return a callable generating fresh Windows GrandSlam Anisette headers.
pub fn build_windows_gsa_headers(
    profile: &DeviceProfile,
    clock: Option<WindowsClock>,
) -> Result<impl Fn() -> Result<BTreeMap<String, String>> + Send + Sync> {
    validate_windows_profile(profile)?;
    let profile = profile.clone();
    let clock = clock.unwrap_or_else(system_clock);
    Ok(move || {
        let now = clock();
        let mut headers = profile.anisette_headers(Some(now))?;
        headers
            .entry("X-Apple-Locale".to_owned())
            .or_insert_with(|| "en_US".to_owned());
        headers
            .entry("X-Apple-I-TimeZone".to_owned())
            .or_insert_with(|| "UTC".to_owned());
        headers.insert("X-Apple-I-Client-Time".to_owned(), iso_timestamp(now));
        Ok(headers)
    })
}

/// Build Windows GrandSlam Anisette headers to overlay on Store and Play requests.
pub fn build_windows_store_headers(
    profile: &DeviceProfile,
    clock: Option<&WindowsClock>,
    include_full_anisette: bool,
    tz_offset: Option<&str>,
    accept_language: Option<&str>,
) -> Result<BTreeMap<String, String>> {
    validate_windows_profile(profile)?;
    let now = clock_now(clock);
    let full = profile.anisette_headers(Some(now))?;
    let keys: &[&str] = if include_full_anisette {
        &WINDOWS_AUTH_ANISETTE_KEYS
    } else {
        &WINDOWS_STORE_ANISETTE_KEYS
    };
    let mut headers = BTreeMap::new();
    for key in keys {
        if let Some(value) = full.get(*key).filter(|value| !value.is_empty()) {
            headers.insert((*key).to_owned(), value.clone());
        }
    }
    if let Some(tz_offset) = tz_offset {
        headers.insert("X-Apple-Tz".to_owned(), tz_offset.to_owned());
    }
    if let Some(accept_language) = accept_language {
        headers.insert("Accept-Language".to_owned(), accept_language.to_owned());
    }
    Ok(headers)
}

/// Fetch the GrandSlam URL bag once for shared provisioning and SRP authentication.
pub fn lookup_gsa_urls<H: HttpGet + HttpPost>(
    http: &H,
    headers: Option<&BTreeMap<String, String>>,
) -> Result<BTreeMap<String, String>> {
    let mut req_headers = headers.cloned().unwrap_or_default();
    if !req_headers.contains_key("User-Agent") {
        let (user_agent, client_info, app_name) = windows_environment()?;
        req_headers
            .entry("User-Agent".to_owned())
            .or_insert_with(|| user_agent.to_owned());
        req_headers
            .entry("X-MMe-Client-Info".to_owned())
            .or_insert_with(|| client_info.to_owned());
        req_headers
            .entry("X-Apple-Client-App-Name".to_owned())
            .or_insert_with(|| app_name.to_owned());
    }
    req_headers
        .entry("Accept".to_owned())
        .or_insert_with(|| "*/*".to_owned());
    let response = http
        .get(GSA_LOOKUP, &req_headers, None)
        .map_err(|e| Error::new(e.to_string()))?;
    if response.status != 200 {
        return Err(Error::new(format!(
            "GrandSlam URL bag lookup failed (HTTP {})",
            response.status
        )));
    }
    let document = decode_document(&response.body)?;
    let urls = document
        .get("urls")
        .and_then(Value::as_object)
        .filter(|urls| !urls.is_empty())
        .ok_or_else(|| Error::new("GrandSlam URL bag has no urls table"))?;
    Ok(urls
        .iter()
        .filter_map(|(key, value)| value.as_str().map(|text| (key.clone(), text.to_owned())))
        .collect())
}

fn authentication_headers(
    anisette: &BTreeMap<String, String>,
    seconds: f64,
) -> Result<BTreeMap<String, String>> {
    let missing: Vec<&str> = ANISETTE_KEYS
        .iter()
        .copied()
        .filter(|key| anisette.get(*key).map(|v| v.is_empty()).unwrap_or(true))
        .collect();
    if !missing.is_empty() {
        return Err(Error::new(format!(
            "missing fresh anisette headers: {}",
            missing.join(", ")
        )));
    }
    let mut headers = anisette.clone();
    headers.insert(
        "X-Apple-I-Client-Time".to_owned(),
        iso_timestamp(seconds),
    );
    headers.insert("Content-Type".to_owned(), "text/x-xml-plist".to_owned());
    headers.insert("Accept".to_owned(), "*/*".to_owned());
    let (user_agent, _, _) = windows_environment()?;
    headers
        .entry("User-Agent".to_owned())
        .or_insert_with(|| user_agent.to_owned());
    Ok(headers)
}

fn client_data(headers: &BTreeMap<String, String>) -> Value {
    let mut data = Map::new();
    data.insert("bootstrap".to_owned(), Value::Bool(true));
    data.insert("icscrec".to_owned(), Value::Bool(true));
    data.insert("pbe".to_owned(), Value::Bool(false));
    data.insert("prkgen".to_owned(), Value::Bool(true));
    data.insert("svct".to_owned(), Value::String("iCloud".to_owned()));
    for key in CPD_KEYS {
        data.insert(
            key.to_owned(),
            Value::String(headers.get(key).cloned().unwrap_or_default()),
        );
    }
    if let Some(serial) = headers
        .get("X-Apple-I-SRL-NO")
        .filter(|value| !value.is_empty())
    {
        data.insert("X-Apple-I-SRL-NO".to_owned(), Value::String(serial.clone()));
    }
    Value::Object(data)
}

fn parse_session(clear: &[u8]) -> Result<Value> {
    let start = clear
        .iter()
        .position(|byte| !byte.is_ascii_whitespace())
        .unwrap_or(clear.len());
    if clear[start..].starts_with(b"<dict>") {
        let mut wrapped =
            b"<?xml version=\"1.0\" encoding=\"UTF-8\"?><plist version=\"1.0\">".to_vec();
        wrapped.extend_from_slice(clear);
        wrapped.extend_from_slice(b"</plist>");
        return decode_document(&wrapped);
    }
    decode_document(clear)
}

fn decrypt_session_blob(blob: &[u8], key: &[u8]) -> Result<Vec<u8>> {
    if blob.is_empty() {
        return Err(Error::new("empty session blob"));
    }
    let cipher_key = hmac_sha256(key, b"extra data key:");
    let iv = hmac_sha256(key, b"extra data iv:");
    let padded = aes256_cbc_decrypt_nopad(&cipher_key, &iv[..16], blob)?;
    let Some(&pad) = padded.last() else {
        return Err(Error::new("empty session blob"));
    };
    let pad = pad as usize;
    if !(1..=16).contains(&pad) || padded[padded.len() - pad..] != vec![pad as u8; pad] {
        return Err(Error::new("invalid session padding"));
    }
    Ok(padded[..padded.len() - pad].to_vec())
}

fn json_bytes(value: Option<&Value>) -> Result<Vec<u8>> {
    match value {
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| {
                item.as_u64()
                    .filter(|byte| *byte <= 255)
                    .map(|byte| byte as u8)
                    .ok_or_else(|| Error::new("invalid binary field"))
            })
            .collect(),
        Some(Value::String(text)) => BASE64_STANDARD
            .decode(text)
            .map_err(|e| Error::new(e.to_string())),
        _ => Err(Error::new("missing binary field")),
    }
}

fn json_to_plist(value: &Value) -> Option<plist::Value> {
    match value {
        Value::Null => None,
        Value::Bool(flag) => Some(plist::Value::Boolean(*flag)),
        Value::Number(number) => {
            if let Some(signed) = number.as_i64() {
                Some(plist::Value::Integer(signed.into()))
            } else if let Some(unsigned) = number.as_u64() {
                Some(plist::Value::Integer(unsigned.into()))
            } else {
                number.as_f64().map(plist::Value::Real)
            }
        }
        Value::String(text) => Some(plist::Value::String(text.clone())),
        Value::Array(items) => Some(plist::Value::Array(
            items.iter().filter_map(json_to_plist).collect(),
        )),
        Value::Object(map) => {
            let mut dict = plist::Dictionary::new();
            for (key, item) in map {
                if let Some(converted) = json_to_plist(item) {
                    dict.insert(key.clone(), converted);
                }
            }
            Some(plist::Value::Dictionary(dict))
        }
    }
}

fn encode_plist_root(value: &Value) -> Result<Vec<u8>> {
    let plist_value = json_to_plist(value).ok_or_else(|| Error::new("invalid plist body"))?;
    let mut output = Vec::new();
    plist::to_writer_xml(&mut output, &plist_value).map_err(|e| Error::new(e.to_string()))?;
    Ok(output)
}

fn encode_plist_dictionary(dict: &plist::Dictionary) -> Result<Vec<u8>> {
    let mut output = Vec::new();
    plist::to_writer_xml(&mut output, &plist::Value::Dictionary(dict.clone()))
        .map_err(|e| Error::new(e.to_string()))?;
    Ok(output)
}

fn check_status(response: &Value) -> Result<()> {
    let Some(status) = response.get("Status").and_then(Value::as_object) else {
        return Ok(());
    };
    let code = status.get("ec").and_then(Value::as_i64).unwrap_or(0);
    if code != 0 {
        let em = status.get("em").and_then(Value::as_str).unwrap_or("");
        let suffix = if em.is_empty() {
            String::new()
        } else {
            format!(": {em}")
        };
        return Err(Error::new(format!(
            "GrandSlam authentication rejected (code {code}{suffix})"
        )));
    }
    Ok(())
}

fn trusted_device_code_already_sent(response: &Value, session: &Value) -> bool {
    let status = response.get("Status").and_then(Value::as_object);
    if status
        .and_then(|map| map.get("au"))
        .map(|value| truthy(Some(value)))
        .unwrap_or(false)
    {
        return false;
    }
    let session_status = session
        .get("status-code")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    session_status == 409
        || ((session_status == 0 || session_status == 200)
            && status
                .and_then(|map| map.get("hsc"))
                .and_then(Value::as_i64)
                == Some(409))
}

fn two_factor_state(response: &Value, session: &Value) -> Result<&'static str> {
    let status = response.get("Status").and_then(Value::as_object);
    let mode = status
        .and_then(|map| map.get("au"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if mode == "secondaryAuth" {
        return Ok("sms");
    }
    let session_status = session
        .get("status-code")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    if mode == "trustedDeviceSecondaryAuth"
        || session_status == 409
        || ((session_status == 0 || session_status == 200)
            && status
                .and_then(|map| map.get("hsc"))
                .and_then(Value::as_i64)
                == Some(409))
    {
        return Ok("two-factor");
    }
    if session_status != 0 && session_status != 200 {
        return Err(Error::new(format!(
            "GrandSlam session rejected (status {session_status})"
        )));
    }
    let token = session
        .get("t")
        .and_then(|value| value.get("com.apple.gs.idms.pet"))
        .and_then(|value| value.get("token"))
        .and_then(Value::as_str)
        .filter(|token| !token.is_empty());
    if token.is_none() {
        return Err(Error::new(
            "GrandSlam session did not return a usable PET token",
        ));
    }
    Ok("authenticated")
}

fn identity_token(session: &Value) -> String {
    let adsid = py_str(session.get("adsid"));
    let token = py_str(session.get("GsIdmsToken"));
    BASE64_STANDARD.encode(format!("{adsid}:{token}").as_bytes())
}

fn trusted_device_headers(
    headers: &BTreeMap<String, String>,
    token: &str,
) -> BTreeMap<String, String> {
    let mut out = headers.clone();
    out.insert("X-Apple-Identity-Token".to_owned(), token.to_owned());
    out.insert("X-Apple-App-Info".to_owned(), XCODE_APP_INFO.to_owned());
    out.insert("User-Agent".to_owned(), XCODE_USER_AGENT.to_owned());
    if !out.keys().any(|key| key.eq_ignore_ascii_case("x-xcode-version")) {
        out.insert("X-Xcode-Version".to_owned(), XCODE_VERSION.to_owned());
    }
    out.insert("Accept".to_owned(), "text/x-xml-plist".to_owned());
    out
}

fn clean_code(value: &str) -> Result<String> {
    let code: String = value.chars().filter(|c| !c.is_whitespace()).collect();
    if code.len() != 6 || !code.chars().all(|c| c.is_ascii_digit()) {
        return Err(Error::new("the verification code must contain six digits"));
    }
    Ok(code)
}

fn result_from_session(session: &Value) -> Result<WindowsGsaLoginResult> {
    let pet = session
        .get("t")
        .and_then(|value| value.get("com.apple.gs.idms.pet"))
        .and_then(|value| value.get("token"))
        .and_then(Value::as_str)
        .filter(|token| !token.is_empty())
        .map(str::to_owned);
    let adsid = session
        .get("adsid")
        .filter(|value| truthy(Some(value)))
        .map(|value| py_str(Some(value)));
    let dsid = match session.get("DsPrsId") {
        Some(value) if !value.is_null() && !value.is_boolean() => py_str(Some(value)),
        _ => adsid.clone().unwrap_or_default(),
    };
    let (Some(pet), Some(adsid)) = (pet, adsid) else {
        return Err(Error::new(
            "session is missing the account PET token or identifier",
        ));
    };
    if dsid.is_empty() {
        return Err(Error::new(
            "session is missing the account PET token or identifier",
        ));
    }
    Ok(WindowsGsaLoginResult {
        session: session.clone(),
        adsid,
        dsid,
        pet,
    })
}

/// GrandSlam SRP-6a and 2FA client adapted for Windows platform=2 Anisette profiles.
pub struct WindowsGrandSlamClient<'a, H> {
    http: &'a H,
    profile: DeviceProfile,
    clock: WindowsClock,
    anisette: Box<dyn Fn() -> Result<BTreeMap<String, String>> + Send + Sync>,
    pub urls: BTreeMap<String, String>,
}

impl<'a, H: HttpGet + HttpPost> WindowsGrandSlamClient<'a, H> {
    pub fn new(
        http: &'a H,
        profile: &DeviceProfile,
        clock: Option<WindowsClock>,
        urls: Option<BTreeMap<String, String>>,
    ) -> Result<Self> {
        validate_windows_profile(profile)?;
        let clock = clock.unwrap_or_else(system_clock);
        let anisette = build_windows_gsa_headers(profile, Some(clock.clone()))?;
        Ok(Self {
            http,
            profile: profile.clone(),
            clock,
            anisette: Box::new(anisette),
            urls: urls.unwrap_or_default(),
        })
    }

    pub fn profile(&self) -> &DeviceProfile {
        &self.profile
    }

    /// Build fresh GrandSlam request headers for the current clock instant.
    pub fn headers(&self) -> Result<BTreeMap<String, String>> {
        let anisette = (self.anisette)()?;
        authentication_headers(&anisette, (self.clock)())
    }

    /// Fetch and cache the GrandSlam URL bag dictionary.
    pub fn lookup(&mut self) -> Result<BTreeMap<String, String>> {
        let headers = self.headers()?;
        self.urls = lookup_gsa_urls(self.http, Some(&headers))?;
        Ok(self.urls.clone())
    }

    fn post(&mut self, url: &str, request: plist::Dictionary) -> Result<Value> {
        let headers = self.headers()?;
        let mut payload = request;
        payload.insert(
            "cpd".to_owned(),
            json_to_plist(&client_data(&headers))
                .unwrap_or_else(|| plist::Value::Dictionary(plist::Dictionary::new())),
        );
        let mut header = plist::Dictionary::new();
        header.insert(
            "Version".to_owned(),
            plist::Value::String("1.0.1".to_owned()),
        );
        let mut root = plist::Dictionary::new();
        root.insert("Header".to_owned(), plist::Value::Dictionary(header));
        root.insert("Request".to_owned(), plist::Value::Dictionary(payload));
        let body = encode_plist_dictionary(&root)?;
        let response = self
            .http
            .post(url, &headers, &body)
            .map_err(|e| Error::new(e.to_string()))?;
        if response.status != 200 {
            return Err(Error::new(format!(
                "GrandSlam request failed (HTTP {})",
                response.status
            )));
        }
        let document = decode_document(&response.body)?;
        let parsed = document
            .get("Response")
            .filter(|value| value.is_object())
            .cloned()
            .ok_or_else(|| Error::new("GrandSlam response is missing Response dictionary"))?;
        check_status(&parsed)?;
        Ok(parsed)
    }

    fn json_headers(&self, token: &str) -> Result<BTreeMap<String, String>> {
        let mut headers = trusted_device_headers(&self.headers()?, token);
        headers.insert("Content-Type".to_owned(), "application/json".to_owned());
        headers.insert("Accept".to_owned(), "application/json".to_owned());
        Ok(headers)
    }

    fn trusted_phones(
        &self,
        url: &str,
        headers: &BTreeMap<String, String>,
        options: &VerificationOptions,
    ) -> Result<(i64, bool, Vec<TrustedPhoneNumber>)> {
        let reply = self
            .http
            .get(url, headers, None)
            .map_err(|e| Error::new(e.to_string()))?;
        if reply.status != 200 && reply.status != 201 {
            return Err(Error::new(format!(
                "cannot read SMS verification configuration (HTTP {})",
                reply.status
            )));
        }
        let reply_body = if reply.body.is_empty() {
            b"{}".as_slice()
        } else {
            reply.body.as_slice()
        };
        let document: Value = serde_json::from_slice(reply_body)
            .map_err(|_| Error::new("SMS verification configuration is not JSON"))?;
        let container = if document
            .get("phoneNumberVerification")
            .map(Value::is_object)
            .unwrap_or(false)
        {
            document["phoneNumberVerification"].clone()
        } else if document.is_object() {
            document.clone()
        } else {
            Value::Object(Map::new())
        };
        let phones = container
            .get("trustedPhoneNumbers")
            .and_then(Value::as_array)
            .filter(|phones| !phones.is_empty() && phones.len() <= 32)
            .ok_or_else(|| Error::new("no trusted SMS phone numbers are available"))?;
        let mut choices = Vec::with_capacity(phones.len());
        for phone in phones {
            let phone = phone
                .as_object()
                .ok_or_else(|| Error::new("malformed trusted phone number"))?;
            let identifier = phone
                .get("id")
                .and_then(|value| {
                    if value.is_boolean() {
                        None
                    } else {
                        value.as_i64()
                    }
                })
                .filter(|id| *id > 0)
                .ok_or_else(|| Error::new("invalid trusted phone identifier"))?;
            let number = phone
                .get("numberWithDialCode")
                .map(|value| py_str(Some(value)))
                .unwrap_or_default();
            choices.push(TrustedPhoneNumber {
                id: identifier,
                number,
            });
        }
        let phone_id = match &options.select_phone {
            Some(select) => select(&choices),
            None => {
                if choices.len() != 1 {
                    return Err(Error::new(
                        "several SMS numbers are available; choose one",
                    ));
                }
                choices[0].id
            }
        };
        if !choices.iter().any(|choice| choice.id == phone_id) {
            return Err(Error::new("the chosen SMS number is not in the trusted list"));
        }
        let already_sent = reply.status == 201 && phone_id == choices[0].id;
        Ok((phone_id, already_sent, choices))
    }

    fn trigger_trusted_device(
        &self,
        complete: &Value,
        session: &Value,
        token: &str,
    ) -> Result<bool> {
        if trusted_device_code_already_sent(complete, session) {
            return Ok(true);
        }
        let url = self
            .urls
            .get("trustedDeviceSecondaryAuth")
            .ok_or_else(|| Error::new("URL bag has no trustedDeviceSecondaryAuth entry"))?;
        let trigger = self
            .http
            .get(url, &trusted_device_headers(&self.headers()?, token), None)
            .map_err(|e| Error::new(e.to_string()))?;
        if trigger.status != 200 {
            return Err(Error::new(format!(
                "could not request trusted-device verification (HTTP {})",
                trigger.status
            )));
        }
        Ok(false)
    }

    /// Submit a 6-digit trusted-device verification code to GrandSlam.
    pub fn submit_trusted_device_code(&self, session: &Value, code: &str) -> Result<()> {
        let url = self
            .urls
            .get("validateCode")
            .ok_or_else(|| Error::new("URL bag has no validateCode entry"))?;
        let token = identity_token(session);
        let mut headers = trusted_device_headers(&self.headers()?, &token);
        headers.insert("security-code".to_owned(), clean_code(code)?);
        let verified = self
            .http
            .get(url, &headers, None)
            .map_err(|e| Error::new(e.to_string()))?;
        if verified.status != 200 {
            return Err(Error::new(format!(
                "two-factor request failed (HTTP {})",
                verified.status
            )));
        }
        let reply = decode_document(&verified.body)?;
        let status = reply.get("Status").unwrap_or(&reply);
        let confirmed = status
            .as_object()
            .map(|map| {
                map.get("ec")
                    .map(|value| !value.is_boolean() && value.as_i64() == Some(0))
                    .unwrap_or(false)
            })
            .unwrap_or(false);
        if !confirmed {
            return Err(Error::new("the verification code was not confirmed"));
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn verify_two_factor(
        &mut self,
        complete: &Value,
        session: &Value,
        state: &str,
        two_factor: Option<&mut dyn FnMut() -> String>,
        verification: Option<&VerificationOptions>,
        trigger_push_when_missing_callback: bool,
    ) -> Result<Option<WindowsTwoFactorChallenge>> {
        let options = verification.cloned().unwrap_or_default();
        let token = identity_token(session);
        let use_sms = options.method == SMS || (options.method == AUTOMATIC && state == "sms");
        if state == "sms" && !use_sms {
            return Err(Error::new(
                "the account requires SMS verification; choose the SMS method",
            ));
        }
        if use_sms {
            let url = self
                .urls
                .get("secondaryAuth")
                .ok_or_else(|| Error::new("URL bag has no secondaryAuth entry"))?
                .clone();
            let mut phone_id = options.phone_number_id;
            let mut already_sent = false;
            let mut choices = Vec::new();
            if phone_id <= 0 {
                let headers = self.json_headers(&token)?;
                let (selected, sent, listed) = self.trusted_phones(&url, &headers, &options)?;
                phone_id = selected;
                already_sent = sent;
                choices = listed;
            }
            let Some(callback) = two_factor else {
                return Ok(Some(WindowsTwoFactorChallenge {
                    channel: SMS.to_owned(),
                    already_sent,
                    adsid: py_str(session.get("adsid")),
                    status: complete
                        .get("Status")
                        .cloned()
                        .unwrap_or_else(|| Value::Object(Map::new())),
                    session: session.clone(),
                    urls: self.urls.clone(),
                    trusted_phones: choices,
                }));
            };
            if !already_sent {
                let body = serde_json::to_vec(
                    &serde_json::json!({"phoneNumber": {"id": phone_id}, "mode": "sms"}),
                )
                .map_err(|e| Error::new(e.to_string()))?;
                let headers = self.json_headers(&token)?;
                let delivery = self
                    .http
                    .post(&format!("{url}/verify/phone"), &headers, &body)
                    .map_err(|e| Error::new(e.to_string()))?;
                if delivery.status != 200 && delivery.status != 201 {
                    return Err(Error::new(format!(
                        "cannot request SMS verification (HTTP {})",
                        delivery.status
                    )));
                }
            }
            let code = clean_code(&callback())?;
            let body = serde_json::to_vec(&serde_json::json!({
                "phoneNumber": {"id": phone_id},
                "mode": "sms",
                "securityCode": {"code": code}
            }))
            .map_err(|e| Error::new(e.to_string()))?;
            let headers = self.json_headers(&token)?;
            let verified = self
                .http
                .post(&format!("{url}/verify/phone/securitycode"), &headers, &body)
                .map_err(|e| Error::new(e.to_string()))?;
            let confirmed = !header(&verified.headers, "x-apple-pe-token").is_empty();
            if verified.status != 200 || !confirmed {
                return Err(Error::new(format!(
                    "the SMS code was not confirmed (HTTP {})",
                    verified.status
                )));
            }
            return Ok(None);
        }

        let mut already_sent = trusted_device_code_already_sent(complete, session);
        let Some(callback) = two_factor else {
            if trigger_push_when_missing_callback && !already_sent {
                self.trigger_trusted_device(complete, session, &token)?;
                already_sent = true;
            }
            return Ok(Some(WindowsTwoFactorChallenge {
                channel: TRUSTED_DEVICE.to_owned(),
                already_sent,
                adsid: py_str(session.get("adsid")),
                status: complete
                    .get("Status")
                    .cloned()
                    .unwrap_or_else(|| Value::Object(Map::new())),
                session: session.clone(),
                urls: self.urls.clone(),
                trusted_phones: Vec::new(),
            }));
        };
        self.trigger_trusted_device(complete, session, &token)?;
        let code = callback();
        self.submit_trusted_device_code(session, &code)?;
        Ok(None)
    }

    /// Execute GrandSlam SRP-6a authentication and return the decrypted PET result.
    #[allow(clippy::too_many_arguments)]
    pub fn login(
        &mut self,
        email: &str,
        password: &str,
        mut two_factor: Option<&mut dyn FnMut() -> String>,
        verification: Option<&VerificationOptions>,
        trigger_push_when_missing_callback: bool,
    ) -> Result<WindowsLoginOutcome> {
        if email.is_empty() || password.is_empty() {
            return Err(Error::new("account name and password are required"));
        }
        if self.urls.is_empty() {
            self.lookup()?;
        }
        let service = self
            .urls
            .get("gsService")
            .filter(|value| !value.is_empty())
            .cloned()
            .ok_or_else(|| Error::new("URL bag has no gsService entry"))?;

        for attempt in 0..2 {
            let srp = SrpClient::new(None)?;
            let mut init = plist::Dictionary::new();
            init.insert("A2k".to_owned(), plist::Value::Data(srp.public_bytes()));
            init.insert("o".to_owned(), plist::Value::String("init".to_owned()));
            init.insert(
                "ps".to_owned(),
                plist::Value::Array(vec![
                    plist::Value::String("s2k".to_owned()),
                    plist::Value::String("s2k_fo".to_owned()),
                ]),
            );
            init.insert("u".to_owned(), plist::Value::String(email.to_owned()));
            let initial = self.post(&service, init)?;
            let iterations = initial
                .get("i")
                .and_then(|value| {
                    if value.is_boolean() {
                        None
                    } else {
                        value.as_u64()
                    }
                })
                .filter(|value| *value > 0 && *value <= 1_000_000)
                .ok_or_else(|| Error::new("missing or invalid SRP iteration count"))?
                as u32;
            let salt = json_bytes(initial.get("s"))?;
            let server_public = json_bytes(initial.get("B"))?;
            let protocol = initial
                .get("sp")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| Error::new("missing SRP protocol name"))?
                .to_owned();
            let challenge = initial
                .get("c")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| Error::new("missing SRP challenge identifier"))?
                .to_owned();
            let (client_proof, server_proof, session_key) = srp.compute_proof(
                &server_public,
                &salt,
                iterations,
                email,
                password,
                &protocol,
            )?;
            let mut complete_req = plist::Dictionary::new();
            complete_req.insert("M1".to_owned(), plist::Value::Data(client_proof));
            complete_req.insert(
                "c".to_owned(),
                plist::Value::String(challenge),
            );
            complete_req.insert(
                "o".to_owned(),
                plist::Value::String("complete".to_owned()),
            );
            complete_req.insert("u".to_owned(), plist::Value::String(email.to_owned()));
            let complete = self.post(&service, complete_req)?;
            let server_proof_received = complete
                .get("M2")
                .map(|value| json_bytes(Some(value)))
                .transpose()?
                .unwrap_or_default();
            if server_proof_received != server_proof {
                return Err(Error::new("server proof is invalid"));
            }
            let spd = json_bytes(complete.get("spd"))?;
            let clear = decrypt_session_blob(&spd, &session_key)?;
            let session = parse_session(&clear)?;
            let state = two_factor_state(&complete, &session)?;
            if state == "authenticated" {
                return Ok(WindowsLoginOutcome::Authenticated(result_from_session(
                    &session,
                )?));
            }
            if attempt == 1 {
                return Err(Error::new(
                    "the account requested verification again after two-factor",
                ));
            }
            let callback = two_factor.take();
            let challenge = self.verify_two_factor(
                &complete,
                &session,
                state,
                callback,
                verification,
                trigger_push_when_missing_callback,
            )?;
            if let Some(challenge) = challenge {
                return Ok(WindowsLoginOutcome::Challenge(challenge));
            }
        }
        Err(Error::new("authentication did not complete"))
    }
}

fn rewrite_fast_bag(bag: &Value) -> Value {
    let mut updated = bag.clone();
    if let Some(object) = updated.as_object_mut() {
        if let Some(sap_url) = object.get("sign-sap-setup").and_then(Value::as_str) {
            if sap_url.ends_with("/v1/signSapSetup") {
                object.insert(
                    "sign-sap-setup".to_owned(),
                    Value::String(format!("{sap_url}/legacy")),
                );
            }
        }
        if let Some(auth_url) = object.get("authenticateAccount").and_then(Value::as_str) {
            if auth_url.ends_with("/auth/v1/native") {
                object.insert(
                    "authenticateAccount".to_owned(),
                    Value::String(format!("{auth_url}/fast")),
                );
            }
        }
    }
    updated
}

fn bag_string_map(bag: &Value) -> BTreeMap<String, String> {
    bag.as_object()
        .map(|object| {
            object
                .iter()
                .filter_map(|(key, value)| value.as_str().map(|text| (key.clone(), text.to_owned())))
                .collect()
        })
        .unwrap_or_default()
}

/// Open a desktop Windows SAP session (device_type=1, application/x-plist).
#[allow(clippy::too_many_arguments)]
pub fn open_windows_sap_session<H: HttpGet + HttpPost>(
    http: &H,
    bag: &Value,
    user_agent: &str,
    client_application: Option<&str>,
    extra_headers: Option<&BTreeMap<String, String>>,
    entropy: Option<&SapEntropy>,
) -> Result<SapSession> {
    let mut headers = BTreeMap::new();
    headers.insert("User-Agent".to_owned(), user_agent.to_owned());
    if let Some(client_application) = client_application.filter(|value| !value.is_empty()) {
        headers.insert(
            "X-Apple-Client-Application".to_owned(),
            client_application.to_owned(),
        );
    }
    if let Some(extra) = extra_headers {
        for (key, value) in extra {
            headers.insert(key.clone(), value.clone());
        }
    }
    let bag_map = bag_string_map(bag);
    let call = |method: &str, url: &str, body: &[u8], headers: &BTreeMap<String, String>| {
        let result = if method.eq_ignore_ascii_case("GET") {
            http.get(url, headers, None)
        } else {
            http.post(url, headers, body)
        };
        result
            .map(|response| (response.status, response.body))
            .map_err(|e| Error::new(e.to_string()))
    };
    open_sap_session(
        call,
        &bag_map,
        &headers,
        WINDOWS_SAP_DEVICE_TYPE,
        entropy,
        WINDOWS_SAP_PLATFORM,
    )
}

fn origin_of(url: &str) -> String {
    let Some(scheme_end) = url.find("://") else {
        return String::new();
    };
    let host_start = scheme_end + 3;
    let host_end = url[host_start..]
        .find('/')
        .map(|index| host_start + index)
        .unwrap_or(url.len());
    url[..host_end].to_owned()
}

/// Exchange a GrandSlam PET for a Windows StoreSession carrying dual ADI headers.
#[allow(clippy::too_many_arguments)]
pub fn login_windows_store_with_pet<'a, H: HttpGet + HttpPost>(
    http: &'a H,
    store_profile: &DeviceProfile,
    windows_profile: &DeviceProfile,
    email: &str,
    dsid: &str,
    pet: &str,
    sap: Option<Box<dyn StoreSigner>>,
    bag: Option<Value>,
    clock: Option<WindowsClock>,
    guid: Option<&str>,
    user_agent: &str,
    bag_url: &str,
    tz_offset: Option<&str>,
    fast_native: bool,
    client_application: Option<&str>,
    extra_payload: Option<&Map<String, Value>>,
    extra_headers: Option<&BTreeMap<String, String>>,
) -> Result<(StoreClient<&'a H>, StoreSession)> {
    if email.is_empty() || dsid.is_empty() || pet.is_empty() {
        return Err(Error::new(
            "Windows store PET login requires email, dsid, and pet",
        ));
    }
    validate_store_profile(store_profile)?;
    validate_windows_profile(windows_profile)?;
    let effective_guid = match guid {
        Some(guid) => guid.to_owned(),
        None if !windows_profile.guid.is_empty() => windows_profile.guid.clone(),
        None => store_profile.store_id()?,
    };
    let mut client =
        StoreClient::from_profile(http, store_profile.clone(), sap, None)?;
    client.guid = effective_guid.clone();
    client.user_agent = user_agent.to_owned();
    client.protocol = "windows".to_owned();
    client.bag_url = bag_url.to_owned();
    if let Some(clock) = clock.clone() {
        client.clock = Some(Box::new(move || clock()));
    }

    let resolved_bag = if let Some(bag) = bag {
        let resolved = if bag.get("urlBag").map(Value::is_object).unwrap_or(false) {
            bag["urlBag"].clone()
        } else {
            bag
        };
        client.set_bag(resolved.clone());
        client.set_storefront(storefront_from_bag(&resolved));
        resolved
    } else {
        let bag_headers = build_windows_store_headers(
            windows_profile,
            clock.as_ref(),
            false,
            tz_offset,
            None,
        )?;
        client.load_bag(Some(&bag_headers))?
    };
    let effective_bag = if fast_native {
        rewrite_fast_bag(&resolved_bag)
    } else {
        resolved_bag.clone()
    };
    let mut url = effective_bag
        .get("authenticateAccount")
        .and_then(Value::as_str)
        .filter(|url| url.starts_with("https://"))
        .map(str::to_owned)
        .ok_or_else(|| Error::new("Windows bag has no usable authenticateAccount URL"))?;
    if !client.has_sap() {
        let sap_session = open_windows_sap_session(
            http,
            &effective_bag,
            user_agent,
            if fast_native {
                client_application
            } else {
                None
            },
            None,
            None,
        )?;
        client.set_sap(Box::new(sap_session) as Box<dyn StoreSigner>);
    }

    let mut payload = Map::new();
    if fast_native {
        payload.insert("appleId".to_owned(), Value::String(email.to_owned()));
        payload.insert("createSession".to_owned(), Value::Bool(true));
        payload.insert("credentialSource".to_owned(), Value::from(5));
        payload.insert("deviceOffersCheck".to_owned(), Value::String("true".to_owned()));
        payload.insert("guid".to_owned(), Value::String(effective_guid.clone()));
        payload.insert("isSilentAuthentication".to_owned(), Value::Bool(false));
        payload.insert("password".to_owned(), Value::String(pet.to_owned()));
        payload.insert(
            "passwordSettings".to_owned(),
            serde_json::json!({"free": "always", "paid": "always"}),
        );
        payload.insert("rmp".to_owned(), Value::String("0".to_owned()));
    } else {
        payload.insert("attempt".to_owned(), Value::String("1".to_owned()));
        payload.insert("createSession".to_owned(), Value::String("true".to_owned()));
        payload.insert("credentialSource".to_owned(), Value::from(5));
        payload.insert("guid".to_owned(), Value::String(effective_guid.clone()));
        payload.insert("isSilentAuthentication".to_owned(), Value::Bool(false));
        payload.insert("password".to_owned(), Value::String(pet.to_owned()));
        payload.insert(
            "passwordSettings".to_owned(),
            serde_json::json!({"free": "always", "paid": "always"}),
        );
        payload.insert("rmp".to_owned(), Value::String("0".to_owned()));
        payload.insert("appleId".to_owned(), Value::String(email.to_owned()));
        payload.insert("why".to_owned(), Value::String("signIn".to_owned()));
    }
    if let Some(extra_payload) = extra_payload {
        for (key, value) in extra_payload {
            payload.insert(key.clone(), value.clone());
        }
    }
    let body = encode_plist_root(&Value::Object(payload))?;
    let mut jar = CookieJar::new();
    let mut redirects = 0usize;
    loop {
        let mut headers = client.base_headers()?;
        if fast_native {
            headers.remove("X-Apple-Store-Front");
            let now = clock_now(clock.as_ref());
            let full_anisette = windows_profile.anisette_headers(Some(now))?;
            for key in WINDOWS_FAST_ANISETTE_KEYS {
                if let Some(value) = full_anisette.get(key).filter(|value| !value.is_empty()) {
                    headers.insert(key.to_owned(), value.clone());
                }
            }
            if let Some(tz_offset) = tz_offset {
                headers.insert("X-Apple-Tz".to_owned(), tz_offset.to_owned());
            }
            if let Some(app) = client_application.filter(|value| !value.is_empty()) {
                headers.insert("X-Apple-Client-Application".to_owned(), app.to_owned());
            }
        } else {
            let overlay = build_windows_store_headers(
                windows_profile,
                clock.as_ref(),
                true,
                tz_offset,
                None,
            )?;
            for (key, value) in overlay {
                headers.insert(key, value);
            }
        }
        headers.insert("X-DSID".to_owned(), dsid.to_owned());
        headers.insert("Accept".to_owned(), "*/*".to_owned());
        if let Some(extra) = extra_headers {
            for (key, value) in extra {
                headers.insert(key.clone(), value.clone());
            }
        }
        let cookie_header = jar.header_for(&url, None);
        if !cookie_header.is_empty() {
            headers.insert("Cookie".to_owned(), cookie_header);
        }
        let signature = {
            let sap_guard = client
                .sap
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let signer = sap_guard
                .as_ref()
                .ok_or_else(|| Error::new("store login requires a SAP signer"))?;
            BASE64_STANDARD.encode(signer.sign(&body)?)
        };
        headers.insert("X-Apple-ActionSignature".to_owned(), signature);
        let response = http
            .post(&url, &headers, &body)
            .map_err(|e| Error::new(e.to_string()))?;
        jar.update_from_headers(&url, response.headers.clone());
        if response.status == 302 || response.status == 307 {
            let location = header(&response.headers, "location");
            redirects += 1;
            if location.is_empty() || redirects > 3 {
                return Err(Error::new(
                    "invalid Windows store authentication redirect",
                ));
            }
            url = if location.starts_with('/') {
                format!("{}{}", origin_of(&url), location)
            } else {
                location
            };
            continue;
        }
        if response.status != 200 {
            return Err(Error::new(format!(
                "Windows store authentication HTTP {}",
                response.status
            )));
        }
        let result = decode_store_body(&response.body)?;
        if !result.is_object() {
            return Err(Error::new(
                "Windows store authentication response is not a dictionary",
            ));
        }
        let status = result.get("status");
        let action = result.get("action").and_then(Value::as_object);
        let status_ok = status
            .map(|value| {
                !value.is_boolean()
                    && (value.as_i64() == Some(0) || value.as_u64() == Some(0))
            })
            .unwrap_or(false);
        let native_ok = truthy(result.get("m-allowed"))
            && action
                .and_then(|map| map.get("kind"))
                .and_then(Value::as_str)
                == Some("SetUserAndReset");
        let accepted = (status_ok || native_ok)
            && py_str(result.get("dsPersonId")) == dsid
            && truthy(result.get("passwordToken"));
        if accepted {
            let mut storefront = header(&response.headers, "x-set-apple-store-front");
            if storefront.is_empty() {
                storefront = header(&response.headers, "x-apple-store-front");
                if storefront.is_empty() {
                    storefront = client.storefront_value();
                }
            }
            let session = StoreSession {
                guid: effective_guid.clone(),
                user_agent: client.user_agent.clone(),
                machine_id: client.machine_id_header.clone(),
                storefront,
                cookies: Mutex::new(jar),
                account: result.clone(),
            };
            return Ok((client, session));
        }
        return Err(Error::new(format_store_rejection(&result)));
    }
}

/// Send an authenticated Windows Store/Play request with dual AMD + I-MD headers.
#[allow(clippy::too_many_arguments)]
pub fn request_windows_store<H: HttpGet + HttpPost>(
    store_client: &mut StoreClient<H>,
    session: &mut StoreSession,
    windows_profile: &DeviceProfile,
    url: &str,
    body: &[u8],
    method: &str,
    headers: Option<&BTreeMap<String, String>>,
    clock: Option<&WindowsClock>,
    sign: bool,
    tz_offset: Option<&str>,
    accept_language: Option<&str>,
) -> Result<HttpResponse> {
    let mut merged = build_windows_store_headers(
        windows_profile,
        clock,
        false,
        tz_offset,
        accept_language,
    )?;
    if let Some(headers) = headers {
        for (key, value) in headers {
            merged.insert(key.clone(), value.clone());
        }
    }
    store_client.request(session, url, body, method, Some(&merged), None, sign)
}

/// Provision (if needed) a Windows profile, run GrandSlam SRP, and establish a StoreSession.
#[allow(clippy::too_many_arguments)]
pub fn establish_windows_session<'a, H: HttpGet + HttpPost>(
    http: &'a H,
    store_profile: &DeviceProfile,
    email: &str,
    password: &str,
    windows_profile: Option<&DeviceProfile>,
    clock: Option<WindowsClock>,
    two_factor: Option<&mut dyn FnMut() -> String>,
    verification: Option<&VerificationOptions>,
    guid: Option<&str>,
    user_agent: &str,
    bag_url: &str,
    tz_offset: Option<&str>,
    trigger_push_when_missing_callback: bool,
    sap: Option<Box<dyn StoreSigner>>,
) -> Result<WindowsSessionBundle<&'a H>> {
    validate_store_profile(store_profile)?;
    let clock = clock.unwrap_or_else(system_clock);
    let now_ts = clock();
    let mut shared_urls = None;
    let windows_profile = match windows_profile {
        Some(profile) => {
            validate_windows_profile(profile)?;
            profile.clone()
        }
        None => {
            let urls = lookup_gsa_urls(http, None)?;
            let start = urls.get("midStartProvisioning").cloned();
            let finish = urls.get("midFinishProvisioning").cloned();
            let profile = provision_windows_device(
                http,
                None,
                None,
                None,
                None,
                "143441-1,29",
                Some(now_ts),
                start.as_deref(),
                finish.as_deref(),
                None,
                None,
            )?;
            shared_urls = Some(urls);
            profile
        }
    };
    let mut gsa_client =
        WindowsGrandSlamClient::new(http, &windows_profile, Some(clock.clone()), shared_urls)?;
    let gsa_result = match gsa_client.login(
        email,
        password,
        two_factor,
        verification,
        trigger_push_when_missing_callback,
    )? {
        WindowsLoginOutcome::Authenticated(result) => result,
        WindowsLoginOutcome::Challenge(challenge) => {
            return Err(Error::new(format!(
                "two-factor verification required ({})",
                challenge.channel
            )));
        }
    };
    let (store_client, store_session) = login_windows_store_with_pet(
        http,
        store_profile,
        &windows_profile,
        email,
        &gsa_result.dsid,
        &gsa_result.pet,
        sap,
        None,
        Some(clock),
        guid,
        user_agent,
        bag_url,
        tz_offset,
        true,
        Some(WINDOWS_CLIENT_APPLICATION),
        None,
        None,
    )?;
    Ok(WindowsSessionBundle {
        windows_profile,
        store_profile: store_profile.clone(),
        store_client,
        store_session,
        gsa: gsa_result,
    })
}
