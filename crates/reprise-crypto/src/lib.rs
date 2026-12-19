//! Rust port of the kotone SPC/CKC format layer (MIT).
//!
//! Pure computation: no network, no native dependencies.

pub mod aescrypto;
pub mod alac_repair;
pub mod classic;
pub mod classic_keybag;
pub mod classic_seed;
pub mod classic_seed_expand;
pub mod classic_sids;
mod classic_tables;
pub mod ckc;
pub mod chinese;
pub mod container;
pub mod defrag;
pub mod device_auth;
pub mod error;
pub mod fields;
pub mod generator;
pub mod kbsync;
pub mod m3u8;
pub mod media;
pub mod md5;
pub mod movieid;
pub mod mp4;
pub mod mp4stream;
pub mod mux;
pub mod options;
pub mod pipeline;
pub mod pyrandom;
pub mod qmc;
pub mod sbsync;
pub mod session_key;
pub mod tllv;

pub use error::{Error, Result};
