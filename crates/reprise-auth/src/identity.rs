//! Deterministic Android/store device identity and GUID derivation helpers.
//!
//! Rust port of hiro/identity.py (AGPL-3.0, reimplemented).

use reprise_crypto::{Error, Result};
use sha1::{Digest, Sha1};

use crate::guid::build_guid;

pub const ZERO_SEGMENT: &str = "00000000000000";

pub const FNV1A64_OFFSET_BASIS: u64 = 1469598103934665603;
pub const FNV1A64_PRIME: u64 = 1099511628211;
pub const MASK64: u64 = 0xFFFF_FFFF_FFFF_FFFF;
pub const SEGMENT_LEN: usize = 14;
pub const F1_LEN: usize = 36;
pub const GUID_LEN: usize = 111;
pub const DEVICE_INFO_PREFIX: &str = "amp/5.0.2/Android/10/Pixel 8/7663314/en-US/en-US";
pub const STORE_GUID_LEN: usize = 12;
pub const DEVICE_ID_LEN: usize = 36;
pub const ANDROID_UA_SALT: &str = "hiro:ua-model:v1:";

pub const ANDROID_DEVICE_MODELS: [(&str, &str, &str, &str); 10] = [
    ("Pixel 7", "13", "TQ3A.230805.001", "66"),
    ("Pixel 8", "14", "UQ1A.240205.004", "66"),
    ("Pixel 8 Pro", "14", "UQ1A.240205.004", "66"),
    ("SM-S918B", "14", "UP1A.231005.007", "66"),
    ("SM-G991B", "13", "TP1A.220624.014", "66"),
    ("22081212C", "13", "TP1A.220624.014", "66"),
    ("V2134A", "13", "TP1A.220624.014", "66"),
    ("SM-A536B", "14", "UP1A.231005.007", "66"),
    ("moto g84 5G", "14", "U1SMS34.102-13-6", "66"),
    ("CPH2451", "13", "TP1A.220905.001", "66"),
];

