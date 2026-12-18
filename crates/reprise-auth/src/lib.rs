//! ADI / GrandSlam device profile primitives.
//!
//! Rust port of hiro/auth (AGPL-3.0, reimplemented).

pub mod adi_arithmetic;
pub mod adi_core;
pub mod adi_device;
pub mod adi_mac;
pub mod adi_state;
pub mod adi_store;
pub mod adi_windows;
pub mod auth_types;
pub mod backend;
pub mod file_key;
pub mod guid;
pub mod identity;
pub mod live;
mod md5;
pub mod parameters;
pub mod profile;
pub mod provisioning;
pub mod provisioning_adjust;
pub mod provisioning_hardware;
pub mod provisioning_messages;
pub mod provisioning_session;
pub mod sap;
pub mod sap_certificate;
pub mod sap_core;
pub mod sap_driver;
pub mod sap_initial;
pub mod sap_session;
pub mod sap_signing;
pub mod state_file;
pub mod state_import;
pub mod store;
pub mod windows_session;
pub mod tables;

pub use adi_state::{StateBody, PROFILE_GRANDSLAM, PROFILE_STORE};
pub use reprise_crypto::Error;
pub use reprise_crypto::Result;
