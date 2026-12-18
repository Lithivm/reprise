//! File-key derivation from the reference implementation.
//!
//! Rust port of hiro/auth/file_key.py (AGPL-3.0, reimplemented).

use reprise_crypto::{Error, Result};

use reprise_crypto::md5::md5;
use crate::tables::{
    ADI_DATA_TABLES_HPP_FILE_KEY_FIXED_TABLE, ADI_DATA_TABLES_HPP_FILE_KEY_INITIAL_TABLES,
    ADI_DATA_TABLES_HPP_FILE_KEY_INPUT_TO_HASH_MASK,
    ADI_DATA_TABLES_HPP_FILE_KEY_PREPARATION_BASE,
    ADI_DATA_TABLES_HPP_FILE_KEY_REDUCTION_TO_HASH_MASK,
};

pub const FILE_KEY_FIXED_TABLE: [u8; 64] = ADI_DATA_TABLES_HPP_FILE_KEY_FIXED_TABLE;
pub const FILE_KEY_INITIAL_TABLES: [u8; 128] = ADI_DATA_TABLES_HPP_FILE_KEY_INITIAL_TABLES;
pub const FILE_KEY_PREPARATION_BASE: [u8; 255] = ADI_DATA_TABLES_HPP_FILE_KEY_PREPARATION_BASE;
pub const FILE_KEY_INPUT_TO_HASH_MASK: [u8; 16] =
    ADI_DATA_TABLES_HPP_FILE_KEY_INPUT_TO_HASH_MASK;
pub const FILE_KEY_REDUCTION_TO_HASH_MASK: [u8; 16] =
    ADI_DATA_TABLES_HPP_FILE_KEY_REDUCTION_TO_HASH_MASK;

pub const STATE_SIZE: usize = 319;
pub const TABLE_SIZE: usize = 128;

fn byte(value: i64) -> i64 {
    value & 0xFF
}

fn cube(value: i64) -> i64 {
    (value * value * value) & 0xFF
}

fn rotl8(value: i64, shift: i64) -> i64 {
    let v = value & 0xFF;
    let s = shift & 7;
    ((v << s) | (v >> ((8 - shift) & 7))) & 0xFF
}

fn maj(a: i64, b: i64, c: i64) -> i64 {
    (a & b) | (c & (a | b))
}

fn mux(s: i64, t: i64, f: i64) -> i64 {
    (s & t) | ((s ^ 0xFF) & f)
}

fn wrapped(step: usize, offset: usize, size: usize) -> usize {
    (((step as u32).wrapping_sub(offset as u32)) % size as u32) as usize
}

/// Initialize the 255-byte file-key preparation buffer.
pub fn prepare_file_key_buffer(
    hardware_digest: &[u8],
    prefix: &[u8],
    binding_word: Option<u32>,
) -> Result<Vec<u8>> {
    if hardware_digest.len() != 20 {
        return Err(Error::new("hardware digest must be 20 bytes"));
    }
    if prefix.len() > 227 {
        return Err(Error::new(
            "file-key prefix exceeds the prepared buffer capacity",
        ));
    }
    let mut prepared = FILE_KEY_PREPARATION_BASE.to_vec();
    for (index, value) in hardware_digest.iter().enumerate() {
        prepared[index] ^= value;
    }
    for (index, value) in prefix.iter().enumerate() {
        prepared[20 + index] ^= value;
    }
    if let Some(word) = binding_word {
        let binding = word.wrapping_mul(0x01000193).wrapping_add(0x5FD5F5E1);
        for index in 0..4 {
            prepared[index] ^= ((binding >> (24 - 8 * index)) & 0xFF) as u8;
        }
    }
    Ok(prepared)
}

/// Return the truncated file-key diffusion input slice.
pub fn prepare_file_key_input(
    hardware_digest: &[u8],
    prefix: &[u8],
    binding_word: Option<u32>,
) -> Result<Vec<u8>> {
    let prepared = prepare_file_key_buffer(hardware_digest, prefix, binding_word)?;
    Ok(prepared[..28 + prefix.len()].to_vec())
}

