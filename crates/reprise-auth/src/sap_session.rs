//! SAP session MAC key recovery, control program evaluation, and key unpacking.
//!
//! Rust port of hiro/auth/sap_session.py (AGPL-3.0, reimplemented).

use reprise_crypto::{Error, Result};

use crate::backend::{aes_multiply, expand_aes128_key, AES_SBOX};
use crate::sap_core::{
    decode_key_material, parse_key_material_fields, KeyMaterialParameters,
};
use crate::tables::{
    SAP_DATA_AES_HPP_AES_INVERSE_SBOX, SAP_DATA_SESSION_HPP_DECODER_CONSTANTS,
    SAP_MAC_KEY_HPP_DIVISORS, SAP_MAC_KEY_HPP_OFFSETS, SAP_MAC_KEY_HPP_PAIRS,
    SAP_MAC_KEY_HPP_RCON, SAP_MAC_KEY_HPP_ROWS, SAP_MAC_KEY_HPP_SOURCES,
    SAP_MAC_KEY_HPP_SOURCES_2, SAP_MAC_KEY_HPP_WIDTHS, SAP_MAC_KEY_HPP_OUTPUTS,
    SAP_MAC_KEY_HPP_PERMUTATION,
};

pub const AES_INV_SBOX: [u8; 256] = SAP_DATA_AES_HPP_AES_INVERSE_SBOX;
pub const DECODER_CONSTANTS: [u8; 2900] = SAP_DATA_SESSION_HPP_DECODER_CONSTANTS;
pub const MAC_OFFSETS: [u32; 8] = SAP_MAC_KEY_HPP_OFFSETS;
pub const MAC_PAIRS: [u8; 4] = SAP_MAC_KEY_HPP_PAIRS;
pub const MAC_ROWS: [u8; 4] = SAP_MAC_KEY_HPP_ROWS;
pub const MAC_RAW_SOURCES: [u32; 36] = SAP_MAC_KEY_HPP_SOURCES;
pub const MAC_RCON: [u8; 11] = SAP_MAC_KEY_HPP_RCON;
pub const MAC_DIVISORS: [u8; 12] = SAP_MAC_KEY_HPP_DIVISORS;
pub const MAC_WIDTHS: [u8; 4] = SAP_MAC_KEY_HPP_WIDTHS;
pub const PAIR_SOURCES: [u32; 9] = SAP_MAC_KEY_HPP_SOURCES_2;
pub const PAIR_OUTPUTS: [u32; 9] = SAP_MAC_KEY_HPP_OUTPUTS;
pub const PAIR_PERMUTATION: [u8; 16] = SAP_MAC_KEY_HPP_PERMUTATION;

/// Apply an 8-column GF(2) linear bit map to one byte `value`.
pub fn apply_byte_linear_map(columns: &[u8], value: u8) -> u8 {
    let mut result = 0u8;
    for bit in 0..8 {
        if value & (1 << bit) != 0 {
            result ^= columns[bit];
        }
    }
    result
}

