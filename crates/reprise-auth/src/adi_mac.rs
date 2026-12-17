//! macOS (400-byte GrandSlam) device key and OTP derivation.
//!
//! Rust port of hiro/auth/adi_mac.py (AGPL-3.0, reimplemented).

use reprise_crypto::{Error, Result};

use crate::adi_core::{
    compute_otp_mac, expand_arithmetic_digest, store_counter_message, MASK32,
};
use crate::adi_device::{decode_gsa_secondary, linear, parse_secondary_block,
    SecondaryCipherParameters};
use crate::backend::recover_aes128_key;
use crate::tables::{
    ADI_DATA_MAC_HASH_DATA_HPP_INITIAL_STATE, ADI_DATA_MAC_HASH_DATA_HPP_ROUND_CONSTANTS,
    ADI_DATA_MAC_PROFILE_DATA_HPP_KEY_MAP, ADI_DATA_MAC_PROFILE_DATA_HPP_KEY_OFFSETS,
    ADI_DATA_MAC_PROFILE_DATA_HPP_KEY_SOURCES, ADI_DATA_MAC_PROFILE_DATA_HPP_MIXING_POSITIONS,
    ADI_DATA_MAC_PROFILE_DATA_HPP_SECONDARY_CIPHER,
};

pub const MAC_SECONDARY: [u8; 80] = ADI_DATA_MAC_PROFILE_DATA_HPP_SECONDARY_CIPHER;
pub const MAC_MIXING_POSITIONS: [u32; 384] = ADI_DATA_MAC_PROFILE_DATA_HPP_MIXING_POSITIONS;
pub const MAC_KEY_MAP: [u8; 8] = ADI_DATA_MAC_PROFILE_DATA_HPP_KEY_MAP;
pub const MAC_KEY_SOURCES: [u32; 64] = ADI_DATA_MAC_PROFILE_DATA_HPP_KEY_SOURCES;
pub const MAC_KEY_OFFSETS: [u8; 16] = ADI_DATA_MAC_PROFILE_DATA_HPP_KEY_OFFSETS;
pub const MAC_INITIAL_STATE: [u32; 8] = ADI_DATA_MAC_HASH_DATA_HPP_INITIAL_STATE;

/// Parse the built-in 80-byte macOS secondary cipher parameter block.
pub fn mac_secondary_parameters() -> SecondaryCipherParameters {
    parse_secondary_block(&MAC_SECONDARY, "mac").unwrap()
}

/// Parse a custom 80-byte macOS secondary cipher parameter block.
pub fn parse_mac_secondary_parameters(data: &[u8]) -> Result<SecondaryCipherParameters> {
    parse_secondary_block(data, "mac")
}

/// Unmix the 400-byte decoded macOS secondary state before key recovery.
pub fn mix_mac_key_state(state: &[u8]) -> Result<Vec<u8>> {
    if state.len() != 400 {
        return Err(Error::new("expected a 400-byte mac opaque state"));
    }
    let mut value: Vec<u8> = state.iter().map(|b| b ^ 0x4D).collect();
    let mut feedback = ((value[14] as u32 + value[292] as u32 + value[290] as u32 + value[319] as u32)
        & 0xFF) as u8;
    value[108] = value[108].wrapping_sub(feedback);
    for &destination in MAC_MIXING_POSITIONS.iter() {
        let destination = destination as usize;
        let mut current = value[destination];
        match feedback & 7 {
            0 => current = current.wrapping_sub(feedback),
            1 => current = current.wrapping_add(feedback),
            2 | 3 => current ^= feedback,
            _ => {}
        }
        value[destination] = current;
        feedback = (feedback ^ current).wrapping_add(0x12);
    }
    for byte in &mut value {
        *byte ^= 0x4D;
    }
    Ok(value)
}

/// Extract the 16-byte AES-128 final round key from a mixed 400-byte macOS state.
pub fn decode_mac_final_round_key(mixed_state: &[u8]) -> Result<[u8; 16]> {
    if mixed_state.len() != 400 {
        return Err(Error::new("expected a 400-byte mac state"));
    }
    let mut key = MAC_KEY_OFFSETS;
    for index in 0..16 {
        let base = index * 4;
        let sources = &MAC_KEY_SOURCES[base..base + 4];
        let encoded = mixed_state[sources[1] as usize]
            ^ mixed_state[sources[2] as usize]
            ^ mixed_state[sources[3] as usize];
        key[index] ^= mixed_state[sources[0] as usize] ^ linear(&MAC_KEY_MAP, encoded);
    }
    Ok(key)
}

/// Recover the 16-byte AES-128 OTP device key from a 400-byte macOS state.
pub fn decode_mac_device_key(opaque_state: &[u8]) -> Result<[u8; 16]> {
    if opaque_state.len() != 400 {
        return Err(Error::new("expected a 400-byte mac opaque state"));
    }
    let decoded = decode_gsa_secondary(opaque_state, &mac_secondary_parameters())?;
    let mixed = mix_mac_key_state(&decoded)?;
    recover_aes128_key(&decode_mac_final_round_key(&mixed)?)
}