/// Assemble the 255-byte masked MD5 message used to derive the bound file key.
pub fn assemble_file_key_md5_message(
    hardware_digest: &[u8],
    prefix: &[u8],
    reduced: &[u8],
    binding_word: Option<u32>,
) -> Result<Vec<u8>> {
    if reduced.len() < 16 {
        return Err(Error::new("reduced digest must be at least 16 bytes"));
    }
    let mut message = prepare_file_key_buffer(hardware_digest, prefix, binding_word)?;
    for index in 0..message.len() {
        message[index] ^= FILE_KEY_INPUT_TO_HASH_MASK[index % 16];
    }
    for index in 0..16 {
        message[index] = reduced[index] ^ FILE_KEY_REDUCTION_TO_HASH_MASK[index];
    }
    Ok(message)
}

/// Run `steps` diffusion passes in-place over the 319-byte file-key state.
pub fn mix_file_key_state(state: &mut [u8], steps: usize) -> Result<()> {
    if steps > 4 * STATE_SIZE {
        return Err(Error::new(
            "file-key diffusion step count exceeds four passes",
        ));
    }
    if state.len() != STATE_SIZE {
        return Err(Error::new("file-key state must be 319 bytes"));
    }
    for step in 0..steps {
        let slot = step % STATE_SIZE;
        let first = (state[slot] as i64) ^ rotl8(state[wrapped(step, 13, STATE_SIZE)] as i64, 3);
        let second = rotl8(state[wrapped(step, 57, STATE_SIZE)] as i64, 5);
        let third = rotl8(state[wrapped(step, 155, STATE_SIZE)] as i64, 7);
        state[slot] = byte(first + second - third) as u8;
    }
    Ok(())
}

/// Tile `data` into a 319-byte state buffer and diffuse it.
pub fn diffuse_file_key_input(data: &[u8]) -> Result<Vec<u8>> {
    if data.is_empty() {
        return Err(Error::new("file-key diffusion needs a nonempty input"));
    }
    let size = data.len();
    let mut state: Vec<u8> = (0..STATE_SIZE).map(|index| data[index % size]).collect();
    mix_file_key_state(&mut state, 1276)?;
    Ok(state)
}

/// XOR-fold `values` cyclically into `data` in-place.
pub fn fold_file_key_bytes(data: &mut [u8], values: &[u8]) -> Result<()> {
    if data.is_empty() {
        return Err(Error::new("file-key folding needs a nonempty input"));
    }
    let size = data.len();
    for (index, value) in values.iter().enumerate() {
        data[index % size] ^= value;
    }
    Ok(())
}

/// Apply `steps` rotated XOR feedback passes over `data` in-place.
pub fn mix_file_key_input(data: &mut [u8], steps: usize) -> Result<()> {
    let size = data.len();
    if size == 0 || steps > 256 {
        return Err(Error::new(
            "invalid file-key input size or mixing step count",
        ));
    }
    for step in 0..steps {
        let slot = step % size;
        let first = rotl8(data[wrapped(step, 7, size)] as i64, 1);
        let second = rotl8(data[wrapped(step, 37, size)] as i64, 6);
        let third = rotl8(data[wrapped(step, 177, size)] as i64, 5);
        data[slot] ^= (first ^ second ^ third) as u8;
    }
    Ok(())
}

fn reduction_input(bias: &[i64; 13]) -> [u8; 16] {
    let mut out = [0u8; 16];
    out[0] = byte(bias[7] + bias[6] + 0x97) as u8;
    out[1] = 0x27;
    out[2] = byte((rotl8(bias[12], 6) ^ 0x61) + 0x87) as u8;
    out[3] = byte(bias[5] + bias[8] + 0xA9) as u8;
    out[4] = 0xD5;
    out[5] = 0x0F;
    out[6] = byte((bias[1] ^ 0x70) + 0xB9) as u8;
    out[7] = byte((bias[2] ^ 0xDA) + 0x47) as u8;
    out[8] = byte(bias[11] + 3) as u8;
    out[9] = 0x25;
    out[10] = byte(-bias[3] + 0x0E) as u8;
    out[11] = 0x23;
    out[12] = byte(-bias[0] + 0xEB) as u8;
    out[13] = byte(bias[4] + (bias[10] ^ 0x34) + 0x0B) as u8;
    out[14] = 0x93;
    out[15] = byte((bias[9] ^ 0x24) + 0xCD) as u8;
    out
}

