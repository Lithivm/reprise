//! Import device state directories written by the reference implementation.
//!
//! Rust port of hiro/auth/state_import.py (AGPL-3.0, reimplemented).

use std::path::Path;

use reprise_crypto::{Error, Result};

use crate::adi_state::StateBody;
use crate::file_key::derive_file_key_digest;
use crate::identity::store_guid_from_android_id;
use crate::profile::DeviceProfile;
use crate::state_file::{
    decode_bound_state_file, parse_state_body, parse_state_file, state_file_profile_hash,
};
use crate::adi_state::PROFILE_STORE;

pub const STORE_PROFILE: u64 = PROFILE_STORE;
pub const IDENTITY_NAME: &str = "identity.json";
pub const STATE_NAME: &str = "adi.pb";
pub const SUPPORTED_VERSIONS: [i64; 3] = [1, 3, 4];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreIdentity {
    pub version: i64,
    pub guid: String,
    pub device_id: String,
    pub hardware_hash: Vec<u8>,
    pub platform: String,
    pub local_user_hash: String,
    pub routing_info: String,
}

/// Derive the 12-hex-character store GUID when a document omits one.
pub fn derive_guid(seed: &str) -> String {
    store_guid_from_android_id(seed)
}

fn decode_hex(text: &str) -> Result<Vec<u8>> {
    if text.len() % 2 != 0 {
        return Err(Error::new("invalid hex string"));
    }
    (0..text.len() / 2)
        .map(|i| u8::from_str_radix(&text[i * 2..i * 2 + 2], 16))
        .collect::<std::result::Result<Vec<u8>, _>>()
        .map_err(|_| Error::new("invalid hex string"))
}

/// Parse the `identity.json` document of the reference store client.
pub fn parse_store_identity(document: &serde_json::Value) -> Result<StoreIdentity> {
    let map = document
        .as_object()
        .ok_or_else(|| Error::new("store identity must be a JSON object"))?;
    let version = map
        .get("version")
        .and_then(|v| v.as_i64())
        .ok_or_else(|| Error::new("unsupported store identity version"))?;
    if !SUPPORTED_VERSIONS.contains(&version) {
        return Err(Error::new("unsupported store identity version"));
    }
    let device_id = map
        .get("device_id")
        .and_then(|v| v.as_str())
        .filter(|s| s.len() == 36)
        .ok_or_else(|| Error::new("store identity device_id must be a UUID string"))?;
    let raw = map
        .get("hardware_hash")
        .and_then(|v| v.as_str())
        .ok_or_else(|| Error::new("store identity lacks hardware_hash"))?;
    let hardware = decode_hex(raw).map_err(|_| Error::new("store identity lacks hardware_hash"))?;
    if hardware.len() != 20 {
        return Err(Error::new("store identity hardware_hash must be 20 bytes"));
    }
    let guid = match map.get("guid") {
        None | Some(serde_json::Value::Null) => derive_guid(device_id),
        Some(serde_json::Value::String(guid)) if guid.len() == 12 => {
            decode_hex(guid)
                .map_err(|_| Error::new("store identity guid must be 12 hex characters"))?;
            guid.clone()
        }
        Some(_) => return Err(Error::new("store identity guid must be 12 hex characters")),
    };
    let string_field = |key: &str| -> String {
        map.get(key)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_owned()
    };
    Ok(StoreIdentity {
        version,
        guid: guid.to_uppercase(),
        device_id: device_id.to_owned(),
        hardware_hash: hardware,
        platform: string_field("platform"),
        local_user_hash: string_field("local_user_hash"),
        routing_info: string_field("routing_info"),
    })
}

/// Read `identity.json` and the bound state file beside it.
pub fn load_state_directory(
    directory: &Path,
    name: &str,
    require_store: bool,
) -> Result<(StoreIdentity, StateBody)> {
    let identity_bytes = std::fs::read(directory.join(IDENTITY_NAME))
        .map_err(|e| Error::new(format!("failed to read identity.json: {e}")))?;
    let identity_doc: serde_json::Value = serde_json::from_slice(&identity_bytes)
        .map_err(|e| Error::new(format!("invalid identity.json: {e}")))?;
    let identity = parse_store_identity(&identity_doc)?;
    let data = std::fs::read(directory.join(name))
        .map_err(|e| Error::new(format!("failed to read {name}: {e}")))?;
    let envelope = parse_state_file(&data)?;
    let digest = derive_file_key_digest(
        &identity.hardware_hash,
        &envelope.prefix,
        state_file_profile_hash(name)?,
    )?;
    let body = decode_bound_state_file(&digest, &data)?;
    let state = parse_state_body(&body)?;
    state.validate()?;
    if require_store && state.profile != STORE_PROFILE {
        return Err(Error::new("state file is not a store profile"));
    }
    Ok((identity, state))
}

/// Construct a `DeviceProfile` combining `identity`, `state`, and `storefront`.
pub fn profile_from(identity: &StoreIdentity, state: StateBody, storefront: &str) -> DeviceProfile {
    let platform_name = if !identity.platform.is_empty() {
        identity.platform.clone()
    } else if state.profile == STORE_PROFILE {
        "store".to_owned()
    } else {
        "grandslam".to_owned()
    };
    let mut profile = DeviceProfile::new("", identity.guid.clone(), state);
    profile.storefront = storefront.to_owned();
    profile.store_guid = identity.guid.clone();
    profile.device_id = identity.device_id.clone();
    profile.local_user_hash = identity.local_user_hash.clone();
    profile.routing_info = identity.routing_info.clone();
    profile.platform_name = platform_name;
    profile
}