fn rotate_right(value: u32, count: u32) -> u32 {
    value.rotate_right(count)
}

fn mac_hash_round(state: &[u32; 8], message: u32, constant: u32) -> [u32; 8] {
    let [a, b, c, d, e, f, g, h] = *state;
    let sigma_e = rotate_right(e, 6)
        .wrapping_sub(rotate_right(e, 11))
        .wrapping_add(rotate_right(e, 25))
        & MASK32;
    let first = (sigma_e ^ h)
        .wrapping_add(g.wrapping_mul(2))
        .wrapping_sub(e)
        .wrapping_sub(f ^ e)
        .wrapping_add(constant)
        .wrapping_sub(message)
        & MASK32;
    let mixed_abc = (a ^ b)
        .wrapping_sub(a ^ c)
        .wrapping_add(c)
        .wrapping_sub(b)
        & MASK32;
    let second =
        rotate_right(a, 2) ^ rotate_right(a, 13) ^ rotate_right(a, 22) ^ mixed_abc;
    [
        first.wrapping_add(second) & MASK32,
        a,
        b,
        c,
        d.wrapping_add(first) & MASK32,
        e,
        f,
        g,
    ]
}

fn mac_hash_schedule_word(oldest: u32, fifteen: u32, seven: u32, two: u32) -> u32 {
    let first = (rotate_right(fifteen, 7) ^ rotate_right(fifteen, 18))
        .wrapping_sub(fifteen >> 3)
        & MASK32;
    let second = (rotate_right(two, 17) ^ rotate_right(two, 19) ^ (two >> 10)) & MASK32;
    oldest.wrapping_add(first ^ seven ^ second) & MASK32
}

fn mac_hash_compress(initial: &[u32; 8], block: &[u8]) -> Result<[u32; 8]> {
    if block.len() != 64 {
        return Err(Error::new("mac_hash compression groups must be 64 bytes"));
    }
    let mut words = [0u32; 64];
    for index in 0..16 {
        words[index] = u32::from_be_bytes(block[index * 4..index * 4 + 4].try_into().unwrap());
    }
    for index in 16..64 {
        words[index] = mac_hash_schedule_word(
            words[index - 16],
            words[index - 15],
            words[index - 7],
            words[index - 2],
        );
    }
    let init = *initial;
    let mut state = init;
    for index in 0..64 {
        state = mac_hash_round(
            &state,
            words[index],
            ADI_DATA_MAC_HASH_DATA_HPP_ROUND_CONSTANTS[index],
        );
    }
    Ok([
        state[0].wrapping_sub(init[0]) & MASK32,
        state[1] ^ init[1],
        state[2].wrapping_sub(init[2]) & MASK32,
        state[3] ^ init[3],
        state[4].wrapping_add(init[4]) & MASK32,
        state[5] ^ init[5],
        state[6].wrapping_sub(init[6]) & MASK32,
        state[7].wrapping_sub(init[7]) & MASK32,
    ])
}

/// Compute the 32-byte macOS profile custom digest of `message`.
pub fn mac_hash(message: &[u8]) -> [u8; 32] {
    let mut state = MAC_INITIAL_STATE;
    let complete = message.len() - message.len() % 64;
    for offset in (0..complete).step_by(64) {
        state = mac_hash_compress(&state, &message[offset..offset + 64]).unwrap();
    }
    let remaining = message.len() - complete;
    let mut tail = [0u8; 128];
    tail[..remaining].copy_from_slice(&message[complete..]);
    tail[remaining] = 0x80;
    let padded = if remaining < 56 { 64 } else { 128 };
    let bit_length = (message.len() as u64).wrapping_mul(8);
    tail[padded - 8..padded].copy_from_slice(&bit_length.to_be_bytes());
    for offset in (0..padded).step_by(64) {
        state = mac_hash_compress(&state, &tail[offset..offset + 64]).unwrap();
    }
    let mut digest = [0u8; 32];
    for (index, word) in state.iter().enumerate() {
        digest[index * 4..index * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    digest
}

/// Derive the three macOS OTP hash inputs from `seed` and `counter`.
pub fn derive_mac_hash_material(seed: &[u8], counter: u64) -> [[u8; 32]; 3] {
    let seed_hash = mac_hash(seed);
    let expanded = mac_hash(&expand_arithmetic_digest(&seed_hash));
    let counter_hash = mac_hash(&store_counter_message(seed, counter));
    [seed_hash, expanded, counter_hash]
}

/// Compute the 16-byte macOS OTP MAC from `seed`, `counter`, and `device_key`.
pub fn generate_mac_otp(seed: &[u8], counter: u64, device_key: &[u8]) -> Result<[u8; 16]> {
    compute_otp_mac(&derive_mac_hash_material(seed, counter), device_key)
}
