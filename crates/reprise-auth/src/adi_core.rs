//! Core AES block primitives, Android custom hash, and OTP header helpers.
//!
//! Rust port of hiro/auth/adi_core.py (AGPL-3.0, reimplemented).

use std::sync::LazyLock;

use base64::prelude::{Engine as _, BASE64_STANDARD};
use reprise_crypto::aescrypto::{aes128_ecb_decrypt_block, aes128_ecb_encrypt_block};
use reprise_crypto::{Error, Result};

use crate::tables::{
    ADI_DATA_ANDROID_HASH_DATA_HPP_INITIAL_STATE, ADI_DATA_ANDROID_HASH_DATA_HPP_ROUND_CONSTANTS,
};

pub const MASK32: u32 = 0xFFFF_FFFF;

fn rotr32(value: u32, count: u32) -> u32 {
    value.rotate_right(count)
}

/// Unmask a sequence of `width`-bit integers using a 32-bit xorshift stream.
pub fn xorshift_decode(values: &[u32], width: u32, seed: u32) -> Vec<u32> {
    let mut state = seed & MASK32;
    let mask: u32 = if width >= 32 {
        MASK32
    } else {
        (1u32 << width) - 1
    };
    let mut out = Vec::with_capacity(values.len());
    for value in values {
        state ^= (state << 13) & MASK32;
        state ^= state >> 17;
        state ^= (state << 5) & MASK32;
        state &= MASK32;
        out.push((value ^ (state & mask)) & mask);
    }
    out
}

/// Encrypt a single 16-byte block with AES-ECB under `key`.
pub fn aes_block_encrypt(key: &[u8], block: &[u8]) -> Result<[u8; 16]> {
    let key: [u8; 16] = key
        .try_into()
        .map_err(|_| Error::new("AES-128 key must be 16 bytes"))?;
    let block: [u8; 16] = block
        .try_into()
        .map_err(|_| Error::new("AES block must be 16 bytes"))?;
    Ok(aes128_ecb_encrypt_block(&key, &block))
}

/// Decrypt a single 16-byte block with AES-ECB under `key`.
pub fn aes_block_decrypt(key: &[u8], block: &[u8]) -> Result<[u8; 16]> {
    let key: [u8; 16] = key
        .try_into()
        .map_err(|_| Error::new("AES-128 key must be 16 bytes"))?;
    let block: [u8; 16] = block
        .try_into()
        .map_err(|_| Error::new("AES block must be 16 bytes"))?;
    Ok(aes128_ecb_decrypt_block(&key, &block))
}

pub const ANDROID_INITIAL: [u32; 8] = ADI_DATA_ANDROID_HASH_DATA_HPP_INITIAL_STATE;

/// Execute one compression round of the Android custom 256-bit hash.
pub fn android_hash_round(state: &[u32; 8], message: u32, constant: u32) -> [u32; 8] {
    let [a, b, c, d, e, f, g, h] = *state;
    let sigma_e = rotr32(e, 25)
        .wrapping_sub(rotr32(e, 6))
        .wrapping_sub(rotr32(e, 11));
    let mixed_efg = (e.wrapping_add(g) ^ e.wrapping_add(f) ^ g) & MASK32;
    let first = h
        .wrapping_add(sigma_e)
        .wrapping_add(mixed_efg)
        .wrapping_add(message)
        .wrapping_add(constant);
    let sigma_a = rotr32(a, 2).wrapping_sub(rotr32(a, 13)) ^ rotr32(a, 22);
    let mixed_abc = (b ^ c).wrapping_add((a ^ b) ^ a.wrapping_add(c));
    let second = sigma_a ^ mixed_abc;
    [
        first.wrapping_add(second),
        a,
        b,
        c,
        d.wrapping_add(first),
        e,
        f,
        g,
    ]
}

/// Expand one message-schedule word for the Android custom hash.
pub fn android_hash_schedule_word(oldest: u32, fifteen: u32, seven: u32, two: u32) -> u32 {
    let first = (rotr32(fifteen, 7) ^ rotr32(fifteen, 18)).wrapping_add(fifteen >> 3);
    let second = rotr32(two, 17).wrapping_sub(rotr32(two, 19)) ^ (two >> 10);
    (first ^ seven ^ second).wrapping_sub(oldest)
}

/// Compress one 64-byte message block into the 8-word Android hash state.
pub fn android_hash_compress(initial: &[u32; 8], block: &[u8]) -> Result<[u32; 8]> {
    if block.len() != 64 {
        return Err(Error::new("android_hash compression groups must be 64 bytes"));
    }
    let mut words = [0u32; 64];
    for index in 0..16 {
        words[index] = u32::from_be_bytes(block[index * 4..index * 4 + 4].try_into().unwrap());
    }
    for index in 16..64 {
        words[index] = android_hash_schedule_word(
            words[index - 16],
            words[index - 15],
            words[index - 7],
            words[index - 2],
        );
    }
    let mut state = *initial;
    for index in 0..64 {
        state = android_hash_round(
            &state,
            words[index],
            ADI_DATA_ANDROID_HASH_DATA_HPP_ROUND_CONSTANTS[index],
        );
    }
    let initial = *initial;
    Ok([
        state[0].wrapping_sub(initial[0]),
        state[1].wrapping_add(initial[1]),
        state[2].wrapping_add(initial[2]),
        state[3].wrapping_add(initial[3]),
        state[4] ^ initial[4],
        state[5].wrapping_sub(initial[5]),
        state[6].wrapping_add(initial[6]),
        state[7] ^ initial[7],
    ])
}

