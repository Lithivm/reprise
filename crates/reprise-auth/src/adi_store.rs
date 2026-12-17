//! Store profile (272-byte secondary) opaque state decoding and device key extraction.
//!
//! Rust port of hiro/auth/adi_store.py (AGPL-3.0, reimplemented).

use std::sync::LazyLock;

use reprise_crypto::{Error, Result};

use crate::adi_core::{aes_block_decrypt, xorshift_decode};
use crate::adi_device::linear;
use crate::backend::recover_aes128_key;
use crate::parameters::store as store_parameters;
use crate::tables::{
    ADI_DATA_TABLES_HPP_DECODED_KEY_OFFSETS, ADI_DATA_TABLES_HPP_ENCODED_KEY_OFFSETS,
    STORE_KEY_OUTPUT_MAPS, STORE_MATRIX_CODECS,
};

static WORD_MASK: LazyLock<[u8; 4]> = LazyLock::new(|| {
    xorshift_decode(&[0x7E, 0x20, 0xB9, 0x8B], 8, 0xC84575C4)
        .into_iter()
        .map(|v| v as u8)
        .collect::<Vec<_>>()
        .try_into()
        .unwrap()
});

const ENCODED_KEY_OFFSETS: [u8; 16] = ADI_DATA_TABLES_HPP_ENCODED_KEY_OFFSETS;
const DECODED_KEY_OFFSETS: [u8; 16] = ADI_DATA_TABLES_HPP_DECODED_KEY_OFFSETS;
pub const KEY_OUTPUT_MAPS: [u8; 32] = STORE_KEY_OUTPUT_MAPS;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AffineMap {
    pub offset: u8,
    pub basis: [u8; 8],
}

impl AffineMap {
    pub fn apply(&self, value: u8) -> u8 {
        self.offset ^ linear(&self.basis, value)
    }
}

/// Decrypt a secondary store state buffer using the configured cipher parameters.
pub fn decode_store_secondary(ciphertext: &[u8]) -> Result<Vec<u8>> {
    let parameters = &store_parameters().secondary_cipher;
    if ciphertext.is_empty() || ciphertext.len() % 16 != 0 {
        return Err(Error::new(
            "store secondary input must be complete AES blocks",
        ));
    }
    let mut previous = parameters.iv;
    let mut out = vec![0u8; ciphertext.len()];
    for offset in (0..ciphertext.len()).step_by(16) {
        let block = &ciphertext[offset..offset + 16];
        let plaintext = aes_block_decrypt(&parameters.key, block)?;
        for index in 0..16 {
            let value = plaintext[index] ^ previous[index] ^ parameters.whitening[index];
            out[offset + (index ^ 3)] =
                parameters.output_maps[index % 4].apply(value);
        }
        previous.copy_from_slice(block);
    }
    Ok(out)
}

/// Expand a 64-byte matrix parameter block into store affine maps.
pub fn decode_store_byte_maps(parameters: &[u8]) -> Result<Vec<AffineMap>> {
    if parameters.len() != 64 {
        return Err(Error::new("expected a 64-byte matrix block"));
    }
    let mut maps = Vec::with_capacity(STORE_MATRIX_CODECS.len());
    for codec in STORE_MATRIX_CODECS.iter() {
        let mut basis = codec.basis_offset;
        for column in codec.columns.iter() {
            let image = linear(
                &column.column_map,
                parameters[column.source_byte as usize],
            );
            for bit in 0..8 {
                if column.row_mask & (1 << bit) != 0 {
                    basis[bit] ^= image;
                }
            }
        }
        maps.push(AffineMap {
            offset: codec.offset,
            basis,
        });
    }
    Ok(maps)
}

/// Recover the 16-byte AES-128 store device key from a 272-byte secondary block.
pub fn decode_store_device_key(secondary: &[u8]) -> Result<[u8; 16]> {
    if secondary.len() != 272 {
        return Err(Error::new(
            "expected a 272-byte store secondary block",
        ));
    }
    let maps = decode_store_byte_maps(&secondary[208..272])?;
    let mut final_round_key = [0u8; 16];
    for index in 0..16 {
        let position = 160 + index;
        let encoded = secondary[position]
            ^ secondary[176 + position % 32]
            ^ WORD_MASK[index % 4]
            ^ ENCODED_KEY_OFFSETS[index];
        let intermediate = linear(&maps[index % 4].basis, encoded);
        let map_slice = &KEY_OUTPUT_MAPS[8 * (index % 4)..8 * (index % 4) + 8];
        final_round_key[index ^ 3] =
            linear(map_slice, intermediate) ^ DECODED_KEY_OFFSETS[index];
    }
    recover_aes128_key(&final_round_key)
}
