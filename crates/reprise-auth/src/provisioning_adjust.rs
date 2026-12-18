//! Generated state-adjustment transforms for provisioning hardware seed mixing.
//!
//! Rust port of hiro/auth/provisioning_adjust.py (AGPL-3.0, reimplemented).

use crate::tables::{ADI_PROVISIONING_MIXER_CPP_WORKING_BASE, ADI_PROVISIONING_SEED_CPP_WORKING_BASE};

fn rotl(value: u8, count: u8) -> u8 {
    value.rotate_left((count & 7) as u32)
}

fn neg_and7(value: u8) -> u32 {
    ((-(value as i64)) & 7) as u32
}

fn cube(value: u8) -> u8 {
    (value as u32 * value as u32 * value as u32) as u8
}

fn maj(a: u8, b: u8, c: u8) -> u8 {
    (a & b) | (c & (a | b))
}

fn mux(s: u8, t: u8, f: u8) -> u8 {
    (s & t) | ((s ^ 0xFF) & f)
}

/// Apply the non-linear provisioning seed adjustment step over `state` and `output`.
pub fn adjust_hardware_seed(state: &[u8], output: &mut [u8], parameters: &[u8; 128]) -> [u8; 384] {
    let initial = state;
    let mut state = [0u8; 384];
    state.copy_from_slice(initial);
    let mut working = ADI_PROVISIONING_SEED_CPP_WORKING_BASE;
    let mut local = [0u8; 64];
    let mut fixed = [0u8; 64];
    for index in 0..64 {
        local[index] = parameters[64 + index] ^ 0x78;
        fixed[index] = parameters[index].wrapping_add(0xE9);
    }
    let table_26_lookup = fixed[(initial[90] & 0x3F) as usize];
    working[26] = (((initial[75] as u32 * table_26_lookup as u32) >> 1) & 0xFF) as u8;
    state[197] = initial[69].wrapping_add(initial[197]);
    working[40] = initial[231] ^ 0xF3;
    state[239] = initial[239].wrapping_add(0xE1);
    let state_bits = (initial[153] & 0x1A) | (initial[194] & 0xE4);
    local[23] = state_bits >> 1;
    local[6] = 0x28;
    let table_5_lookup = working[(initial[153] & 0x3F) as usize];
    working[5] = (0x55u32.wrapping_sub((table_5_lookup & 0x18) as u32) & 0xFF) as u8;
    local[5] = (((fixed[(initial[17] & 0x3F) as usize] as u32 / 5) * 2) & 0xFF) as u8;
    let shifted_constant = (((0x77u32 << (initial[230] & 7)) & 0xFF)
        ^ (0x77u32 >> neg_and7(initial[230]))) as u8;
    working[11] = shifted_constant & 0x10;
    let table_22_shift = working[(initial[112] & 0x3F) as usize];
    state[64] = working[(initial[103] & 0x3F) as usize].wrapping_add(initial[64]);
    state[11] = initial[121] >> 1;
    working[32] = 0xE5;
    working[52] = 0xFE;
    let table_45_lookup = working[(initial[59] & 0x3F) as usize];
    let shifted_lookup = (((((local[(initial[51] & 0x3F) as usize] as u32 & 0x90) | 0x2A)
        >> ((table_22_shift as u32 & 2) | 1))
        ^ ((table_22_shift as u32) << 5 & 0x40)) & 0xFF) as u8;
    local[22] = shifted_lookup.wrapping_add(0x62);
    working[45] = (0x9Bu32.wrapping_sub(((table_45_lookup >> 1) & 0x1C) as u32) & 0xFF) as u8;
    working[53] = 0x5E;
    local[12] = 0x84;
    let output_8_lookup = local[(initial[75] & 0x3F) as usize];
    let table_2_left = fixed[(initial[198] & 0x3F) as usize];
    let table_2_right = fixed[(initial[163] & 0x3F) as usize];
    working[2] = (((((table_2_left | table_2_right) & 0xC8)
        | ((table_2_left & table_2_right) & 0x04)
        | (initial[65] & 0x33)) as u32
        + 0x7C) & 0xFF) as u8;
    state[81] = state[239].wrapping_mul(2).wrapping_add(0xA4);
    let difference_right = working[(initial[83] & 0x3F) as usize];
    working[41] = ((((state[64] ^ 0xFF) as u32 * (initial[151] ^ 0x2D) as u32) & 0xFF) as u8)
        ^ 0xA1;
    let state_192_shift = working[(initial[158] & 0x3F) as usize];
    state[192] = initial[192]
        ^ ((((0x50u32 << (state_192_shift & 7)) & 0xFF)
            ^ (0x50u32 >> neg_and7(state_192_shift))) as u8);
    let combined_left = working[(initial[191] & 0x3F) as usize];
    let combined_right = fixed[(initial[175] & 0x3F) as usize];
    state[76] = 0x42;
    working[49] = 0xC3;
    let subtract_131 = (fixed[(initial[160] & 0x3F) as usize] as i64 / 3) & 0x76;
    state[131] = ((initial[131] as i64 - subtract_131) & 0xFF) as u8;
    let state_10_lookup = local[(initial[210] & 0x3F) as usize];
    state[10] = initial[10].wrapping_add((state_10_lookup & 0xCA).wrapping_add(6));
    let table_22_value =
        ((working[(initial[72] & 0x3F) as usize] & initial[139]) & 0xA7) ^ (initial[139] & 0x85);
    working[22] = 0xE6u32.wrapping_sub(table_22_value as u32) as u8;
    let lookup_difference = ((((-(local[(initial[130] & 0x3F) as usize] as i64))
        + difference_right as i64)
        & 0xFF) | 8) as u8;
    let lookup_bias = 0xF3u8.wrapping_sub(lookup_difference);
    let local_14 = 0xDAu32.wrapping_sub(
        ((((fixed[(lookup_bias & 0x3F) as usize] ^ 0x94) & (working[11] ^ 0xFF)) ^ 0x94)) as u32,
    ) as u8;
    local[14] = local[(initial[48] & 0x3F) as usize].wrapping_add(local_14);
    let combined_lookups = ((combined_left ^ 0x7D) & (combined_right ^ 0x7D)) ^ 0x7D;
    let folded_bits = rotl(combined_lookups, 1);
    working[51] = folded_bits ^ 0xC1;
    let output_9_shift = local[(initial[146] & 0x3F) as usize];
    let square_lookup = working[(initial[247] & 0x3F) as usize];
    working[32] ^= ((initial[203] & 0xE1) as u32 + 0xDA) as u8;
    let output_21_lookup = local[(initial[211] & 0x3F) as usize];
    let state_77_left = fixed[(initial[180] & 0x3F) as usize];
    let state_77_right = fixed[(initial[194] & 0x3F) as usize];
    let state_77_bits = (initial[23] | state_77_left) & 0xB9;
    state[77] = maj(
        (initial[23] & state_77_left) | state_77_bits,
        state_77_right.wrapping_mul(3),
        0x75,
    );
    working[57] = (lookup_difference as u32 + 0xBA & 0xFF) as u8;
    local[53] = initial[238];
    local[41] = cube(fixed[(lookup_bias & 0x3F) as usize] & 0x63);
    working[29] = 0x9Cu8.wrapping_sub(initial[207]);
    local[49] = ((initial[115] & 0x75) ^ 0x9C) ^ (fixed[(initial[113] & 0x3F) as usize] & 0x8A);
    let table_36_mask = local[(initial[242] & 0x3F) as usize];
    working[36] = (fixed[(working[(initial[185] & 0x3F) as usize] & 0x3F) as usize] ^ 0xC5)
        ^ (table_36_mask & 0x7A);
    local[46] = ((((((0xF6u32 << neg_and7(initial[128])) & 0xFF)
        ^ (0xF6u32 >> (initial[128] & 7)))
        & 0x1C)
        ^ 0x4B) & 0xFF) as u8;
    local[48] = 0xD4;
    let table_10_lookup = working[(initial[166] & 0x3F) as usize];
    working[10] = (table_10_lookup & 0xF6) ^ 0xD8;
    let square_input = ((local[6] ^ 0xFF) & (square_lookup ^ 0x69)) ^ 0x69;
    let squared_lookup = square_input.wrapping_mul(square_input);
    let table_34_mask = working[(initial[147] & 0x3F) as usize];
    working[34] = working[((squared_lookup & 0x3F) ^ 0x0B) as usize].wrapping_add(
        (((((initial[53] ^ 0x33) & (table_34_mask ^ 0x33)) ^ 0x33) as u32 + 0xD5) & 0xFF) as u8,
    );
    let state_163_right = local[(initial[56] & 0x3F) as usize];
    let square_adjustment = squared_lookup ^ 0xCB;
    state[163] = initial[163].wrapping_sub(
        (((working[(initial[143] & 0x3F) as usize] as u32 * 3) & 0x26) as u8)
            | (mux(
                square_adjustment,
                local[(initial[116] & 0x3F) as usize],
                state_163_right,
            ) & 0xD9),
    );
    local[8] = 0x2F;
    let table_7_lookup = fixed[(state[76] & 0x3F) as usize];
    working[7] = 0xA8u8.wrapping_sub(maj(working[51], table_7_lookup, 0x18));
    working[2] = (lookup_bias | 0xC3) / 5;
    working[23] = 0x1A;
    let output_0_lookup = fixed[(initial[130] & 0x3F) as usize];
    let table_11_left = local[(initial[32] & 0x3F) as usize];
    let table_11_right = fixed[(state[10] & 0x3F) as usize];
    working[11] = initial[237] & maj(table_11_left, table_11_right, 0xDE);
    let table_32_value = ((initial[111] as u32 / 5) & (folded_bits as u32 ^ 0x3E)) as u8;
    state[32] = initial[32].wrapping_sub(table_32_value | (working[51] & 0x19));
    let output_delta = (initial[180] & 0xC3) | 0x10;
    let masked = (output_0_lookup & 0x88) | 0x17;
    let adjustments: [u8; 32] = [
        (0xE7u32.wrapping_sub(masked as u32 * masked as u32) & 0xFF) as u8,
        0x78,
        0xDD,
        0x6F,
        0x79,
        0xB2,
        0xB3u8.wrapping_sub(lookup_difference),
        0x88,
        (((shifted_constant & 0x92) as u32
            + (0x1Du32.wrapping_sub(maj(
                (output_8_lookup as u32 + 0xCF) as u8,
                output_delta,
                0x2D,
            ) as u32) & 0xFF))
            & 0xFF) as u8,
        ((((fixed[(initial[127] & 0x3F) as usize] as u32) << ((output_9_shift as u32 + 6) & 7))
            & 0xFF)
            ^ ((fixed[(initial[127] & 0x3F) as usize] as u32)
                >> (((2i64 - output_9_shift as i64) & 7) as u32))) as u8,
        0xA7,
        square_adjustment,
        0x3F,
        0x41,
        0xB9,
        6,
        0xE0,
        0xBB,
        working[51],
        0xB1,
        0x63,
        (fixed[(initial[187] & 0x3F) as usize] as u32 + ((output_21_lookup & 0x61) as u32 + 0xC8)
            & 0xFF) as u8,
        0xC3,
        0x3B,
        0x7D,
        shifted_lookup.wrapping_add(0x62),
        0xC3,
        0xD3,
        0xA5,
        0x93,
        0x94,
        0xDE,
    ];
    let size = output.len();
    for (index, value) in adjustments.iter().enumerate() {
        let slot = index % size;
        output[slot] = output[slot].wrapping_add(*value);
    }
    for index in 0..64 {
        let slot = index % size;
        output[slot] ^= working[index] ^ local[index];
    }
    state
}

