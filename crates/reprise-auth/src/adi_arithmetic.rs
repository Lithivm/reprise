//! Store profile (272-byte secondary) arithmetic hash and OTP derivation.
//!
//! Rust port of hiro/auth/adi_arithmetic.py (AGPL-3.0, reimplemented).

use reprise_crypto::{Error, Result};

use crate::adi_core::{
    compute_otp_mac, expand_arithmetic_digest, store_counter_message, MASK32,
};
use crate::tables::{
    ADI_DATA_TABLES_HPP_ARITHMETIC_HASH_INITIAL_STATE,
    ADI_DATA_TABLES_HPP_ARITHMETIC_HASH_ROUND_CONSTANTS,
};

pub const ARITHMETIC_INITIAL_STATE: [u32; 8] =
    ADI_DATA_TABLES_HPP_ARITHMETIC_HASH_INITIAL_STATE;

fn rotr(value: u32, bits: u32) -> u32 {
    value.rotate_right(bits)
}

/// Execute one arithmetic_hash compression round.
pub fn arithmetic_hash_round(state: &[u32; 8], message: u32, constant: u32) -> [u32; 8] {
    let [a, b, c, d, e, f, g, h] = *state;
    let first = h
        .wrapping_add(rotr(e, 25))
        .wrapping_add(rotr(e, 6) ^ rotr(e, 11))
        .wrapping_add(g.wrapping_mul(2))
        .wrapping_add(e)
        .wrapping_add(f ^ e)
        .wrapping_add(message)
        .wrapping_add(constant)
        & MASK32;
    let second = c
        .wrapping_sub(a)
        .wrapping_sub(a ^ c)
        .wrapping_add(b.wrapping_mul(2))
        .wrapping_add(rotr(a, 2))
        .wrapping_sub(rotr(a, 13))
        .wrapping_sub(rotr(a, 22))
        & MASK32;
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

/// Compute the next 32-bit word of the message schedule.
pub fn arithmetic_hash_schedule_word(oldest: u32, fifteen: u32, seven: u32, two: u32) -> u32 {
    let first = rotr(fifteen, 7)
        .wrapping_add(rotr(fifteen, 18))
        .wrapping_sub(fifteen >> 3)
        & MASK32;
    let second = rotr(two, 17)
        .wrapping_sub(rotr(two, 19))
        .wrapping_sub(two >> 10)
        & MASK32;
    seven
        .wrapping_sub(oldest)
        .wrapping_add(first ^ second)
        & MASK32
}

/// Compress one 64-byte block with 64 rounds and combine with the initial state.
pub fn arithmetic_hash_compress(initial: &[u32; 8], block: &[u8]) -> Result<[u32; 8]> {
    if block.len() != 64 {
        return Err(Error::new(
            "arithmetic_hash compression groups must be 64 bytes",
        ));
    }
    let mut words = [0u32; 64];
    for index in 0..16 {
        words[index] = u32::from_be_bytes(block[index * 4..index * 4 + 4].try_into().unwrap());
    }
    for index in 16..64 {
        words[index] = arithmetic_hash_schedule_word(
            words[index - 16],
            words[index - 15],
            words[index - 7],
            words[index - 2],
        );
    }
    let init = *initial;
    let mut state = init;
    for index in 0..64 {
        state = arithmetic_hash_round(
            &state,
            words[index],
            ADI_DATA_TABLES_HPP_ARITHMETIC_HASH_ROUND_CONSTANTS[index],
        );
    }
    Ok([
        state[0].wrapping_sub(init[0]) & MASK32,
        state[1].wrapping_sub(init[1]) & MASK32,
        state[2].wrapping_sub(init[2]) & MASK32,
        state[3].wrapping_add(init[3]) & MASK32,
        state[4].wrapping_sub(init[4]) & MASK32,
        state[5].wrapping_add(init[5]) & MASK32,
        state[6] ^ init[6],
        state[7] ^ init[7],
    ])
}

/// Compute the 32-byte arithmetic_hash digest of an arbitrary byte string.
pub fn arithmetic_hash(message: &[u8]) -> [u8; 32] {
    let mut state = ARITHMETIC_INITIAL_STATE;
    let complete = message.len() - message.len() % 64;
    for offset in (0..complete).step_by(64) {
        state = arithmetic_hash_compress(&state, &message[offset..offset + 64]).unwrap();
    }
    let remaining = message.len() - complete;
    let mut tail = [0u8; 128];
    tail[..remaining].copy_from_slice(&message[complete..]);
    tail[remaining] = 0x80;
    let padded = if remaining < 56 { 64 } else { 128 };
    let bit_length = (message.len() as u64).wrapping_mul(8);
    tail[padded - 8..padded].copy_from_slice(&bit_length.to_be_bytes());
    for offset in (0..padded).step_by(64) {
        state = arithmetic_hash_compress(&state, &tail[offset..offset + 64]).unwrap();
    }
    let mut digest = [0u8; 32];
    for (index, word) in state.iter().enumerate() {
        digest[index * 4..index * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    digest
}

/// Derive the three 32-byte digest materials needed for the Store OTP.
pub fn derive_arithmetic_hash_material(seed: &[u8], counter: u64) -> [[u8; 32]; 3] {
    let seed_hash = arithmetic_hash(seed);
    let expanded = arithmetic_hash(&expand_arithmetic_digest(&seed_hash));
    let counter_hash = arithmetic_hash(&store_counter_message(seed, counter));
    [seed_hash, expanded, counter_hash]
}

/// Compute the 16-byte Store profile OTP payload.
pub fn generate_store_otp(seed: &[u8], counter: u64, device_key: &[u8]) -> Result<[u8; 16]> {
    compute_otp_mac(&derive_arithmetic_hash_material(seed, counter), device_key)
}
