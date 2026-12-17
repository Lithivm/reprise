//! SAP key-material stream unmasking, block decryption, and field parsing.
//!
//! Rust port of hiro/auth/sap_core.py (AGPL-3.0, reimplemented).

use reprise_crypto::{Error, Result};

use crate::adi_core::aes_block_decrypt;
use crate::tables::{
    SAP_DATA_KEYS_HPP_INITIAL_KEY_STREAM_STATE, SAP_DATA_KEYS_HPP_KEY_MATERIAL_MASK,
    SAP_DATA_KEYS_HPP_KEY_STREAM_COEFFICIENTS,
};

pub const MASK32: u32 = 0xFFFF_FFFF;
pub const INITIAL_KEY_STREAM: [u32; 4] = SAP_DATA_KEYS_HPP_INITIAL_KEY_STREAM_STATE;
pub const KEY_MATERIAL_MASK: [u8; 16] = SAP_DATA_KEYS_HPP_KEY_MATERIAL_MASK;
pub const COEFFICIENTS: [u32; 4] = SAP_DATA_KEYS_HPP_KEY_STREAM_COEFFICIENTS;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyStreamState {
    pub first: u32,
    pub second: u32,
    pub third: u32,
    pub fourth: u32,
}

/// Advance `KeyStreamState` by one input byte and return `(decoded, next_state)`.
pub fn decode_key_stream_byte(state: KeyStreamState, value: u32) -> (u8, KeyStreamState) {
    let (a, b, c, d) = (state.first, state.second, state.third, state.fourth);
    let mixed = a
        .wrapping_add(value.wrapping_mul(COEFFICIENTS[0]))
        .wrapping_add(COEFFICIENTS[1]);
    let reduced = mixed ^ (mixed % 257);
    let combined = reduced.wrapping_add(b).wrapping_sub(c);
    let feedback = (combined ^ d).wrapping_add(COEFFICIENTS[2]);
    let first = (b
        .wrapping_add(feedback)
        .wrapping_add(c)
        .wrapping_sub(d ^ feedback))
        ^ COEFFICIENTS[3];
    let output = ((value ^ a) & 0xFF) as u8;
    (
        output,
        KeyStreamState {
            first,
            second: b.wrapping_add(feedback) ^ first,
            third: (c ^ feedback).wrapping_sub(first),
            fourth: (d ^ feedback).wrapping_sub(first),
        },
    )
}

/// Return the initial `KeyStreamState` seeded from static SAP constants.
pub fn initial_state() -> KeyStreamState {
    KeyStreamState {
        first: INITIAL_KEY_STREAM[0],
        second: INITIAL_KEY_STREAM[1],
        third: INITIAL_KEY_STREAM[2],
        fourth: INITIAL_KEY_STREAM[3],
    }
}

/// XOR-unmask a 1248-byte SAP key-material buffer using `KEY_MATERIAL_MASK`.
pub fn unmask_key_material(data: &[u8]) -> Result<Vec<u8>> {
    if data.len() != 1248 {
        return Err(Error::new("expected a 1248-byte SAP key-material block"));
    }
    Ok(data
        .iter()
        .enumerate()
        .map(|(index, byte)| byte ^ KEY_MATERIAL_MASK[index % KEY_MATERIAL_MASK.len()])
        .collect())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyMaterialParameters {
    pub key: [u8; 16],
    pub iv: [u8; 16],
    pub input_mask: [u8; 16],
    pub output_mask: [u8; 16],
}

/// Decrypt and unmask the 1248-byte staged SAP key-material blocks.
pub fn decode_key_material_blocks(
    data: &[u8],
    parameters: &KeyMaterialParameters,
) -> Result<Vec<u8>> {
    if data.len() != 1248 {
        return Err(Error::new("expected a 1248-byte SAP key-material block"));
    }
    let mut state = initial_state();
    let mut previous = parameters.iv;
    let mut out = vec![0u8; data.len()];
    for offset in (0..data.len()).step_by(16) {
        let mut ciphertext = [0u8; 16];
        for byte in 0..16 {
            let decoded = data[offset + byte] ^ (state.first & 0xFF) as u8;
            let (_, next_state) = decode_key_stream_byte(state, decoded as u32);
            state = next_state;
            ciphertext[byte] = decoded ^ parameters.input_mask[byte];
        }
        let plaintext = aes_block_decrypt(&parameters.key, &ciphertext)?;
        for byte in 0..16 {
            out[offset + byte] =
                plaintext[byte] ^ previous[byte] ^ parameters.output_mask[byte];
        }
        previous = ciphertext;
    }
    Ok(out)
}

/// Unmask, stream-decode, and block-decrypt a 1248-byte SAP key-material payload.
pub fn decode_key_material(data: &[u8], parameters: &KeyMaterialParameters) -> Result<Vec<u8>> {
    let unmasked = unmask_key_material(data)?;
    let mut state = initial_state();
    let mut staged = vec![0u8; unmasked.len()];
    for (index, byte) in unmasked.iter().enumerate() {
        let (output, next_state) = decode_key_stream_byte(state, *byte as u32);
        state = next_state;
        staged[index] = output;
    }
    decode_key_material_blocks(&staged, parameters)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyMaterialFields {
    pub small_fields: [[u8; 16]; 3],
    pub large_fields: [Vec<u8>; 2],
    pub final_field: [u8; 16],
}

/// Unmask and parse the length-prefixed fields from 1248 bytes of key material.
pub fn parse_key_material_fields(
    material: &[u8],
    position_mask: &[u8],
) -> Result<KeyMaterialFields> {
    if material.len() != 1248 {
        return Err(Error::new("expected a 1248-byte SAP key-material block"));
    }
    let mut offset = 0usize;
    let read_byte = |offset: &mut usize| -> u8 {
        let value = material[*offset] ^ position_mask[*offset % position_mask.len()];
        *offset += 1;
        value
    };
    let read_field = |offset: &mut usize, size: usize| -> Result<Vec<u8>> {
        let mut length = 0usize;
        for _ in 0..4 {
            length = (length << 8) | read_byte(offset) as usize;
        }
        if length != size {
            return Err(Error::new(format!(
                "unexpected SAP material field length {length}"
            )));
        }
        let mut value = vec![0u8; size];
        for byte in &mut value {
            *byte = read_byte(offset);
        }
        Ok(value)
    };
    let mut small_fields = [[0u8; 16]; 3];
    for field in &mut small_fields {
        *field = read_field(&mut offset, 16)?.try_into().unwrap();
    }
    let large_fields = [
        read_field(&mut offset, 576)?,
        read_field(&mut offset, 576)?,
    ];
    let final_field: [u8; 16] = read_field(&mut offset, 16)?.try_into().unwrap();
    while offset < material.len() {
        if read_byte(&mut offset) != 0 {
            return Err(Error::new("SAP material tail is not zero padded"));
        }
    }
    Ok(KeyMaterialFields {
        small_fields,
        large_fields,
        final_field,
    })
}
