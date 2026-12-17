//! ADI state body structure, validation, and seed decryption helpers.
//!
//! Rust port of hiro/auth/adi_state.py (AGPL-3.0, reimplemented).

use reprise_crypto::{Error, Result};

use crate::adi_core::aes_block_decrypt;
use crate::parameters::state as state_parameters;

pub const PROFILE_STORE: u64 = 0xFFFF_FFFF_FFFF_FFFF;
pub const PROFILE_GRANDSLAM: u64 = 0xFFFF_FFFF_FFFF_FFFE;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateBody {
    pub profile: u64,
    pub profile_data: Vec<u8>,
    pub secondary: Vec<u8>,
    pub encrypted_seed: Vec<u8>,
    pub extra_data: Vec<u8>,
    pub option: Option<i64>,
}

impl StateBody {
    /// Validate profile identifier and field byte lengths.
    pub fn validate(&self) -> Result<()> {
        if self.profile == PROFILE_STORE {
            if self.secondary.len() != 272 {
                return Err(Error::new(
                    "store profiles carry a 272-byte secondary block",
                ));
            }
        } else if self.profile == PROFILE_GRANDSLAM {
            if !matches!(self.secondary.len(), 208 | 384 | 400) {
                return Err(Error::new(
                    "grandslam profiles carry 208, 384 or 400 bytes",
                ));
            }
        } else {
            return Err(Error::new("unsupported ADI profile identifier"));
        }
        if self.profile_data.len() != 60 {
            return Err(Error::new("profile data must be 60 bytes"));
        }
        if self.encrypted_seed.len() != 32 {
            return Err(Error::new("encrypted seed must be 32 bytes"));
        }
        if self.extra_data.len() != 8 {
            return Err(Error::new("extra data must be 8 bytes"));
        }
        Ok(())
    }

    /// Decrypt and return the 32-byte OTP seed from `encrypted_seed`.
    pub fn seed(&self) -> Result<[u8; 32]> {
        let parameters = &state_parameters().seed_cipher;
        decode_state_seed(&self.encrypted_seed, &parameters.key, &parameters.iv)
    }

    /// Serialize the state body with hex-encoded binary fields.
    pub fn to_dict(&self) -> serde_json::Value {
        let mut map = serde_json::Map::new();
        map.insert("profile".into(), serde_json::Value::from(self.profile));
        map.insert(
            "profile_data".into(),
            serde_json::Value::from(hex_encode(&self.profile_data)),
        );
        map.insert(
            "secondary".into(),
            serde_json::Value::from(hex_encode(&self.secondary)),
        );
        map.insert(
            "encrypted_seed".into(),
            serde_json::Value::from(hex_encode(&self.encrypted_seed)),
        );
        map.insert(
            "extra_data".into(),
            serde_json::Value::from(hex_encode(&self.extra_data)),
        );
        map.insert(
            "option".into(),
            match self.option {
                Some(value) => serde_json::Value::from(value),
                None => serde_json::Value::Null,
            },
        );
        serde_json::Value::Object(map)
    }

    /// Deserialize and validate a `StateBody` from a JSON object value.
    pub fn from_dict(data: &serde_json::Value) -> Result<StateBody> {
        let map = data
            .as_object()
            .ok_or_else(|| Error::new("state body must be a JSON object"))?;
        let profile = map
            .get("profile")
            .and_then(|v| v.as_u64())
            .or_else(|| map.get("profile").and_then(|v| v.as_i64()).map(|v| v as u64))
            .ok_or_else(|| Error::new("state body profile must be an integer"))?;
        let field = |name: &str| -> Result<Vec<u8>> {
            let text = map
                .get(name)
                .and_then(|v| v.as_str())
                .ok_or_else(|| Error::new(format!("state body {name} must be a hex string")))?;
            decode_hex(text)
        };
        let body = StateBody {
            profile,
            profile_data: field("profile_data")?,
            secondary: field("secondary")?,
            encrypted_seed: field("encrypted_seed")?,
            extra_data: field("extra_data")?,
            option: map.get("option").and_then(|v| v.as_i64()),
        };
        body.validate()?;
        Ok(body)
    }
}

fn hex_encode(data: &[u8]) -> String {
    let mut text = String::with_capacity(data.len() * 2);
    for byte in data {
        use std::fmt::Write as _;
        let _ = write!(&mut text, "{byte:02x}");
    }
    text
}

fn decode_hex(text: &str) -> Result<Vec<u8>> {
    let bytes = text.as_bytes();
    if bytes.len() % 2 != 0 {
        return Err(Error::new("invalid hex string"));
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for chunk in bytes.chunks_exact(2) {
        let hi = (chunk[0] as char).to_digit(16);
        let lo = (chunk[1] as char).to_digit(16);
        match (hi, lo) {
            (Some(hi), Some(lo)) => out.push(((hi << 4) | lo) as u8),
            _ => return Err(Error::new("invalid hex string")),
        }
    }
    Ok(out)
}

/// Decrypt a 32-byte ADI state seed using AES-CBC under `key` and `iv`.
pub fn decode_state_seed(ciphertext: &[u8], key: &[u8], iv: &[u8]) -> Result<[u8; 32]> {
    if ciphertext.len() != 32 {
        return Err(Error::new("encrypted seed must be 32 bytes"));
    }
    if iv.len() != 16 {
        return Err(Error::new("IV must be 16 bytes"));
    }
    let mut previous: [u8; 16] = iv.try_into().unwrap();
    let mut out = [0u8; 32];
    for offset in (0..32).step_by(16) {
        let block = &ciphertext[offset..offset + 16];
        let plaintext = aes_block_decrypt(key, block)?;
        for index in 0..16 {
            out[offset + index] = plaintext[index] ^ previous[index];
        }
        previous.copy_from_slice(block);
    }
    Ok(out)
}
