//! Android GrandSlam (384-byte) opaque state decoding and device key extraction.
//!
//! Rust port of hiro/auth/adi_device.py (AGPL-3.0, reimplemented).

use reprise_crypto::{Error, Result};

use crate::adi_core::aes_block_decrypt;
use crate::backend::recover_aes128_key;
use crate::tables::{
    ADI_DATA_ANDROID_PROFILE_DATA_HPP_KEY_MAP, ADI_DATA_ANDROID_PROFILE_DATA_HPP_KEY_OFFSETS,
    ADI_DATA_ANDROID_PROFILE_DATA_HPP_KEY_SOURCES,
    ADI_DATA_ANDROID_PROFILE_DATA_HPP_MIXING_POSITIONS,
    ADI_DATA_ANDROID_PROFILE_DATA_HPP_SECONDARY_CIPHER,
};

pub const ANDROID_SECONDARY: [u8; 80] = ADI_DATA_ANDROID_PROFILE_DATA_HPP_SECONDARY_CIPHER;
pub const ANDROID_MIXING_POSITIONS: [u32; 368] =
    ADI_DATA_ANDROID_PROFILE_DATA_HPP_MIXING_POSITIONS;
pub const ANDROID_KEY_MAP: [u8; 8] = ADI_DATA_ANDROID_PROFILE_DATA_HPP_KEY_MAP;
pub const ANDROID_KEY_SOURCES: [u32; 48] = ADI_DATA_ANDROID_PROFILE_DATA_HPP_KEY_SOURCES;
pub const ANDROID_KEY_OFFSETS: [u8; 16] = ADI_DATA_ANDROID_PROFILE_DATA_HPP_KEY_OFFSETS;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecondaryCipherParameters {
    pub key: [u8; 16],
    pub iv: [u8; 16],
    pub whitening: [u8; 16],
    pub output_maps: [[u8; 8]; 4],
}

impl SecondaryCipherParameters {
    /// Apply the output byte map selected by `index % 4` to `value`.
    pub fn apply(&self, index: usize, value: u8) -> u8 {
        let columns = &self.output_maps[index % 4];
        linear(columns, value)
    }
}

pub(crate) fn parse_secondary_block(
    data: &[u8],
    label: &str,
) -> Result<SecondaryCipherParameters> {
    if data.len() != 80 {
        return Err(Error::new(format!(
            "expected the 80-byte {label} secondary cipher block"
        )));
    }
    let output_maps = [
        data[48..56].try_into().unwrap(),
        data[56..64].try_into().unwrap(),
        data[64..72].try_into().unwrap(),
        data[72..80].try_into().unwrap(),
    ];
    Ok(SecondaryCipherParameters {
        key: data[0..16].try_into().unwrap(),
        iv: data[16..32].try_into().unwrap(),
        whitening: data[32..48].try_into().unwrap(),
        output_maps,
    })
}

/// Parse the built-in 80-byte Android secondary cipher parameter block.
pub fn android_secondary_parameters() -> SecondaryCipherParameters {
    parse_secondary_block(&ANDROID_SECONDARY, "android").unwrap()
}

/// Parse a custom 80-byte Android secondary cipher parameter block.
pub fn parse_android_secondary_parameters(data: &[u8]) -> Result<SecondaryCipherParameters> {
    parse_secondary_block(data, "android")
}

/// Decrypt a GrandSlam secondary state block using `parameters`.
pub fn decode_gsa_secondary(
    ciphertext: &[u8],
    parameters: &SecondaryCipherParameters,
) -> Result<Vec<u8>> {
    if ciphertext.is_empty() || ciphertext.len() % 16 != 0 {
        return Err(Error::new("secondary cipher input must be complete AES blocks"));
    }
    let mut previous = parameters.iv;
    let mut out = vec![0u8; ciphertext.len()];
    for offset in (0..ciphertext.len()).step_by(16) {
        let block = &ciphertext[offset..offset + 16];
        let plaintext = aes_block_decrypt(&parameters.key, block)?;
        for index in 0..16 {
            let value = plaintext[index] ^ previous[index] ^ parameters.whitening[index];
            out[offset + index] = parameters.apply(index, value);
        }
        previous.copy_from_slice(block);
    }
    Ok(out)
}

/// Apply an 8-column GF(2) linear map to `value`.
pub fn linear(columns: &[u8], value: u8) -> u8 {
    let mut result = 0u8;
    for bit in 0..8 {
        if value & (1 << bit) != 0 {
            result ^= columns[bit];
        }
    }
    result
}

/// Unmix the 384-byte decoded Android secondary state before key recovery.
pub fn mix_android_key_state(state: &[u8]) -> Result<Vec<u8>> {
    if state.len() != 384 {
        return Err(Error::new("expected a 384-byte android opaque state"));
    }
    let mut value: Vec<u8> = state.iter().map(|b| b ^ 0x46).collect();
    let mut feedback = ((value[378] as u32 + value[286] as u32 + value[106] as u32 + value[93] as u32)
        & 0xFF) as u8;
    value[74] = value[74].wrapping_sub(feedback);
    for &destination in ANDROID_MIXING_POSITIONS.iter() {
        let destination = destination as usize;
        let mut current = value[destination];
        match feedback & 3 {
            0 => current = current.wrapping_add(feedback),
            1 => current = current.wrapping_sub(feedback),
            2 => current ^= feedback,
            _ => {}
        }
        value[destination] = current;
        feedback = (feedback ^ current).wrapping_add(0x1B);
    }
    for byte in &mut value {
        *byte ^= 0x46;
    }
    Ok(value)
}

/// Extract the 16-byte AES-128 final round key from a mixed 384-byte Android state.
pub fn decode_android_final_round_key(mixed_state: &[u8]) -> Result<[u8; 16]> {
    if mixed_state.len() != 384 {
        return Err(Error::new("expected a 384-byte mixed state"));
    }
    let mut key = ANDROID_KEY_OFFSETS;
    let stride = ANDROID_KEY_SOURCES.len() / 16;
    for index in 0..16 {
        let sources = &ANDROID_KEY_SOURCES[stride * index..stride * index + 3];
        key[index] ^= mixed_state[sources[0] as usize]
            ^ linear(
                &ANDROID_KEY_MAP,
                mixed_state[sources[1] as usize] ^ mixed_state[sources[2] as usize],
            );
    }
    Ok(key)
}

/// Recover the 16-byte AES-128 OTP device key from a 384-byte Android state.
pub fn decode_android_device_key(opaque_state: &[u8]) -> Result<[u8; 16]> {
    if opaque_state.len() != 384 {
        return Err(Error::new("expected a 384-byte android opaque state"));
    }
    let decoded = decode_gsa_secondary(opaque_state, &android_secondary_parameters())?;
    let mixed = mix_android_key_state(&decoded)?;
    recover_aes128_key(&decode_android_final_round_key(&mixed)?)
}