fn padded_tail(message: &[u8], complete: usize) -> [u8; 128] {
    let remaining = message.len() - complete;
    let mut tail = [0u8; 128];
    tail[..remaining].copy_from_slice(&message[complete..]);
    tail[remaining] = 0x80;
    let padded = if remaining < 56 { 64 } else { 128 };
    let bit_length = (message.len() as u64).wrapping_mul(8);
    let length_bytes = bit_length.to_be_bytes();
    tail[padded - 8..padded].copy_from_slice(&length_bytes);
    tail
}

/// Compute the 32-byte Android custom digest of `message`.
pub fn android_hash(message: &[u8]) -> [u8; 32] {
    let mut state = ANDROID_INITIAL;
    let complete = message.len() - message.len() % 64;
    for offset in (0..complete).step_by(64) {
        state = android_hash_compress(&state, &message[offset..offset + 64]).unwrap();
    }
    let tail = padded_tail(message, complete);
    let remaining = message.len() - complete;
    let padded = if remaining < 56 { 64 } else { 128 };
    for offset in (0..padded).step_by(64) {
        state = android_hash_compress(&state, &tail[offset..offset + 64]).unwrap();
    }
    let mut digest = [0u8; 32];
    for (index, word) in state.iter().enumerate() {
        digest[index * 4..index * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    digest
}

/// Expand a 32-byte digest into a 64-byte secondary OTP hash input.
pub fn expand_arithmetic_digest(digest: &[u8]) -> [u8; 64] {
    assert!(!digest.is_empty(), "digest must not be empty");
    let size = digest.len();
    let mut out = [0u8; 64];
    for (index, slot) in out.iter_mut().enumerate() {
        let left = (5 * index + 7) % size;
        let right = (5 * index * index + 9) % size;
        let adjusted = digest[right].wrapping_add(42);
        *slot = digest[left] ^ adjusted;
    }
    out
}

static COUNTER_MODULI: LazyLock<[u32; 4]> = LazyLock::new(|| {
    xorshift_decode(
        &[0xBFD6E222, 0xAB5D4239, 0x854D91DA, 0xBDB8F5EE],
        32,
        0x3C0D2741,
    )
    .try_into()
    .unwrap()
});

/// Construct the 55-byte counter-dependent message from `seed` and `counter`.
pub fn store_counter_message(seed: &[u8], counter: u64) -> Vec<u8> {
    let mut message = vec![0u8; 55];
    for (index, modulus) in COUNTER_MODULI.iter().enumerate() {
        let remainder = counter % (*modulus as u64);
        message[index * 2] = ((remainder >> 8) & 0xFF) as u8;
        message[index * 2 + 1] = (remainder & 0xFF) as u8;
    }
    let mut rolling: u32 = 0x6B532D89;
    for index in 0..seed.len() * 3 {
        let destination = (index + 7) % 55;
        let mixed = (((rolling ^ 0x1A) & 0xFF) + seed[(index * 2 + 1) % seed.len()] as u32) & 0xFF;
        message[destination] ^= mixed as u8;
        let term = (message[destination] as u32).wrapping_mul(0x5D809044);
        rolling = (rolling ^ term) & MASK32;
    }
    message
}

/// Compute a 16-byte AES-CBC-MAC OTP tag over `hashes` using `device_key`.
pub fn compute_otp_mac(hashes: &[[u8; 32]], device_key: &[u8]) -> Result<[u8; 16]> {
    if device_key.len() != 16 {
        return Err(Error::new("device key must be 16 bytes"));
    }
    let key: [u8; 16] = device_key.try_into().unwrap();
    let mut state = [0u8; 16];
    for digest in hashes {
        for block in digest.chunks_exact(16) {
            for index in 0..16 {
                state[index] ^= block[index];
            }
            state = aes128_ecb_encrypt_block(&key, &state);
        }
    }
    Ok(state)
}

/// Derive the three Android OTP hash inputs from `seed` and `counter`.
pub fn derive_android_hash_material(seed: &[u8], counter: u64) -> [[u8; 32]; 3] {
    let seed_hash = android_hash(seed);
    let expanded = android_hash(&expand_arithmetic_digest(&seed_hash));
    let counter_hash = android_hash(&store_counter_message(seed, counter));
    [seed_hash, expanded, counter_hash]
}

/// Compute the 16-byte Android OTP MAC from `seed`, `counter`, and `device_key`.
pub fn generate_android_otp(seed: &[u8], counter: u64, device_key: &[u8]) -> Result<[u8; 16]> {
    compute_otp_mac(&derive_android_hash_material(seed, counter), device_key)
}

/// Wrap a 16-byte OTP MAC into its binary header envelope.
pub fn otp_envelope(payload: &[u8], grandslam: bool, platform: u8) -> Vec<u8> {
    let mut body = vec![0, 0, 0, if grandslam { 5 } else { 4 }, 0, 0, 0, 16];
    body.extend_from_slice(payload);
    if grandslam {
        body.extend_from_slice(&[0, 0, 0, platform]);
    }
    body
}

/// Base64-encode an OTP header envelope.
pub fn otp_header(payload: &[u8], grandslam: bool, platform: u8) -> String {
    BASE64_STANDARD.encode(otp_envelope(payload, grandslam, platform))
}

/// Base64-encode a 60-byte machine profile identifier header.
pub fn machine_id_header(machine_id: &[u8]) -> String {
    BASE64_STANDARD.encode(machine_id)
}

/// Convert Unix epoch `seconds` into the 30-second OTP time counter.
pub fn time_counter(seconds: i64) -> Result<u32> {
    if seconds < 0 || seconds / 30 > MASK32 as i64 {
        return Err(Error::new("time is outside the supported OTP counter range"));
    }
    Ok(((seconds / 30) as u64 & MASK32 as u64) as u32)
}