/// Apply the AES MixColumns transformation to a 16-byte state block.
pub fn aes_mix_columns(block: &[u8]) -> Result<[u8; 16]> {
    if block.len() != 16 {
        return Err(Error::new("AES block must be 16 bytes"));
    }
    let mut out = [0u8; 16];
    for base in (0..16).step_by(4) {
        let column = [block[base], block[base + 1], block[base + 2], block[base + 3]];
        for row in 0..4 {
            out[base + row] = aes_multiply(column[row], 2)
                ^ aes_multiply(column[(row + 1) % 4], 3)
                ^ column[(row + 2) % 4]
                ^ column[(row + 3) % 4];
        }
    }
    Ok(out)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacRound {
    pub word_columns: [[u8; 8]; 4],
    pub pair_columns: [[u8; 8]; 4],
    pub constant: [u8; 4],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacParameters {
    pub word_bias: [u8; 4],
    pub rounds: Vec<MacRound>,
}

/// Parse `MacParameters` from the 596+-byte SAP decoder constants buffer.
pub fn mac_parameters(constants: &[u8]) -> Result<MacParameters> {
    if constants.len() < 596 {
        return Err(Error::new("decoder constants are too short for MAC parameters"));
    }
    let mut cursor = 48usize;
    let word_bias: [u8; 4] = constants[cursor..cursor + 4].try_into().unwrap();
    cursor += 4;
    let mut rounds = Vec::with_capacity(8);
    for _ in 0..8 {
        let mut word_columns = [[0u8; 8]; 4];
        for (index, column) in word_columns.iter_mut().enumerate() {
            *column = constants[cursor + 8 * index..cursor + 8 * index + 8]
                .try_into()
                .unwrap();
        }
        cursor += 32;
        let mut pair_columns = [[0u8; 8]; 4];
        for (index, column) in pair_columns.iter_mut().enumerate() {
            *column = constants[cursor + 8 * index..cursor + 8 * index + 8]
                .try_into()
                .unwrap();
        }
        cursor += 32;
        let constant: [u8; 4] = constants[cursor..cursor + 4].try_into().unwrap();
        cursor += 4;
        rounds.push(MacRound {
            word_columns,
            pair_columns,
            constant,
        });
    }
    Ok(MacParameters { word_bias, rounds })
}

/// Assemble the 144 bytes of raw round words from a 576-byte SAP MAC field.
pub fn mac_raw_round_words(field: &[u8], bias: &[u8]) -> Result<[u8; 144]> {
    if field.len() != 576 {
        return Err(Error::new("expected SAP MAC field576"));
    }
    if bias.len() != 4 {
        return Err(Error::new("expected SAP MAC bias4"));
    }
    let mut sources = [[0u32; 4]; 9];
    for round_index in 0..9 {
        for word in 0..4 {
            sources[round_index][word] = MAC_RAW_SOURCES[round_index * 4 + word];
        }
    }
    let mut result = [0u8; 144];
    for round_index in 0..9 {
        for word in 0..4 {
            for byte in 0..4 {
                result[16 * round_index + 4 * word + byte] = field
                    [sources[round_index][word] as usize + byte]
                    ^ field[208 + 4 * ((round_index + word) % 4) + byte]
                    ^ bias[byte];
            }
        }
    }
    Ok(result)
}

/// Recover and verify the base AES-128 MAC key from observed round-key words.
pub fn recover_mac_key_from_second_words(observed: &[[u8; 4]]) -> Result<[u8; 16]> {
    if observed.len() < 8 || observed.len() > 9 {
        return Err(Error::new(
            "expected 8 or 9 observed SAP MAC round words",
        ));
    }
    let mut second = [[0u8; 4]; 10];
    for (index, word) in observed.iter().enumerate() {
        second[9 - index] = *word;
    }
    let mut first = [[0u8; 4]; 16];
    for round_index in 3..=9 {
        for byte in 0..4 {
            first[round_index][byte] =
                second[round_index][byte] ^ second[round_index - 1][byte];
        }
    }
    let last = |round_index: usize, first: &[[u8; 4]; 16]| {
        let mut difference = [0u8; 4];
        for byte in 0..4 {
            difference[byte] = first[round_index + 1][byte] ^ first[round_index][byte];
        }
        [
            AES_INV_SBOX[difference[3] as usize],
            AES_INV_SBOX[(difference[0] ^ MAC_RCON[round_index + 1]) as usize],
            AES_INV_SBOX[difference[1] as usize],
            AES_INV_SBOX[difference[2] as usize],
        ]
    };
    let last3 = last(3, &first);
    let last4 = last(4, &first);
    let mut initial = [0u8; 16];
    for byte in 0..4 {
        initial[byte] = first[4][byte];
        initial[4 + byte] = second[4][byte];
        initial[8 + byte] = last4[byte] ^ last3[byte];
        initial[12 + byte] = last4[byte];
    }
    let mut current = initial;
    for round_index in (1..=4usize).rev() {
        let mut previous = [0u8; 16];
        for byte in 4..16 {
            previous[byte] = current[byte] ^ current[byte - 4];
        }
        let transformed = [
            AES_SBOX[previous[13] as usize] ^ MAC_RCON[round_index],
            AES_SBOX[previous[14] as usize],
            AES_SBOX[previous[15] as usize],
            AES_SBOX[previous[12] as usize],
        ];
        for byte in 0..4 {
            previous[byte] = current[byte] ^ transformed[byte];
        }
        current = previous;
    }
    let schedule = expand_aes128_key(&current)?;
    for (index, word) in observed.iter().enumerate() {
        let expected = &schedule[9 - index][4..8];
        if word.as_slice() != expected {
            return Err(Error::new(
                "prepared SAP material does not form an AES-128 key schedule",
            ));
        }
    }
    Ok(current)
}

/// Recover the 16-byte SAP MAC key from `field` and `prepared_pool`.
pub fn recover_mac_key(
    field: &[u8],
    prepared_pool: &[u8],
    parameters: &MacParameters,
) -> Result<[u8; 16]> {
    if prepared_pool.len() != 576 {
        return Err(Error::new("expected prepared SAP pool576"));
    }
    let words = mac_raw_round_words(field, &parameters.word_bias)?;
    let mut observed = [[0u8; 4]; 8];
    for round_index in 0..8 {
        let item = &parameters.rounds[round_index];
        let mut transformed = [0u8; 4];
        for byte in 0..4 {
            transformed[byte] = apply_byte_linear_map(
                &item.word_columns[byte],
                words[16 * (8 - round_index) + 4 + byte],
            );
        }
        let mut block = [0u8; 16];
        block[..4].copy_from_slice(&transformed);
        let mixed = aes_mix_columns(&block)?;
        for byte in 0..4 {
            observed[round_index][byte] = mixed[byte] ^ item.constant[byte];
        }
        for j in 0..4 {
            let address =
                MAC_OFFSETS[round_index] as usize + 2 * MAC_PAIRS[j] as usize;
            let total = prepared_pool[address].wrapping_add(prepared_pool[address + 1]);
            observed[round_index][MAC_ROWS[j] as usize] ^=
                apply_byte_linear_map(&item.pair_columns[j], total);
        }
    }
    recover_mac_key_from_second_words(&observed)
}

/// Derive the 16x11 width schedule controlling SAP MAC pair summation.
pub fn mac_control_program(field: &[u8]) -> Result<Vec<Vec<u8>>> {
    if field.len() != 576 {
        return Err(Error::new("expected SAP MAC field576"));
    }
    let mut program = vec![vec![0u8; 11]; 16];
    let mut divisors = [[0u8; 4]; 3];
    for (group, divisor_group) in divisors.iter_mut().enumerate() {
        for digit in 0..4 {
            divisor_group[digit] = MAC_DIVISORS[group * 4 + digit];
        }
    }
    for index in 0..44usize {
        let source = if index < 32 {
            224 + index
        } else {
            192 + index - 32
        };
        let value = field[source] ^ field[48 + index % 16];
        for digit in 0..4 {
            let remainder =
                value % divisors[index / 16][digit];
            let row = 4 * (index % 4) + digit;
            let column = index / 4;
            program[row][column] = MAC_WIDTHS[(remainder & 3) as usize];
        }
    }
    let seed = (field[193] ^ field[49]) & 15;
    for column in 0..11 {
        let mut cost: u32 = program.iter().map(|row| row[column] as u32).sum();
        let mut row = seed as usize;
        while cost > 32 {
            cost -= (program[row][column] - 1) as u32;
            program[row][column] = 1;
            row = (row + 5) & 15;
        }
    }
    Ok(program)
}

/// Compute the 576-byte prepared pair-sum pool from `field` and `masks`.
pub fn prepare_mac_pair_sums(field: &[u8], masks: &[u8]) -> Result<Vec<u8>> {
    if masks.len() != 2304 {
        return Err(Error::new("expected SAP pair masks2304"));
    }
    let program = mac_control_program(field)?;
    let mut pool = vec![0u8; 576];
    for stage in 0..9 {
        let mut cursor = 0usize;
        for row in 0..16 {
            let width = program[row][stage + 1] as usize;
            let mut value = 0x66u8;
            for byte in 0..width {
                value ^= field[PAIR_SOURCES[stage] as usize + cursor + byte];
                value ^= masks[256 * stage + 16 * row + ((cursor + byte) & 15)];
            }
            pool[PAIR_OUTPUTS[stage] as usize
                + 2 * PAIR_PERMUTATION[row] as usize
                + 1] = value;
            cursor += width;
        }
    }
    Ok(pool)
}

/// Prepare pair sums for `field` and recover the 16-byte SAP MAC key.
pub fn recover_mac_key_from_field(
    field: &[u8],
    parameters: &MacParameters,
    masks: &[u8],
) -> Result<[u8; 16]> {
    let pool = prepare_mac_pair_sums(field, masks)?;
    recover_mac_key(field, &pool, parameters)
}

/// Decode SAP setup reply key material, check `expected_nonce`, and return `(mac, profile_key)`.
pub fn decode_session_keys(
    encoded_material: &[u8],
    loader: &KeyMaterialParameters,
    position_mask: &[u8],
    parameters: &MacParameters,
    pair_masks: &[u8],
    expected_nonce: &[u8],
) -> Result<([u8; 16], [u8; 16])> {
    let logical = decode_key_material(encoded_material, loader)?;
    let fields = parse_key_material_fields(&logical, position_mask)?;
    if !expected_nonce.is_empty() {
        if expected_nonce.len() != 16 {
            return Err(Error::new("expected SAP setup nonce16"));
        }
        let mut difference = 0u8;
        for byte in 0..16 {
            difference |= fields.final_field[byte] ^ expected_nonce[byte];
        }
        if difference != 0 {
            return Err(Error::new("SAP reply does not match the setup nonce"));
        }
    }
    let mac = recover_mac_key_from_field(&fields.large_fields[1], parameters, pair_masks)?;
    Ok((mac, fields.small_fields[2]))
}