fn sha1_hex(text: &str) -> String {
    let digest = Sha1::digest(text.as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Derive a deterministic 16-character lowercase hex `android_id` from `username`.
pub fn android_id_from_username(username: &str) -> Result<String> {
    if username.is_empty() {
        return Err(Error::new("username must not be empty"));
    }
    let mut hash = FNV1A64_OFFSET_BASIS;
    for byte in username.as_bytes() {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(FNV1A64_PRIME) & MASK64;
    }
    Ok(format!("{hash:016x}"))
}

/// Derive a deterministic per-device 14-character lowercase hex `f2` segment.
pub fn f2_from_android_id(android_id: &str) -> Result<String> {
    if android_id.is_empty() {
        return Err(Error::new("android_id must not be empty"));
    }
    let digest = sha1_hex(&format!("hiro:guid-f2:v1:{android_id}"));
    Ok(digest[..SEGMENT_LEN].to_owned())
}

/// Derive the 14-character `f4` GUID segment from `android_id`.
pub fn f4_from_android_id(android_id: &str) -> String {
    let digest = sha1_hex(android_id);
    digest[digest.len() - SEGMENT_LEN..].to_owned()
}

/// Build the 36-character `f1` GUID segment from `android_id` and `f2`.
pub fn f1_from_android_id(android_id: &str, f2: &str) -> Result<String> {
    let guid = build_guid(android_id, f2, "")?;
    Ok(guid.split('.').next().unwrap_or("").to_owned())
}

/// Format the device-info string combining `prefix` and `android_id`.
pub fn device_info(android_id: &str, prefix: &str) -> String {
    format!("{prefix}/{android_id}")
}

/// Derive a deterministic 36-character UUID-formatted device ID from `android_id`.
pub fn device_id_from_android_id(android_id: &str) -> String {
    let digest = sha1_hex(&format!("hiro:device-id:v1:{android_id}"));
    let d = &digest[..32];
    format!(
        "{}-{}-{}-{}-{}",
        &d[0..8],
        &d[8..12],
        &d[12..16],
        &d[16..20],
        &d[20..32]
    )
}

/// Derive the 12-character uppercase hex store GUID for `android_id`.
pub fn store_guid_from_android_id(android_id: &str) -> String {
    let digest = sha1_hex(&format!("hiro:store-guid:v1:{android_id}"));
    digest[..STORE_GUID_LEN].to_uppercase()
}

/// Derive the 20-byte SHA-1 hardware hash for `android_id`.
pub fn hardware_hash_from_android_id(android_id: &str) -> Result<[u8; 20]> {
    if android_id.is_empty() {
        return Err(Error::new("android_id must not be empty"));
    }
    let digest = Sha1::digest(format!("hiro:hardware:v1:{android_id}").as_bytes());
    Ok(digest.into())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceIdentity {
    pub android_id: String,
    pub guid: String,
    pub device_id: String,
    pub origin: String,
}

impl DeviceIdentity {
    pub fn f1(&self) -> &str {
        self.guid.split('.').next().unwrap_or("")
    }

    pub fn f4(&self) -> &str {
        self.guid.split('.').nth(3).unwrap_or("")
    }

    pub fn device_info(&self) -> String {
        device_info(&self.android_id, DEVICE_INFO_PREFIX)
    }

    pub fn hardware_hash(&self) -> Result<[u8; 20]> {
        hardware_hash_from_android_id(&self.android_id)
    }

    pub fn to_dict(&self) -> serde_json::Value {
        serde_json::json!({
            "android_id": self.android_id,
            "device_id": self.device_id,
            "guid": self.guid,
            "origin": self.origin,
            "device_info": self.device_info(),
        })
    }
}

/// Validate `android_id` and `f2` and construct a full `DeviceIdentity`.
pub fn build_identity(android_id: &str, f2: &str, origin: &str) -> Result<DeviceIdentity> {
    let android_id = android_id.trim();
    if android_id.len() != 16
        || !android_id
            .bytes()
            .all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(Error::new(
            "android_id must be 16 lowercase hex characters",
        ));
    }
    if f2.len() != SEGMENT_LEN || f2.contains('.') {
        return Err(Error::new("f2 must be 14 characters without a dot"));
    }
    let f1 = f1_from_android_id(android_id, f2)?;
    if f1.len() != F1_LEN {
        return Err(Error::new("GUID segment 1 has unexpected length"));
    }
    let device_id = device_id_from_android_id(android_id);
    let guid = format!(
        "{}.{}.{}.{}.{}.{}",
        f1,
        f2,
        ZERO_SEGMENT,
        f4_from_android_id(android_id),
        ZERO_SEGMENT,
        ZERO_SEGMENT
    );
    if guid.len() != GUID_LEN {
        return Err(Error::new("GUID must be 111 characters"));
    }
    Ok(DeviceIdentity {
        android_id: android_id.to_owned(),
        guid,
        device_id,
        origin: origin.to_owned(),
    })
}

/// Derive a complete `DeviceIdentity` from an account `username`.
pub fn identity_from_username(username: &str, f2: Option<&str>) -> Result<DeviceIdentity> {
    let android_id = android_id_from_username(username)?;
    let resolved_f2 = match f2 {
        Some(value) => value.to_owned(),
        None => f2_from_android_id(&android_id)?,
    };
    build_identity(&android_id, &resolved_f2, "username")
}

/// Rewrite legacy persisted Android Music UAs carrying dt!=66 back to dt:66.
pub fn normalize_android_user_agent(user_agent: &str) -> String {
    if user_agent.is_empty() {
        return user_agent.to_owned();
    }
    let trimmed = user_agent.trim();
    if trimmed.is_empty() {
        return user_agent.to_owned();
    }
    let Some(rest) = trimmed.strip_prefix("Music/") else {
        return user_agent.to_owned();
    };
    let Some(ws_pos) = rest.find(char::is_whitespace) else {
        return user_agent.to_owned();
    };
    if !rest[..ws_pos].chars().all(|c| !c.is_whitespace()) {
        return user_agent.to_owned();
    }
    let after_ws = rest[ws_pos..].trim_start();
    if !after_ws.starts_with("Android/") {
        return user_agent.to_owned();
    }
    if !trimmed.ends_with(')') {
        return user_agent.to_owned();
    }
    let Some(dt_pos) = trimmed.rfind("(dt:") else {
        return user_agent.to_owned();
    };
    let dt_tail = &trimmed[dt_pos + 4..trimmed.len() - 1];
    if dt_tail.is_empty() || !dt_tail.bytes().all(|b| b.is_ascii_digit()) {
        return user_agent.to_owned();
    }
    if dt_tail == "66" {
        return user_agent.to_owned();
    }
    format!("{}(dt:66)", &trimmed[..dt_pos])
}

/// Return the `(model, os_version, build, dt)` chosen deterministically for `android_id`.
pub fn android_device_model(android_id: &str) -> (&'static str, &'static str, &'static str, &'static str) {
    let digest = sha1_hex(&format!("{ANDROID_UA_SALT}{android_id}"));
    let mut modulo = 0u32;
    for byte in digest.bytes() {
        let digit = (byte as char).to_digit(16).unwrap_or(0);
        modulo = (modulo * 16 + digit) % ANDROID_DEVICE_MODELS.len() as u32;
    }
    ANDROID_DEVICE_MODELS[modulo as usize]
}

/// Build the per-device AMS store User-Agent for `android_id`.
pub fn android_user_agent(android_id: &str) -> String {
    let (model, os_version, build, dt) = android_device_model(android_id);
    format!(
        "Music/6.0 Android/{os_version} model/{model} build/{build} (dt:{dt})"
    )
}

/// Build the per-device AuthKit `X-MMe-Client-Info` string for `android_id`.
pub fn android_client_info(android_id: &str) -> String {
    let (model, os_version, build, _dt) = android_device_model(android_id);
    format!(
        "<{model}> <Android;{os_version};{build}> <com.apple.AuthKit/1 (com.apple.android.music/6.0)>"
    )
}
