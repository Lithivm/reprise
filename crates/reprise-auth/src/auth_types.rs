//! Shared data structures for authentication and sessions.
//!
//! Rust port of hiro/auth_types.py (AGPL-3.0, reimplemented).

use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceState {
    pub state_dir: PathBuf,
    pub guid: String,
    pub device_id: String,
    pub hardware_hash: String,
    pub profile_kind: String,
}

impl DeviceState {
    pub fn to_dict(&self) -> serde_json::Value {
        serde_json::json!({
            "state_dir": self.state_dir.to_string_lossy(),
            "guid": self.guid,
            "device_id": self.device_id,
            "hardware_hash": self.hardware_hash,
            "profile_kind": self.profile_kind,
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StoreSessionInfo {
    pub dsid: String,
    pub password_token: String,
    pub storefront: String,
    pub cookies: BTreeMap<String, String>,
    pub user_agent: String,
    pub raw: serde_json::Value,
}

impl StoreSessionInfo {
    pub fn to_dict(&self) -> serde_json::Value {
        serde_json::json!({
            "dsid": self.dsid,
            "passwordToken": self.password_token,
            "storefront": self.storefront,
            "cookies": self.cookies,
            "userAgent": self.user_agent,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionProfile {
    pub guid: String,
    pub machine_id: String,
    pub storefront: String,
    pub user_agent: String,
}

impl SessionProfile {
    pub fn new(guid: impl Into<String>, machine_id: impl Into<String>) -> Self {
        Self {
            guid: guid.into(),
            machine_id: machine_id.into(),
            storefront: String::new(),
            user_agent: String::new(),
        }
    }

    pub fn store_id(&self) -> String {
        self.guid.to_uppercase()
    }

    pub fn machine_id_header(&self) -> &str {
        &self.machine_id
    }

    pub fn otp_header(&self, _now: Option<f64>) -> String {
        String::new()
    }

    pub fn client_environment(&self) -> (&str, &str, &str) {
        (&self.user_agent, "", "")
    }
}