/// Non-linear mutation; statement order is significant.
pub fn mutate_file_key_state(
    initial: &[u8; STATE_SIZE],
    tables: &[u8; TABLE_SIZE],
) -> Result<([u8; STATE_SIZE], [u8; TABLE_SIZE], [u8; 16])> {
    let mut st = *initial;
    let mut out = *tables;
    let src = |i: usize| tables[i] as i64;
    let ini = |i: usize| initial[i] as i64;
    let fx = |i: usize| FILE_KEY_FIXED_TABLE[i] as i64;

    let state_94_mask = out[((ini(52) & 0x3F) as usize) + 0x40] as i64;
    let selected_bits = ((src(33) & 0x8A) ^ 0x73) ^ ((out[(ini(40) & 0x3F) as usize] as i64) & 0x75);
    let t1 = (((src(36) & selected_bits) & state_94_mask) ^ 0x23)
        ^ ((src(36) & selected_bits) & 0x20);
    let t2 = t1 ^ ((src(36) & state_94_mask) & 0x58);
    let t3 = t2 ^ (selected_bits & 0x0B);
    st[94] = byte(ini(94) - t3) as u8;
    st[64] = ((ini(64) ^ 0x22) ^ (fx((ini(85) & 0x3F) as usize) & 0x0A)) as u8;
    let bias_2_lookup = out[(ini(157) & 0x3F) as usize] as i64;
    let bias_6_lookup = out[(ini(104) & 0x3F) as usize] as i64;
    out[8] = 0xFC;
    st[175] = byte(ini(175) - ini(52)) as u8;
    let bias_1_lookup = out[((ini(44) & 0x3F) as usize) + 0x40] as i64;
    st[100] = byte(ini(100) + 0xFD) as u8;
    out[67] = byte((out[(ini(17) & 0x3F) as usize] as i64) + src(67)) as u8;
    let x = ((src(96) & 0x8C) ^ 0x43) ^ (fx((ini(57) & 0x3F) as usize) & 0x73);
    st[101] = byte(ini(101) - (x / 3)) as u8;
    let state_249_lookup = fx((ini(217) & 0x3F) as usize);
    let y = ((ini(7) >> 1) | ((state_249_lookup & 0x36) ^ 6))
        | (((src(79) & state_249_lookup) & 0xC9) ^ (src(79) & 0x77));
    st[249] = byte(ini(249) - y) as u8;
    st[30] = (ini(30) ^ 0x58) as u8;
    st[215] = cube(((out[(ini(241) & 0x3F) as usize] as i64) & 0xC8) | (src(64) & 0x37)) as u8;
    let cubed_bits = cube(((ini(21) ^ 0x73) & (ini(109) ^ 0x73)) ^ 0x73);
    out[127] = out[((-cubed_bits) & 0x3F) as usize];
    let table_62_lookup = out[(ini(13) & 0x3F) as usize] as i64;
    out[62] = byte(
        (((table_62_lookup & 0x2C) << (cube(ini(146)) & 7)) & 0xFF)
            ^ ((table_62_lookup & 0x2C) >> ((-cube(ini(146))) & 7)),
    ) as u8;
    let table_11_shift = out[((ini(220) & 0x3F) as usize) + 0x40] as i64;
    let majority_bits = maj(src(74), ini(131), src(81));
    out[11] = byte(
        src(11)
            + ((majority_bits << ((-table_11_shift) & 7))
                ^ (majority_bits >> (table_11_shift & 7))),
    ) as u8;
    let state_67_shift = out[((ini(27) & 0x3F) as usize) + 0x40] as i64;
    let shift_bits = (ini(10) >> 1) << ((-(state_67_shift * state_67_shift)) & 7);
    let shift_bits2 = (ini(10) >> 1) >> ((state_67_shift * state_67_shift) & 5);
    st[67] = byte(ini(67) - (shift_bits ^ shift_bits2)) as u8;
    st[195] = byte(ini(195) + ((fx((ini(136) & 0x3F) as usize) & 0xAC) ^ 0x16)) as u8;
    let bias_4_lookup = out[(ini(182) & 0x3F) as usize] as i64;
    let table_104_left = out[(ini(196) & 0x3F) as usize] as i64;
    let table_104_right = out[((ini(21) & 0x3F) as usize) + 0x40] as i64;
    out[104] = byte(
        src(104)
            + ((out[((ini(127) & 0x3F) as usize) + 0x40] as i64)
                - maj(table_104_left, table_104_right, 0x49)),
    ) as u8;
    out[50] = (((ini(140) & (out[((ini(65) & 0x3F) as usize) + 0x40] as i64)) & 2)
        ^ (ini(140) & 0x24)) as u8;
    st[151] = 0;
    out[2] = (((ini(134) & 0x89) | 0x74) / 5) as u8;
    let out11_term = ((src(20) / 3) & 0x4D)
        ^ ((((out[(ini(39) & 0x3F) as usize] as i64) ^ 0x40) + 0x32) & 0x32);
    out[11] = byte((out[11] as i64) + out11_term) as u8;
    st[237] = byte(ini(237) + (fx((ini(201) & 0x3F) as usize) ^ 0xB8)) as u8;
    let bias_0_lookup = out[((ini(120) & 0x3F) as usize) + 0x40] as i64;
    out[16] = byte(
        src(16)
            + ((((ini(208) + 0x2B) & ((out[8] as i64) ^ 0xFF))
                | ((out[8] as i64)
                    & ((out[((bias_4_lookup + 0x0D) & 0x3F) as usize] as i64) >> 1)))),
    ) as u8;
    let table_75_lookup = out[((ini(162) & 0x3F) as usize) + 0x40] as i64;
    out[75] = byte(
        src(75) ^ ((((src(4) ^ 0x7F) & (table_75_lookup ^ 0x7F)) ^ 0x7E) >> 1),
    ) as u8;
    out[37] = byte(
        ((((out[(ini(65) & 0x3F) as usize] as i64) + 0x31) & 0xFF) ^ 0x31)
            ^ (src(37) ^ 0x23),
    ) as u8;
    out[117] = byte(-ini(103) + src(117)) as u8;
    st[227] = byte(
        ini(227) + ((out[((ini(173) & 0x3F) as usize) + 0x40] as i64) * 0xFE),
    ) as u8;
    let scaled_lookup = (fx((ini(56) & 0x3F) as usize) ^ 0xA1) / 3;
    out[64] = byte(
        (out[((scaled_lookup & 0x3F) as usize) + 0x40] as i64) ^ src(64),
    ) as u8;
    out[31] = byte(src(31) - (ini(26) * ini(26))) as u8;
    let table_39_lookup = out[(ini(136) & 0x3F) as usize] as i64;
    let table_39_bits = maj(src(66), src(59), table_39_lookup);
    out[39] = byte(
        (((src(55) >> 1) & table_39_bits) | ((src(55) >> 1) & 0x3D))
            | (table_39_bits & 0xBD),
    ) as u8;
    let shifted_bits = ((ini(92) ^ 0x8A) & (src(103) ^ 0xFF)) ^ 0x8A;
    let x155 = ini(155) / 5;
    out[76] = byte(
        src(76)
            - ((shifted_bits << (x155 & 7)) ^ (shifted_bits >> ((-x155) & 7))),
    ) as u8;
    out[26] = (src(26) ^ 0xFD) as u8;
    out[24] = byte(
        src(24) + (((src(47) * src(47)) * 0x53) + (src(47) * 0x80)),
    ) as u8;
    let bias_11_lookup = out[(ini(116) & 0x3F) as usize] as i64;
    st[96] = byte(
        ((out[((ini(85) & 0x3F) as usize) + 0x40] as i64) * 0xFE) + 0xFF,
    ) as u8;
    let state_39_bits = (ini(39) >> 1) & 0x33;
    let idx_54 = ((state_39_bits + 0x26) & 0x3F) as usize;
    out[54] = byte(
        (((out[idx_54] as i64) & fx((ini(33) & 0x3F) as usize)) ^ src(54))
            ^ ((out[idx_54] as i64) & 0x47),
    ) as u8;
    let table_52_left = out[((ini(239) & 0x3F) as usize) + 0x40] as i64;
    let bias_9_lookup = out[((ini(105) & 0x3F) as usize) + 0x40] as i64;
    out[122] = ((ini(142) & 0x80) | (mux(src(35), ini(221), src(20)) & 0x7F)) as u8;
    st[44] = byte(
        ini(44) ^ ((((out[(ini(171) & 0x3F) as usize] as i64) / 5 + ini(24)) & 0xFF)),
    ) as u8;
    out[104] = byte(
        ((ini(137) >> 1) & 0x5F) ^ ((src(10) & 0x20) ^ (out[104] as i64)),
    ) as u8;
    out[25] = byte(
        src(25) ^ (((((st[67] as i64) & 0x4F) | 0x20) * 3) & 0xFF),
    ) as u8;
    out[51] = 0xB5;
    out[100] = (src(100) ^ 0xBD) as u8;
    st[188] = byte(
        (src(81) & 0xA1)
            + ini(188)
            + (((out[(ini(37) & 0x3F) as usize] as i64) & 0x5E) ^ 0x0E),
    ) as u8;
    let table_38_lookup = fx((ini(193) & 0x3F) as usize);
    out[38] = byte(
        src(38) - maj(ini(61), src(84), table_38_lookup ^ 0x47),
    ) as u8;
    let table_52_right = out[(ini(159) & 0x3F) as usize] as i64;
    let table_52_or = ini(148) | table_52_left;
    out[52] = byte(
        src(52)
            ^ (0x20
                | ((table_52_or | table_52_right) & 2)
                | (table_52_right & (((table_52_or ^ 0xFF) & 4) | 0x11))),
    ) as u8;
    let state_39_bias = (state_39_bits + 0x66) & 0xFF;
    let table_28_bits = maj(src(97), ini(116), src(30));
    let shifted_bias = state_39_bias >> 1;
    out[28] = maj(out[2] as i64, shifted_bias, table_28_bits) as u8;
    let table_35_lookup = out[((ini(41) & 0x3F) as usize) + 0x40] as i64;
    let bias_12_lookup = out[(((st[188] as i64) & 0x3F) as usize) + 0x40] as i64;
    let table_35_bits = maj(ini(247), src(96), table_35_lookup);
    let shifted_table = ((src(111) << (ini(4) & 7)) & 0xFF)
        ^ (src(111) >> ((-ini(4)) & 7));
    out[35] = byte(
        src(35) + maj(out[62] as i64, shifted_table, table_35_bits),
    ) as u8;
    let square_input = ((src(53) ^ 0x23) & (src(123) ^ 0xFF)) ^ 0x23;
    out[20] = byte(square_input * square_input) as u8;
    out[42] = byte(
        src(42) + (src(3) + (0xF6 - (src(125) & 0x25))),
    ) as u8;
    let bias_bits = maj(src(81), src(73), bias_0_lookup);
    let shifted_constant = ((0x37 << (src(3) & 7)) & 0xFF)
        ^ (0x37 >> ((-src(3)) & 7));
    let reduced = reduction_input(&[
        ((src(117) ^ 0x4F) & (bias_bits ^ 0x4F)) ^ 0x4F,
        bias_1_lookup / 5,
        (ini(125) & 0xC9) ^ (((bias_2_lookup + 2) & 0xFF) ^ 0xFD),
        cubed_bits ^ 0x80,
        (bias_4_lookup + 0x1A) & 0xFF,
        (scaled_lookup + 0x6F) & 0xFF,
        ((((src(68) & 0x9F) ^ 0x3E) & (bias_6_lookup * bias_6_lookup)) ^ 0x4B),
        ((src(82) ^ 0x2D) & (shifted_constant ^ 0x2D)) ^ 0x2D,
        state_39_bias,
        ((((ini(148) | table_52_left) & 0xC6) ^ 0x24) ^ (bias_9_lookup & 0x20)),
        fx((ini(239) & 0x3F) as usize) ^ 0x73,
        ((((ini(69) & 0x55) | 0x22) * (bias_11_lookup ^ 0xFF)) & 0xFF),
        bias_12_lookup ^ 0x73,
    ]);
    Ok((st, out, reduced))
}

/// Derive the 16-byte bound state-file first-stage MD5 digest.
pub fn derive_file_key_digest(
    hardware_digest: &[u8],
    prefix: &[u8],
    binding_word: Option<u32>,
) -> Result<[u8; 16]> {
    let prepared = prepare_file_key_input(hardware_digest, prefix, binding_word)?;
    let state = diffuse_file_key_input(&prepared)?;
    let state_array: [u8; STATE_SIZE] = state.try_into().unwrap();
    let (state, tables, reduced) =
        mutate_file_key_state(&state_array, &FILE_KEY_INITIAL_TABLES)?;
    let mut reduced = reduced.to_vec();
    fold_file_key_bytes(&mut reduced, &tables[..64])?;
    fold_file_key_bytes(&mut reduced, &tables[64..])?;
    fold_file_key_bytes(&mut reduced, &state)?;
    mix_file_key_input(&mut reduced, 256)?;
    let message = assemble_file_key_md5_message(
        hardware_digest,
        prefix,
        &reduced,
        binding_word,
    )?;
    Ok(md5(&message))
}
