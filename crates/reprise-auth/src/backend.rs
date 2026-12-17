//! Software AES-128 block, key-schedule, and round-key recovery primitives.
//!
//! Rust port of hiro/auth/backend.py (AGPL-3.0, reimplemented).

use reprise_crypto::{Error, Result};

pub use crate::tables::SAP_DATA_AES_HPP_AES_SBOX as AES_SBOX;

pub const ROUND_CONSTANTS: [u8; 10] = [0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80, 0x1B, 0x36];

/// Multiply two bytes in the AES Galois field GF(2^8).
pub fn aes_multiply(left: u8, right: u8) -> u8 {
    let mut result = 0u8;
    let mut left = left;
    let mut right = right;
    while right != 0 {
        if right & 1 != 0 {
            result ^= left;
        }
        let high_bit = left & 0x80;
        left <<= 1;
        if high_bit != 0 {
            left ^= 0x1B;
        }
        right >>= 1;
    }
    result
}

/// Compute the multiplicative inverse of `value` in GF(2^8), mapping 0 to 0.
pub fn invert_aes_field_byte(value: u8) -> u8 {
    let mut inverse = if value == 0 { 0 } else { 1 };
    let mut power = value;
    let mut exponent = 254u32;
    while exponent != 0 {
        if exponent & 1 != 0 {
            inverse = aes_multiply(inverse, power);
        }
        power = aes_multiply(power, power);
        exponent >>= 1;
    }
    inverse
}

/// Apply the AES SubBytes affine S-box transformation to one byte.
pub fn aes_substitute(value: u8) -> u8 {
    let inverse = invert_aes_field_byte(value);
    let mut result = inverse ^ 0x63;
    for rotation in 1..=4u32 {
        result ^= inverse.rotate_left(rotation);
    }
    result
}

/// Expand a 16-byte AES-128 key into its 11 round-key blocks.
pub fn expand_aes128_key(key: &[u8]) -> Result<[[u8; 16]; 11]> {
    if key.len() != 16 {
        return Err(Error::new("AES-128 key must be 16 bytes"));
    }
    let mut schedule = [[0u8; 16]; 11];
    schedule[0].copy_from_slice(key);
    let mut round_constant = 1u8;
    for round in 1..11 {
        let previous = schedule[round - 1];
        let transformed = [
            AES_SBOX[previous[13] as usize] ^ round_constant,
            AES_SBOX[previous[14] as usize],
            AES_SBOX[previous[15] as usize],
            AES_SBOX[previous[12] as usize],
        ];
        let mut current = [0u8; 16];
        for index in 0..16 {
            let word = if index < 4 {
                transformed[index]
            } else {
                current[index - 4]
            };
            current[index] = previous[index] ^ word;
        }
        schedule[round] = current;
        round_constant = aes_multiply(round_constant, 2);
    }
    Ok(schedule)
}

/// XOR a 16-byte AES state with one 16-byte round key.
pub fn add_round_key(state: &[u8; 16], key: &[u8; 16]) -> [u8; 16] {
    let mut out = [0u8; 16];
    for i in 0..16 {
        out[i] = state[i] ^ key[i];
    }
    out
}

pub fn sub_bytes(state: &[u8; 16]) -> [u8; 16] {
    let mut out = [0u8; 16];
    for i in 0..16 {
        out[i] = AES_SBOX[state[i] as usize];
    }
    out
}

pub fn shift_rows(state: &[u8; 16]) -> [u8; 16] {
    let mut out = [0u8; 16];
    for row in 0..4 {
        for column in 0..4 {
            out[row + 4 * column] = state[row + 4 * ((column + row) % 4)];
        }
    }
    out
}

pub fn mix_columns(state: &[u8; 16]) -> [u8; 16] {
    let mut out = [0u8; 16];
    for column in 0..4 {
        let base = 4 * column;
        let a = &state[base..base + 4];
        out[base] = aes_multiply(a[0], 2) ^ aes_multiply(a[1], 3) ^ a[2] ^ a[3];
        out[base + 1] = a[0] ^ aes_multiply(a[1], 2) ^ aes_multiply(a[2], 3) ^ a[3];
        out[base + 2] = a[0] ^ a[1] ^ aes_multiply(a[2], 2) ^ aes_multiply(a[3], 3);
        out[base + 3] = aes_multiply(a[0], 3) ^ a[1] ^ a[2] ^ aes_multiply(a[3], 2);
    }
    out
}

/// Invert the AES-128 key schedule from the final round key back to the base key.
pub fn recover_aes128_key(current: &[u8]) -> Result<[u8; 16]> {
    if current.len() != 16 {
        return Err(Error::new("round key must be 16 bytes"));
    }
    let mut current: [u8; 16] = current.try_into().unwrap();
    for round_index in (1..=ROUND_CONSTANTS.len()).rev() {
        let mut previous = [0u8; 16];
        for byte in 4..16 {
            previous[byte] = current[byte] ^ current[byte - 4];
        }
        let transformed = [
            AES_SBOX[previous[13] as usize] ^ ROUND_CONSTANTS[round_index - 1],
            AES_SBOX[previous[14] as usize],
            AES_SBOX[previous[15] as usize],
            AES_SBOX[previous[12] as usize],
        ];
        for byte in 0..4 {
            previous[byte] = current[byte] ^ transformed[byte];
        }
        current = previous;
    }
    Ok(current)
}