/// Apply the non-linear provisioning mixer adjustment step over `state` and `output`.
pub fn adjust_hardware_mixer(state: &[u8], output: &mut [u8], parameters: &[u8; 128]) -> [u8; 384] {
    let initial = state;
    let mut state = [0u8; 384];
    state.copy_from_slice(initial);
    let mut working = ADI_PROVISIONING_MIXER_CPP_WORKING_BASE;
    let mut local = [0u8; 64];
    let mut fixed = [0u8; 64];
    for index in 0..64 {
        local[index] = parameters[64 + index] ^ 0x7D;
        fixed[index] = parameters[index].wrapping_add(0xBA);
    }
    working[26] = initial[54] ^ 0x73;
    working[40] = 0xFA;
    local[25] = 0x4B;
    local[47] = ((0x13u32.wrapping_sub((local[(initial[144] & 0x3F) as usize] & 0xEE) as u32)
        & 0xFF) as u8)
        ^ 0xCA;
    local[58] = 0xE8u8.wrapping_sub(initial[97]);
    state[227] = initial[63];
    local[26] = (0xB1u32.wrapping_sub((initial[148] as u32 + 0x6B) & 0xED) & 0xFF) as u8;
    state[34] = working[(initial[28] & 0x3F) as usize].wrapping_add(initial[34].wrapping_add(0x4B));
    local[8] = (fixed[(initial[41] & 0x3F) as usize] & 0x12) ^ 0x12;
    let rotation_source = fixed[(initial[191] & 0x3F) as usize];
    let table_2_left = working[(initial[103] & 0x3F) as usize];
    let table_2_right = working[(initial[24] & 0x3F) as usize];
    working[2] = maj(
        (initial[80] as u32 * table_2_left as u32) as u8,
        (table_2_right as u32 * 0x9A) as u8,
        0x76,
    );
    state[199] = initial[199].wrapping_add(
        (-((initial[178] & 0xA5) as i64) + (-(((initial[114] as u32 * 3) & 0x5A) as i64))) as u8,
    );
    working[38] = fixed[(initial[29] & 0x3F) as usize].wrapping_add(0x41);
    state[95] = initial[95].wrapping_sub(local[(initial[5] & 0x3F) as usize]);
    working[15] = ((working[(initial[52] & 0x3F) as usize] as u32 * 2)
        + 0xEBu32.wrapping_sub(cube(initial[54]) as u32)) as u8;
    working[10] = initial[148].wrapping_add(0xCD);
    working[50] = 0x42;
    let table_11_lookup = working[(initial[184] & 0x3F) as usize];
    let table_11_shift = working[(initial[65] & 0x3F) as usize];
    local[14] = (((local[58] | 0x92) as u32 * (local[58] | 0x92) as u32 + 0x26) & 0xFF) as u8;
    local[28] = ((((-(initial[51] as i64))
        + (initial[158] & local[(initial[37] & 0x3F) as usize]) as i64)
        & 0xFF) as u8)
        ^ 0xAD;
    local[11] = (((((table_11_lookup & 0x81) as u32) << ((table_11_shift & 4) ^ 5)) & 0xFF)
        ^ ((table_11_lookup & 0x81) as u32 >> ((table_11_shift & 4) | 3))) as u8;
    let output_2_shift = working[(initial[109] & 0x3F) as usize];
    let majority_left = fixed[(initial[245] & 0x3F) as usize];
    let majority_right = fixed[(initial[45] & 0x3F) as usize];
    local[62] = (initial[69] & 0x10) ^ (((initial[112] as u32) << 1 & 0x6C) as u8 ^ 0x6B);
    let rotated_bits = ((initial[162] & rotl(rotation_source, 7))
        | ((initial[162] | ((rotation_source >> 1) ^ 0x64)) & 0x18))
        ^ 0x63;
    working[42] = 0x96;
    state[24] = ((fixed[(rotated_bits & 0x3F) as usize] & 0x32) ^ 0x6D)
        ^ (local[(initial[24] & 0x3F) as usize] & 0x47);
    let state_95_bits = (((initial[95] & 0x16) ^ 0x31) as u32 + 0x63) as u8;
    working[3] = (state_95_bits & 0x8A) | 0x64;
    let combined_left = local[(initial[74] & 0x3F) as usize];
    let cubed_bits = cube(((initial[200] ^ 0x7F) & (state_95_bits ^ 0xFF)) ^ 0xFF);
    let combined_right = local[((0x16u32.wrapping_sub(cubed_bits as u32) & 0x3F)) as usize];
    local[40] = cube((initial[245] & 0x18) | 0x63).wrapping_add(0xAE);
    state[174] = ((-(fixed[(working[(initial[92] & 0x3F) as usize] & 0x3F) as usize] as i64))
        + ((-(fixed[(initial[6] & 0x3F) as usize] as i64)) + initial[174] as i64)) as u8;
    let state_103_lookup = working[(initial[59] & 0x3F) as usize];
    let majority_bits = maj(majority_left, majority_right, state_95_bits);
    let table_bits = ((local[26] ^ 0x99) & (majority_bits ^ 0x99)) ^ 0x27;
    let selected_bits = ((state_103_lookup ^ 0x2C) & (table_bits ^ 0x2C)) ^ 0x2C;
    let shift_source = (initial[21] | fixed[(state[34] & 0x3F) as usize]) as u32;
    state[103] = initial[103]
        ^ (((((selected_bits as u32) << (shift_source & 7)) & 0xFF)
            ^ ((selected_bits as u32) >> (((0u32.wrapping_sub(shift_source)) & 7)))) as u8);
    working[60] = 0x9B;
    let state_23_bits = (initial[45] & 0xF4) ^ ((fixed[(initial[173] & 0x3F) as usize] as u32 / 3) as u8 & 9);
    state[23] = state_23_bits ^ 2;
    let shifted_lookup = ((((fixed[8] as u32) << neg_and7(initial[120])) & 0xFF)
        ^ (fixed[8] as u32 >> (initial[120] & 7))) as u8;
    let scaled_bits = ((((rotated_bits as u32 * 3) & 0x3D) + rotated_bits as u32) & 0xFF) as u8;
    state[235] = initial[235] ^ maj(scaled_bits, shifted_lookup, 0xDE);
    working[15] = working[15].wrapping_add(0x32);
    working[53] = (((working[38] & 0x1C) ^ 0x1C)
        | ((0u32.wrapping_sub(cubed_bits as u32).wrapping_add(0x96) & working[38] as u32) as u8))
        ^ 0x13;
    state[126] = initial[126] ^ (((local[(initial[74] & 0x3F) as usize] as u32 * 3 + 0xB1) & 0xFF) as u8);
    state[224] = 0xEE;
    state[253] = initial[146];
    let table_36_left = local[(state[235] & 0x3F) as usize];
    state[10] = initial[10].wrapping_add(0x7D);
    working[36] = ((initial[99] as u32 * 2) as u8)
        ^ (((table_36_left & 0x0F) ^ 0xE1) ^ (working[(initial[111] & 0x3F) as usize] & 0xF0));
    let output_30_left = working[(initial[9] & 0x3F) as usize];
    let output_30_right = local[(initial[168] & 0x3F) as usize];
    let combined_lookups = ((combined_left ^ 0x2D) & (combined_right ^ 0x2D)) ^ 0x2C;
    let lookup_index = (combined_lookups >> 1) ^ 6;
    working[13] = 0x0A;
    let table_2_mask = local[(initial[53] & 0x3F) as usize];
    let table_2_bits = fixed[(initial[105] & 0x3F) as usize] | 0x48;
    working[2] = ((table_2_bits ^ 0xE8) & (table_2_mask ^ 0x17)) ^ 0xE8;
    let product = local[(initial[22] & 0x3F) as usize] as u32
        * fixed[(initial[165] & 0x3F) as usize] as u32;
    working[55] = (product * product) as u8;
    let output_7_lookup = fixed[(working[(initial[62] & 0x3F) as usize] & 0x3F) as usize];
    state[252] = initial[252] ^ 0x5C;
    working[51] = ((initial[210] as u32
        | (local[58].wrapping_add(local[((output_7_lookup as u32 / 5) ^ 0x34) as usize]) as u32))
        .wrapping_add(0xFA)
        & 0xFF) as u8;
    state[33] = initial[33].wrapping_sub(
        (((working[(initial[249] & 0x3F) as usize] as u32 * 0xA1) >> 1) & 0xFF) as u8,
    );
    local[27] = (((initial[217] as u32 * initial[217] as u32) + 0xDC) & 0xFF) as u8;
    state[172] = (initial[172] ^ 0xD5) ^ (initial[40] & 0x51);
    working[56] = (((((initial[106] & lookup_index) ^ 0x83)
        ^ ((initial[22] & lookup_index) & 0x24))
        ^ (initial[106] & 0x18))
        ^ (initial[22] & 0x24))
        ^ (lookup_index & 0x8B);
    let table_32_lookup = fixed[(initial[181] & 0x3F) as usize];
    working[32] = (((((local[(initial[130] & 0x3F) as usize] & 0x32)
        | (fixed[(initial[213] & 0x3F) as usize] & 0xCD))
        & ((((local[8] ^ 0xBA) as u32 & (table_32_lookup as u32 ^ 0xBA)) ^ 0xBA) as u8))
        as u32
        + 0xE8)
        & 0xFF) as u8;
    local[1] = local[(initial[35] & 0x3F) as usize] ^ 0x3C;
    let adj_2_source = ((fixed[(initial[254] & 0x3F) as usize] as u32 * 3) & 0xFF) as u8;
    let adjustments: [u8; 32] = [
        lookup_index ^ 0xE7,
        0x46,
        ((((adj_2_source as u32) << (output_2_shift & 7)) & 0xFF)
            ^ (adj_2_source as u32 >> neg_and7(output_2_shift))) as u8,
        0xFA,
        0x0F,
        0x2C,
        0x0C,
        ((output_7_lookup as u32 / 5) ^ 0x74) as u8,
        0x26,
        fixed[(initial[136] & 0x3F) as usize].wrapping_add(0x25),
        0xBC,
        0x6B,
        0x48,
        state_95_bits,
        0x48,
        0xA1,
        0xD0,
        scaled_bits,
        ((((working[(initial[165] & 0x3F) as usize] as u32) << 1) & 0xA0)
            ^ ((local[(initial[85] & 0x3F) as usize] & 0x5E) as u32)) as u8,
        0x3A,
        table_bits,
        0x7B,
        0x6B,
        0x96u8.wrapping_sub(cubed_bits),
        0xEE,
        0x42,
        0x77,
        initial[105],
        0xFA,
        2,
        ((output_30_left & output_30_right) & 0x80) | ((output_30_left | output_30_right) & 0x56),
        0x67,
    ];
    let size = output.len();
    for (index, value) in adjustments.iter().enumerate() {
        let slot = index % size;
        output[slot] = output[slot].wrapping_add(*value);
    }
    for index in 0..64 {
        let slot = index % size;
        output[slot] ^= working[index] ^ local[index];
    }
    state
}
