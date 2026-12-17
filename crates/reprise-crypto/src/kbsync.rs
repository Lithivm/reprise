//! kbsync packet generation (164B, header 00040004).
//!
//! Rust port of hiro/kbsync.py (AGPL-3.0, reimplemented).

use rand::RngCore;

use crate::aescrypto::{
    aes128_cbc_decrypt_nopad, aes128_cbc_encrypt_nopad, aes128_ecb_encrypt_block,
};
use crate::sbsync::{constant_time_eq, hmac_sha1};
use crate::{Error, Result};

pub const KBSYNC_HEADER: [u8; 4] = [0x00, 0x04, 0x00, 0x04];
pub const KBSYNC_LENGTH: usize = 164;
pub const CONTEXT_LENGTH: usize = 12;
pub const INNER_LENGTH: usize = 128;
pub const MAC_LENGTH: usize = 20;
pub const VALID_HARDWARE_LENGTHS: [usize; 3] = [6, 18, 20];

pub const FIXED_RECORD_MAGIC: u32 = 0x92DA105C;

const POSTHASH_INPUT_MASK: [u8; 16] = [
    0x0e, 0x14, 0x63, 0x5d, 0xc4, 0x26, 0xfc, 0xd7, 0x60, 0xc7, 0x3a, 0x14, 0xde, 0xc4, 0x16,
    0xdc,
];
const POSTHASH_KEY: [u8; 16] = [
    0x9e, 0xa3, 0x84, 0x99, 0x61, 0x02, 0x0c, 0x95, 0xfd, 0x51, 0xe2, 0x96, 0xfe, 0x1b, 0x72,
    0x0c,
];
const PACKET_IV: [u8; 16] = [
    0x93, 0x4d, 0xb6, 0x40, 0xfb, 0x20, 0x35, 0xa1, 0x35, 0xf9, 0x8d, 0xd6, 0xbb, 0xdf, 0xb2,
    0xab,
];
const MAC_KEY_MASK: [u8; 16] = [
    0x02, 0xc1, 0x40, 0xa3, 0x9e, 0xaf, 0xbd, 0x1a, 0x71, 0x1d, 0xc4, 0xa7, 0x7e, 0x3d, 0x64,
    0x5d,
];
const PREHASH_TEMPLATE: [u8; 255] = [
    0x18, 0x7c, 0x22, 0x47, 0x32, 0x92, 0xa7, 0x56, 0xc0, 0xe8, 0xe8, 0xd4, 0x96, 0x36, 0x6e,
    0xde, 0x6d, 0x0a, 0x41, 0x88, 0xf6, 0xa0, 0xe4, 0x61, 0xec, 0x3e, 0x03, 0x66, 0x13, 0xa8,
    0x91, 0x86, 0x73, 0xbf, 0x9f, 0xbd, 0x38, 0xa9, 0x86, 0x8c, 0xba, 0x42, 0x5b, 0x4c, 0xf2,
    0x3e, 0xc9, 0xe9, 0x60, 0x75, 0xf8, 0x05, 0x7d, 0xbc, 0xba, 0xff, 0x40, 0x34, 0x4b, 0x48,
    0x32, 0xe1, 0x11, 0x89, 0xad, 0xad, 0x5d, 0x15, 0x2e, 0x4d, 0x46, 0xbe, 0xe0, 0x4e, 0xed,
    0x5d, 0x2f, 0x0a, 0xf5, 0xc5, 0xcf, 0x03, 0x72, 0x59, 0x09, 0xcc, 0x7c, 0xd7, 0x53, 0x5b,
    0x28, 0x48, 0xf2, 0xca, 0x28, 0x2a, 0xdd, 0x00, 0x54, 0x33, 0x41, 0x57, 0xa9, 0xdb, 0x24,
    0xbd, 0xde, 0xf3, 0x5a, 0xe1, 0x54, 0xe4, 0x26, 0xf4, 0xb6, 0x66, 0x5c, 0xcf, 0x28, 0x76,
    0x11, 0x72, 0x9c, 0xc5, 0xe5, 0xe0, 0x33, 0x9c, 0xe5, 0xbe, 0x60, 0x67, 0xec, 0xea, 0x4c,
    0x0d, 0xd6, 0x4a, 0x87, 0xbc, 0x0a, 0x94, 0xd3, 0x6a, 0xa9, 0x95, 0xd3, 0xb8, 0x0c, 0x46,
    0x29, 0xc7, 0x89, 0x05, 0x92, 0x74, 0xec, 0x22, 0x7f, 0xce, 0x20, 0x18, 0x7d, 0xc5, 0xd0,
    0xea, 0x92, 0x0c, 0x55, 0xd4, 0xf1, 0xc4, 0x0a, 0xfb, 0x3f, 0xcc, 0x83, 0x6a, 0xce, 0xe0,
    0xa7, 0xb9, 0x7b, 0xe6, 0xb3, 0xdf, 0x72, 0x7c, 0x2c, 0x39, 0xc2, 0x25, 0x97, 0xdb, 0xb4,
    0x90, 0xe1, 0x65, 0xa8, 0x90, 0x76, 0xd7, 0xe2, 0x2d, 0x45, 0x1d, 0x71, 0x1d, 0x92, 0x5c,
    0x46, 0x97, 0xec, 0x24, 0xf2, 0x2f, 0x6d, 0xa9, 0x44, 0x8a, 0xc4, 0x4c, 0x0b, 0x94, 0x33,
    0xde, 0xf6, 0x18, 0x59, 0xcb, 0x6b, 0x15, 0xe0, 0xf8, 0x46, 0xf4, 0x3c, 0xd7, 0x71, 0x85,
    0x79, 0x5d, 0x43, 0x4c, 0x74, 0x4e, 0xf8, 0xbf, 0x82, 0xc9, 0xc7, 0x1b, 0xfa, 0x8f, 0x81,
];
const PREHASH_TABLE: [u8; 64] = [
    0x20, 0xdd, 0xa3, 0xb8, 0xb9, 0xf8, 0xdc, 0x2a, 0xab, 0xa4, 0x17, 0xdb, 0x86, 0xa8, 0xb7,
    0x31, 0x63, 0xcf, 0xd3, 0xcf, 0xfc, 0x43, 0xa8, 0x55, 0x99, 0x38, 0xdd, 0xa0, 0x47, 0xce,
    0x3d, 0x31, 0x3c, 0x75, 0x53, 0x87, 0x1d, 0x2f, 0x08, 0xc2, 0x40, 0x49, 0x88, 0xa0, 0x88,
    0x3a, 0x61, 0xa3, 0x6b, 0xb3, 0x29, 0xab, 0xc1, 0x6b, 0xfe, 0x68, 0x59, 0x9e, 0x33, 0x28,
    0x99, 0x77, 0x9e, 0xbf,
];
const PREHASH_PAD: [u8; 64] = [
    0xdd, 0x25, 0xbc, 0x38, 0x9d, 0x4f, 0x3e, 0x1e, 0xd4, 0xbc, 0xc4, 0x01, 0x1c, 0x86, 0x66,
    0x91, 0xb6, 0x10, 0x19, 0xb9, 0x72, 0x5f, 0xaf, 0x95, 0xdf, 0x30, 0x7e, 0xc2, 0x1e, 0x3e,
    0x35, 0x84, 0x3d, 0x1d, 0x56, 0x03, 0xc3, 0x0d, 0xa9, 0x89, 0xd1, 0x35, 0x91, 0x41, 0xb1,
    0xcc, 0x6d, 0xbd, 0x24, 0x13, 0x7e, 0x36, 0x53, 0x1a, 0x8b, 0xbe, 0x32, 0x1b, 0x20, 0xe1,
    0xac, 0xa2, 0xc0, 0x4c,
];
const K_SCRAMBLE: [u8; 28] = [
    0x3d, 0x35, 0x39, 0x39, 0x3d, 0x35, 0x39, 0x39, 0x3d, 0x55, 0x59, 0x59, 0x5d, 0x55, 0x59,
    0x59, 0x5d, 0x55, 0x59, 0x59, 0x5d, 0x55, 0x59, 0x59, 0x5d, 0x75, 0x79, 0x79,
];
const PREHASH_FIXED_TABLE: [u8; 64] = [
    0x99, 0x3a, 0xe5, 0x4f, 0x4b, 0x74, 0xa3, 0xbf, 0xbe, 0x23, 0x75, 0x3b, 0xd5, 0x27, 0xbf,
    0xb5, 0x0a, 0xb4, 0x8f, 0xcb, 0x71, 0x87, 0x5a, 0x3b, 0x6e, 0x7e, 0x91, 0x30, 0x72, 0x91,
    0x83, 0xea, 0x50, 0xd6, 0x4a, 0xde, 0x7f, 0x0f, 0x54, 0x22, 0x43, 0xd7, 0x71, 0x2e, 0xf3,
    0x98, 0x46, 0xce, 0xfb, 0x6f, 0xff, 0xbd, 0xe1, 0xab, 0x34, 0x52, 0x9b, 0xb0, 0xfd, 0x5f,
    0x56, 0x8c, 0x53, 0x5d,
];
const MIX319_ADD_END: i64 = 153;

fn rol8(value: i64, shift: i64) -> i64 {
    let v = value & 0xFF;
    let s = shift & 7;
    ((v << s) | (v >> (8 - s))) & 0xFF
}

fn maj(a: i64, b: i64, c: i64) -> i64 {
    (a & b) | (c & (a | b))
}

fn mux(s: i64, t: i64, f: i64) -> i64 {
    (s & t) | ((s ^ 0xFF) & f)
}

/// Return cryptographically random bytes with no 0x00 octets.
pub fn sample_nonzero(length: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(length);
    while out.len() < length {
        let need = length - out.len() + 8;
        let mut chunk = vec![0u8; need.max(16)];
        rand::rngs::OsRng.fill_bytes(&mut chunk);
        for byte in chunk {
            if byte != 0 {
                out.push(byte);
                if out.len() == length {
                    break;
                }
            }
        }
    }
    out
}

/// Extract raw hardware bytes (6B, 18B, or 20B) from a dotted or hex guid string.
pub fn hardware_from_guid(guid: &str) -> Result<Vec<u8>> {
    let trimmed = guid.trim();
    if trimmed.is_empty() {
        return Err(Error::new("guid must be a non-empty string"));
    }
    let head = trimmed.split('.').next().unwrap_or("").trim();
    let raw = decode_hex(head)?;
    if !VALID_HARDWARE_LENGTHS.contains(&raw.len()) {
        return Err(Error::new(format!(
            "hardware length must be one of {VALID_HARDWARE_LENGTHS:?}, got {}B",
            raw.len()
        )));
    }
    Ok(raw)
}

fn decode_hex(text: &str) -> Result<Vec<u8>> {
    let bytes = text.as_bytes();
    if bytes.len() % 2 != 0 {
        return Err(Error::new(format!("guid prefix is not valid hex: {text:?}")));
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for chunk in bytes.chunks_exact(2) {
        let hi = hex_nibble(chunk[0]);
        let lo = hex_nibble(chunk[1]);
        match (hi, lo) {
            (Some(hi), Some(lo)) => out.push((hi << 4) | lo),
            _ => return Err(Error::new(format!("guid prefix is not valid hex: {text:?}"))),
        }
    }
    Ok(out)
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Encode a 1..27-bit unsigned integer into the 32-bit padded record format.
pub fn padded_integer(value: u32, random_bits: u32) -> Result<u32> {
    if value >= (1 << 27) {
        return Err(Error::new(format!(
            "padded_integer value exceeds 27 bits: {value:#x}"
        )));
    }
    let width: u32 = if value == 0 {
        1
    } else {
        32 - value.leading_zeros()
    };
    let word = ((((random_bits as u64) << width) & 0x07FFFFFF)
        | ((width as u64) << 27)
        | value as u64)
        & 0xFFFFFFFF;
    Ok(word as u32)
}

/// Decode a 32-bit padded record integer into (value, random_bits).
pub fn decode_padded_integer(word: u32) -> Result<(u32, u32)> {
    let width = (word >> 27) & 0x1F;
    if width == 0 || width > 27 {
        return Err(Error::new(format!(
            "invalid padded integer width {width} in word {word:#010x}"
        )));
    }
    let mask = (1u32 << width) - 1;
    let value = word & mask;
    let rand_bits = (word & 0x07FFFFFF) >> width;
    Ok((value, rand_bits))
}

fn prehash_byte_kernel(
    state319: &[u8; 319],
    table64: &[u8; 64],
    pad64: &[u8; 64],
) -> ([u8; 319], [u8; 64], [u8; 64], [u8; 16]) {
    let mut st = *state319;
    let mut tab = *table64;
    let mut pad = *pad64;
    let mut out = [0xEDu8; 16];
    let s = |i: usize| state319[i] as i64;
    let tb = |i: usize| table64[i] as i64;
    let pd = |i: usize| pad64[i] as i64;

    tab[15] = ((pd(12) & 0x90) + (0x2D - mux(pd(4), tb(20), s(7)))) as u8;
    let lk_0 = PREHASH_FIXED_TABLE[(s(43) & 0x3F) as usize] as i64;
    pad[41] = (0x11 - ((lk_0 << 2) & 0xE0)) as u8;
    pad[14] = (pd(14) - ((((s(56) ^ 0x87) & (tb(62) ^ 0xFF)) ^ 0x87) / 3)) as u8;
    let lk_1 = PREHASH_FIXED_TABLE[(s(48) & 0x3F) as usize] as i64;
    pad[43] = ((pd(43) + 0xF4) & 0xFF) as u8;
    let lk_2 = pad[(s(148) & 0x3F) as usize] as i64;
    pad[3] = (lk_2 ^ pd(3)) as u8;
    st[123] = ((s(123) + 0xBD) & 0xFF) as u8;
    let sc_0 = ((s(75) * s(75) * s(75) * 3) + 0x7F) & 0xFF;
    pad[23] = ((pd(23) + 0xEA) & 0xFF) as u8;
    let lk_3 = pad[(s(212) & 0x3F) as usize] as i64;
    let lk_4 = pad[(s(108) & 0x3F) as usize] as i64;
    st[66] = ((s(66) + ((tb(20) & 0x9D) + (((lk_3 | lk_4) & 0x62) ^ 0x63))) & 0xFF) as u8;
    let lk_5 = pad[(s(247) & 0x3F) as usize] as i64;
    let lk_6 = pad[(s(221) & 0x3F) as usize] as i64;
    pad[19] = (((lk_6 / 5) * lk_5) & 0xFF) as u8;
    let sc_1 = (0x24 - s(232)) & 0xFF;
    let lk_7 = PREHASH_FIXED_TABLE[(s(35) & 0x3F) as usize] as i64;
    pad[55] = (lk_7 ^ pd(55)) as u8;
    let lk_1_prod = lk_1 * s(146);
    let lk_1_prod_cubed = lk_1_prod * lk_1_prod * lk_1_prod;
    let lk_8 = pad[((lk_1_prod_cubed + 7) & 0x3F) as usize] as i64;
    tab[50] = ((tb(50)
        + (((((lk_8 & tb(47)) & 0x0C) ^ 0xB3) ^ (lk_8 & 0x0C)) ^ (tb(47) & 0x91)))
        & 0xFF) as u8;
    tab[13] = ((s(133) + (tb(13) + 0x0A)) & 0xFF) as u8;
    let lk_9 = pad[(s(69) & 0x3F) as usize] as i64;
    let lk_10 = pad[(s(144) & 0x3F) as usize] as i64;
    let sc_2 = (0x81
        - mux(
            pd(36),
            maj(pd(53), s(82), 0x54),
            if (lk_10 & 7) != 0 {
                rol8(0x91, lk_10 & 7)
            } else {
                0
            },
        ))
        & 0xFF;
    tab[40] = pd(12) as u8;
    let lk_11 = PREHASH_FIXED_TABLE[(s(144) & 0x3F) as usize] as i64;
    let lk_12 = PREHASH_FIXED_TABLE[(s(149) & 0x3F) as usize] as i64;
    st[253] = ((s(253) - (((lk_11 >> 1) & 0x55) ^ ((lk_12 * lk_12) & 0x28))) & 0xFF) as u8;
    let lk_13 = pad[((sc_0 + 0x0D) & 0x3F) as usize] as i64;
    let u_13 = (lk_13 + 0x38) & 0xFF;
    tab[30] = (((tb(7) & u_13) & 0x8E) | (u_13 & 0x70) | (tb(7) & 0x40)) as u8;
    let lk_14 = pad[(s(55) & 0x3F) as usize] as i64;
    tab[11] = ((tb(11) + ((((lk_14 ^ 0x0C) & (pd(12) ^ 0x0C)) ^ 0x0C) / 5)) & 0xFF) as u8;
    tab[28] = ((tb(28) + 0x5E) & 0xFF) as u8;
    let lk_15 = PREHASH_FIXED_TABLE[(s(177) & 0x3F) as usize] as i64;
    tab[62] = (((lk_13 & lk_15) & 0x4C) ^ 0x22) as u8;
    let lk_16 = PREHASH_FIXED_TABLE[(s(100) & 0x3F) as usize] as i64;
    tab[55] = ((tb(55) - (lk_16 / 5)) & 0xFF) as u8;
    let lk_17 = tab[(s(31) & 0x3F) as usize] as i64;
    let lk_18 = PREHASH_FIXED_TABLE[((sc_2 + 0x0B) & 0x3F) as usize] as i64;
    pad[23] = (((lk_17 & 0x43) ^ 0x47) ^ (lk_18 & 0xBC)) as u8;
    tab[30] = (((s(75) * s(75) * s(75) * 3) + 0x0C) & 0xFF) as u8;
    pad[0] = ((pd(0) + 0xEF) & 0xFF) as u8;
    let lk_19 = PREHASH_FIXED_TABLE[((sc_1 + 0x0B) & 0x3F) as usize] as i64;
    let lk_20 = pad[(s(80) & 0x3F) as usize] as i64;
    st[182] = (((lk_19 >> (lk_20 & 7)) ^ (((lk_19 << ((-lk_20) & 7)) & 0xFF) ^ 0x44)) & 0xFF) as u8;
    let lk_21 = pad[(s(110) & 0x3F) as usize] as i64;
    let lk_22 = PREHASH_FIXED_TABLE[(lk_21 & 0x3F) as usize] as i64;
    pad[16] = ((pd(16) + (((lk_22 ^ 0x56) & (pd(32) ^ 0x56)) ^ 0x56)) & 0xFF) as u8;
    let lk_23 = tab[(s(6) & 0x3F) as usize] as i64;
    pad[53] = ((((pd(47) * pd(47)) & 0xFF) ^ pd(53) ^ maj(lk_23, tab[11] as i64, 0xAA)) & 0xFF) as u8;
    let lk_24 = pad[(s(38) & 0x3F) as usize] as i64;
    pad[20] = ((pd(20) - maj(tb(12), maj(lk_24, tb(20), 0xA2), pd(33))) & 0xFF) as u8;
    st[30] = ((s(60) + 0x7F) & 0xFF) as u8;
    let lk_25 = tab[(s(145) & 0x3F) as usize] as i64;
    let lk_26 = tab[(s(119) & 0x3F) as usize] as i64;
    st[36] = ((s(36) + (lk_26 & 2) + ((lk_25 * 0x31) & 0xFD)) & 0xFF) as u8;
    let sc_3 = (((((sc_0 + 0x8D) & 0x8A) | 0x54) / 3) ^ 0x16) & 0xFF;
    let lk_27 = tab[((sc_3 ^ 0x16) & 0x3F) as usize] as i64;
    let sc_4 = (((mux(tb(29), lk_27, s(244)) & pad[0] as i64)
        | (((pad[0] as i64) ^ 0xFF) & ((s(12) + 2) & 0xFF)))
        + 0xD7)
        & 0xFF;
    let lk_28 = pad[((sc_1 + 0x0B) & 0x3F) as usize] as i64;
    let lk_29 = tab[(s(142) & 0x3F) as usize] as i64;
    let lk_30 = PREHASH_FIXED_TABLE[(lk_29 & 0x3F) as usize] as i64;
    pad[47] = ((pd(47) - maj(mux(pd(47), tb(7), lk_28), lk_30, tb(4))) & 0xFF) as u8;
    let lk_31 = tab[(s(155) & 0x3F) as usize] as i64;
    let lk_32 = tab[((sc_0 + 0x0D) & 0x3F) as usize] as i64;
    let lk_33 = tab[(s(127) & 0x3F) as usize] as i64;
    pad[38] = ((pd(38) - lk_33) & 0xFF) as u8;
    st[200] = ((s(200)
        + ((((tb(10) & ((s(248) - lk_9) & 0xFF)) ^ ((lk_1_prod_cubed + 7) ^ 7)) & 0x91) ^ 0x5E)
        + 0xDB)
        & 0xFF) as u8;
    let maj_31 = maj(lk_31, lk_32, tb(51));
    let idx_34 = ((s(125) + maj_31) & 0x3F) as usize;
    let lk_34 = tab[idx_34] as i64;
    tab[5] = ((lk_34 ^ tb(5)) & 0xFF) as u8;
    let lk_35 = PREHASH_FIXED_TABLE[idx_34] as i64;
    pad[20] = ((pad[20] as i64)
        ^ (((tb(0) ^ 0xFF) & mux(tb(37), s(72), tb(47)))
            | (tb(0)
                & ((((0x67 << (lk_35 & 7)) & 0xFF) ^ (0x67 >> ((-lk_35) & 7))) & 0xFF))))
        as u8;
    let lk_36 = pad[((sc_4 + 0x29) & 0x3F) as usize] as i64;
    tab[3] = ((tb(3) - lk_36) & 0xFF) as u8;
    let lk_37 = PREHASH_FIXED_TABLE[(s(210) & 0x3F) as usize] as i64;
    st[173] = lk_37 as u8;
    let lk_38 = PREHASH_FIXED_TABLE[(s(168) & 0x3F) as usize] as i64;
    pad[43] = ((((lk_38 * 0x33) & 0xFF) ^ ((pad[43] as i64) ^ s(219))) & 0xFF) as u8;
    st[28] = ((s(28)
        + (((((sc_3 & tb(51)) & 0x15) ^ 4) ^ (sc_3 & 5)) ^ (tb(51) & 0x11)))
        & 0xFF) as u8;
    let lk_39 = PREHASH_FIXED_TABLE[(s(165) & 0x3F) as usize] as i64;
    let lk_40 = PREHASH_FIXED_TABLE
        [(((lk_39 >> ((sc_0 & 7) ^ 3)) ^ (lk_39 << ((sc_0 + 5) & 7))) & 0x3F) as usize]
        as i64;
    let sc_5 = ((lk_40 * 0x17) + 0x62) & 0xFF;
    let sc_6 = ((((s(116) & 0x8B) | 4) / 3) ^ 0xFA) & 0xFF;
    let sc_7 = (((((s(116) & 0x8B) | 4) / 3) << 1) & 0x0A) & 0xFF;
    let lk_41 = PREHASH_FIXED_TABLE[(s(120) & 0x3F) as usize] as i64;
    let lk_42 = pad[(s(8) & 0x3F) as usize] as i64;
    let sc_8 = ((lk_41 | lk_42) + 0x85) & 0xFF;
    let lk_43 = pad[((sc_1 + 0x0B) & 0x3F) as usize] as i64;
    pad[34] = ((pd(34) ^ maj(lk_43 / 3, pd(49), s(27))) & 0xFF) as u8;
    tab[7] = 0;
    let lk_44 = pad
        [((((lk_19 & 0xAF) | 0x10) * ((lk_19 & 0xAF) | 0x10)) & 0x3F) as usize ^ 0x2F]
        as i64;
    st[221] = (((lk_44 & 0xEB)
        * mux((s(125) + maj_31) & 0xFF, pad[20] as i64, st[253] as i64))
        & 0xFF) as u8;
    let lk_45 = pad[(s(70) & 0x3F) as usize] as i64;
    let sc_9 = (s(125) + maj_31 + (0x7E - maj(s(139) * s(139) * s(139), lk_45, 0x54)))
        & 0xFF;
    tab[12] = ((tb(12) + (tb(20) * tb(20))) & 0xFF) as u8;
    tab[37] = s(20) as u8;
    pad[6] = ((pd(6) + ((s(183) & 0x25) | 0x50)) & 0xFF) as u8;
    let lk_46 = PREHASH_FIXED_TABLE[(s(128) & 0x3F) as usize] as i64;
    let sc_10 = ((pd(47) ^ 0x6F) + 0x92) & 0xFF;
    let inner_46 = (lk_46 ^ 0xEF) & ((((pd(47) ^ 0x6F) + 0x91) + (s(119) + 0xEF)) & 0xFF);
    let sc_11 = (inner_46 ^ 0xDF) & 0xFF;
    let sc_12 = ((inner_46 << 1) & 0xBE) & 0xFF;
    let lk_47 = PREHASH_FIXED_TABLE[((sc_4 + 0x29) & 0x3F) as usize] as i64;
    st[244] = (((lk_47 * lk_47) / 3) & 0xFF) as u8;
    let lk_48 = PREHASH_FIXED_TABLE[((sc_8 + 0x3B) & 0x3F) as usize] as i64;
    let lk_49 = pad[(s(226) & 0x3F) as usize] as i64;
    tab[45] = ((tb(45) + maj(lk_49 * lk_49, lk_48, pd(22))) & 0xFF) as u8;
    let lk_50 = PREHASH_FIXED_TABLE[(s(76) & 0x3F) as usize] as i64;
    let sc_13 = lk_50 / 5;
    let sc_14 = ((lk_50 / 5) * 0xFE) & 0xFF;
    let sc_15 = (((((pad[20] as i64) ^ 0xF6) & ((pad[41] as i64) ^ 0xFF)) << 1) & 0xEE) ^ 0xEC;
    let lk_51 = tab[(s(164) & 0x3F) as usize] as i64;
    let lk_52 = tab[(s(186) & 0x3F) as usize] as i64;
    let lk_53 = tab[((sc_1 + 0x0B) & 0x3F) as usize] as i64;
    let sc_16 = (((pad[20] as i64) ^ 0xF6) & ((pad[41] as i64) ^ 0xFF)) ^ 1;
    pad[29] = ((lk_51 & 0x25)
        ^ ((((lk_52 >> (lk_53 & 7)) & 0xDA) ^ ((lk_52 << ((-lk_53) & 7)) & 0xDA)) ^ 5))
        as u8;
    let lk_54 = PREHASH_FIXED_TABLE[(s(111) & 0x3F) as usize] as i64;
    let tab7 = tab[7] as i64;
    let sc_17 = (((lk_54 ^ 0xC0) & (tab7 ^ 0xC0)) ^ 0xC4) & 0xFF;
    let sc_18 = (((((lk_54 ^ 0xC0) & (tab7 ^ 0xC0)) << 1) & 0xF6) ^ 0x7F) & 0xFF;

    out[0] = ((out[0] as i64
        + (((lk_19 * lk_19) * 0x58)
            + ((((((lk_19 & 0xAF) | 0x10) * ((lk_19 & 0xAF) | 0x10)) ^ 0x6F) * 0x59) + 0x58)))
        & 0xFF) as u8;
    out[1] = ((out[1] as i64 + (sc_8 + 0x7B)) & 0xFF) as u8;
    out[2] = ((out[2] as i64 + (sc_10 + 0xEE)) & 0xFF) as u8;
    out[3] = ((out[3] as i64 + 0xEF) & 0xFF) as u8;
    out[4] = ((out[4] as i64 + ((sc_5 * 0xA7) + 0x12)) & 0xFF) as u8;
    out[5] = ((out[5] as i64 + (sc_1 + 0xCB)) & 0xFF) as u8;
    out[6] = ((out[6] as i64 + 0xEF) & 0xFF) as u8;
    out[7] = ((out[7] as i64 + (sc_9 + 0x82)) & 0xFF) as u8;
    out[8] = ((out[8] as i64 + 0x54) & 0xFF) as u8;
    out[9] = ((out[9] as i64 + (sc_6 + (0x5A - sc_7))) & 0xFF) as u8;
    out[10] = ((out[10] as i64 + 0x54) & 0xFF) as u8;
    out[11] = ((out[11] as i64 + 0x54) & 0xFF) as u8;
    out[12] = ((out[12] as i64 + 0x54) & 0xFF) as u8;
    out[13] = ((out[13] as i64 + 0x54) & 0xFF) as u8;
    out[14] = ((out[14] as i64 + 0x54) & 0xFF) as u8;
    out[15] = ((out[15] as i64 + 0x54) & 0xFF) as u8;
    out[0] = ((out[0] as i64 + 0x0C) & 0xFF) as u8;
    out[1] = ((out[1] as i64 + (sc_3 ^ 0x16)) & 0xFF) as u8;
    out[2] = ((out[2] as i64 + (sc_2 + 0x8B)) & 0xFF) as u8;
    out[3] = ((out[3] as i64 + 0x0C) & 0xFF) as u8;
    out[4] = ((out[4] as i64 + (sc_0 + 0x8D)) & 0xFF) as u8;
    out[5] = ((out[5] as i64 + (sc_13 + (sc_14 + (sc_15 + (sc_16 + 0x15))))) & 0xFF) as u8;
    out[6] = ((out[6] as i64 + 0x0C) & 0xFF) as u8;
    out[7] = ((out[7] as i64 + (sc_4 + 0x29)) & 0xFF) as u8;
    out[8] = ((out[8] as i64 + 0x87) & 0xFF) as u8;
    out[9] = ((out[9] as i64 + 0x87) & 0xFF) as u8;
    out[10] = ((out[10] as i64 + 0x87) & 0xFF) as u8;
    out[11] = ((out[11] as i64 + 0x87) & 0xFF) as u8;
    out[12] = ((out[12] as i64 + (sc_11 + (sc_12 + (sc_17 + (sc_18 + 0x1E))))) & 0xFF) as u8;
    out[13] = ((out[13] as i64 + 0x87) & 0xFF) as u8;
    out[14] = ((out[14] as i64 + 0x87) & 0xFF) as u8;
    out[15] = ((out[15] as i64 + 0x87) & 0xFF) as u8;

    (st, tab, pad, out)
}

fn prehash_mix319(input: &[u8]) -> [u8; 319] {
    let n = input.len();
    let mut st = [0u8; 319];
    for (i, slot) in st.iter_mut().enumerate() {
        *slot = input[i % n];
    }
    for i in 0..1276usize {
        let a = st[i % 319] as u32;
        let b = st[((i as u32).wrapping_sub(13) % 319) as usize];
        let c = st[((i as u32).wrapping_sub(57) % 319) as usize];
        let d = st[((i as u32).wrapping_sub(155) % 319) as usize];
        st[i % 319] = ((a ^ (rol8(b as i64, 3) as u32))
            .wrapping_add(rol8(c as i64, 5) as u32)
            .wrapping_add(0x67)
            .wrapping_sub(rol8(d as i64, 7) as u32)
            .wrapping_add(MIX319_ADD_END as u32)) as u8;
    }
    st
}

/// Derive the 255-byte MD5 body from hardware (6/18/20B) and context (12B).
pub fn prepare_key_body(hardware: &[u8], context: &[u8]) -> Result<[u8; 255]> {
    if !VALID_HARDWARE_LENGTHS.contains(&hardware.len()) {
        return Err(Error::new(format!(
            "hardware must be 6, 18, or 20 bytes, got {}",
            hardware.len()
        )));
    }
    if context.len() != CONTEXT_LENGTH {
        return Err(Error::new(format!(
            "context must be {CONTEXT_LENGTH} bytes, got {}",
            context.len()
        )));
    }
    let mut body = PREHASH_TEMPLATE;
    let hlen = hardware.len();
    for i in 0..hlen {
        body[i] ^= hardware[i];
    }
    for i in 0..CONTEXT_LENGTH {
        body[hlen + i] ^= context[i];
    }
    for i in 0..(hlen + 8) {
        body[i] = body[i].wrapping_add(K_SCRAMBLE[i]);
    }

    let st = prehash_mix319(&body[..hlen + 20]);
    let (st2, tab2, pad2, out) = prehash_byte_kernel(&st, &PREHASH_TABLE, &PREHASH_PAD);
    let mut acc = out;
    for i in 0..64 {
        acc[i & 15] ^= pad2[i];
    }
    for i in 0..64 {
        acc[i & 15] ^= tab2[i];
    }
    for i in 0..319 {
        acc[i & 15] ^= st2[i];
    }
    for i in 0..256usize {
        let term = (rol8(acc[((i as isize - 7) & 15) as usize] as i64, 1)
            ^ rol8(acc[((i as isize - 37) & 15) as usize] as i64, 6)
            ^ rol8(acc[((i as isize - 177) & 15) as usize] as i64, 5)) as u8;
        acc[i & 15] ^= term;
    }
    body[..16].copy_from_slice(&acc);
    Ok(body)
}

/// Derive the 16-byte AES-128-CBC inner key for a 00040004 kbsync packet.
pub fn derive_inner_key(dsid: u64, hardware: &[u8], context: &[u8]) -> Result<[u8; 16]> {
    if dsid == 0 {
        return Err(Error::new(
            "dsid must be a positive 64-bit integer, got 0",
        ));
    }
    let body = prepare_key_body(hardware, context)?;
    let mut input = Vec::with_capacity(8 + 255);
    input.extend_from_slice(&dsid.to_be_bytes());
    input.extend_from_slice(&body);
    let digest = md5(&input);
    let mut masked = [0u8; 16];
    for i in 0..16 {
        masked[i] = digest[i] ^ POSTHASH_INPUT_MASK[i];
    }
    Ok(aes128_ecb_encrypt_block(&POSTHASH_KEY, &masked))
}

/// Derive the 16-byte HMAC-SHA1 key from inner_key.
pub fn derive_mac_key(inner_key: &[u8]) -> Result<[u8; 16]> {
    if inner_key.len() != 16 {
        return Err(Error::new(format!(
            "inner_key must be 16 bytes, got {}",
            inner_key.len()
        )));
    }
    let mut out = [0u8; 16];
    for i in 0..16 {
        out[i] = inner_key[i] ^ MAC_KEY_MASK[i];
    }
    Ok(out)
}

/// Return (inner_key, mac_key) for the given (dsid, hardware, context).
pub fn derive_keys(dsid: u64, hardware: &[u8], context: &[u8]) -> Result<([u8; 16], [u8; 16])> {
    let inner_key = derive_inner_key(dsid, hardware, context)?;
    let mac_key = derive_mac_key(&inner_key)?;
    Ok((inner_key, mac_key))
}

pub struct InnerPlaintextOptions<'a> {
    pub tx_type: u32,
    pub rand1: Option<u32>,
    pub rand52: Option<u32>,
    pub nonce31: Option<u32>,
    pub payload48: Option<&'a [u8]>,
    pub trailer16: Option<&'a [u8]>,
}

impl Default for InnerPlaintextOptions<'_> {
    fn default() -> Self {
        Self {
            tx_type: 1,
            rand1: None,
            rand52: None,
            nonce31: None,
            payload48: None,
            trailer16: None,
        }
    }
}

fn random_u32() -> u32 {
    let mut buf = [0u8; 4];
    rand::rngs::OsRng.fill_bytes(&mut buf);
    u32::from_be_bytes(buf)
}

/// Construct the 128-byte inner record plaintext for a 00040004 kbsync packet.
pub fn build_inner_plaintext(options: &InnerPlaintextOptions<'_>) -> Result<[u8; 128]> {
    let r1 = options.rand1.unwrap_or_else(random_u32);
    let r52 = options.rand52.unwrap_or_else(random_u32);
    let u31 = options.nonce31.unwrap_or_else(random_u32) & 0x7FFFFFFF;
    let p48 = match options.payload48 {
        Some(value) => value.to_vec(),
        None => sample_nonzero(48),
    };
    let t16 = match options.trailer16 {
        Some(value) => value.to_vec(),
        None => sample_nonzero(16),
    };
    if p48.len() != 48 {
        return Err(Error::new(format!(
            "payload48 must be 48 bytes, got {}",
            p48.len()
        )));
    }
    if t16.len() != 16 {
        return Err(Error::new(format!(
            "trailer16 must be 16 bytes, got {}",
            t16.len()
        )));
    }
    let mut buf = [0u8; 128];
    buf[0..4].copy_from_slice(&0x00000069u32.to_be_bytes());
    buf[4..6].copy_from_slice(&0x0149u16.to_be_bytes());
    // buf[6..14] stays zero
    buf[14..16].copy_from_slice(&0x0042u16.to_be_bytes());
    buf[16..18].copy_from_slice(&0x0006u16.to_be_bytes());
    buf[18..20].copy_from_slice(&0x0004u16.to_be_bytes());
    buf[20..24].copy_from_slice(&options.tx_type.to_be_bytes());
    buf[24..28].copy_from_slice(&0x00000041u32.to_be_bytes());
    buf[28] = 0x01;
    buf[29..33].copy_from_slice(&padded_integer(1, r1)?.to_be_bytes());
    buf[33..37].copy_from_slice(&FIXED_RECORD_MAGIC.to_be_bytes());
    buf[37..41].copy_from_slice(&padded_integer(52, r52)?.to_be_bytes());
    buf[41..45].copy_from_slice(&u31.to_be_bytes());
    buf[45..93].copy_from_slice(&p48);
    buf[93..109].copy_from_slice(&t16);
    Ok(buf)
}

/// Encrypt 128B plaintext and assemble the 164B 00040004 kbsync packet.
pub fn assemble_packet(
    dsid: u64,
    hardware: &[u8],
    context: &[u8],
    plaintext128: &[u8],
) -> Result<Vec<u8>> {
    if plaintext128.len() != INNER_LENGTH {
        return Err(Error::new(format!(
            "plaintext128 must be {INNER_LENGTH} bytes, got {}",
            plaintext128.len()
        )));
    }
    let (inner_key, mac_key) = derive_keys(dsid, hardware, context)?;
    let ciphertext = aes128_cbc_encrypt_nopad(&inner_key, &PACKET_IV, plaintext128)?;
    let mut body = Vec::with_capacity(144);
    body.extend_from_slice(&KBSYNC_HEADER);
    body.extend_from_slice(context);
    body.extend_from_slice(&ciphertext);
    let mac = hmac_sha1(&mac_key, &body);
    body.extend_from_slice(&mac);
    Ok(body)
}

pub struct KbsyncOptions<'a> {
    pub context: Option<&'a [u8]>,
    pub inner: InnerPlaintextOptions<'a>,
}

impl Default for KbsyncOptions<'_> {
    fn default() -> Self {
        Self {
            context: None,
            inner: InnerPlaintextOptions::default(),
        }
    }
}

/// Generate a fresh 164-byte 00040004 kbsync packet.
pub fn generate_kbsync(
    dsid: u64,
    hardware: &[u8],
    options: &KbsyncOptions<'_>,
) -> Result<Vec<u8>> {
    let ctx = match options.context {
        Some(value) => value.to_vec(),
        None => sample_nonzero(CONTEXT_LENGTH),
    };
    let pt128 = build_inner_plaintext(&options.inner)?;
    assemble_packet(dsid, hardware, &ctx, &pt128)
}

/// Convenience wrapper that extracts hardware bytes from guid and generates kbsync.
pub fn generate_kbsync_for_guid(
    dsid: u64,
    guid: &str,
    options: &KbsyncOptions<'_>,
) -> Result<Vec<u8>> {
    generate_kbsync(dsid, &hardware_from_guid(guid)?, options)
}

/// Verify header, length, and 20-byte HMAC-SHA1 MAC of a 164B 00040004 kbsync packet.
pub fn verify_kbsync(packet: &[u8], dsid: u64, hardware: &[u8]) -> bool {
    if packet.len() != KBSYNC_LENGTH || packet[..4] != KBSYNC_HEADER {
        return false;
    }
    let Ok((_, mac_key)) = derive_keys(dsid, hardware, &packet[4..16]) else {
        return false;
    };
    let expected = hmac_sha1(&mac_key, &packet[..144]);
    constant_time_eq(&packet[144..164], &expected)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecryptedKbsync {
    pub header: [u8; 4],
    pub context: Vec<u8>,
    pub inner_key: [u8; 16],
    pub mac_key: [u8; 16],
    pub record_length: u32,
    pub magic_hi: u16,
    pub zero8: [u8; 8],
    pub field_42: u16,
    pub tlv_tag: u16,
    pub tlv_len: u16,
    pub tx_type: u32,
    pub sub_len: u32,
    pub sub_version: u8,
    pub padded_1_val: u32,
    pub padded_1_rand: u32,
    pub fixed_magic: u32,
    pub padded_52_val: u32,
    pub padded_52_rand: u32,
    pub nonce31: u32,
    pub payload48: Vec<u8>,
    pub trailer16: Vec<u8>,
    pub padding19: Vec<u8>,
    pub plaintext128: Vec<u8>,
}

/// Verify MAC and decrypt a 164B 00040004 kbsync packet into parsed fields.
pub fn decrypt_kbsync(packet: &[u8], dsid: u64, hardware: &[u8]) -> Result<DecryptedKbsync> {
    if packet.len() != KBSYNC_LENGTH {
        return Err(Error::new(format!(
            "expected {KBSYNC_LENGTH}B kbsync packet, got {}B",
            packet.len()
        )));
    }
    if packet[..4] != KBSYNC_HEADER {
        return Err(Error::new(format!(
            "unexpected kbsync header: {}",
            hex_string(&packet[..4])
        )));
    }
    let context = &packet[4..16];
    let (inner_key, mac_key) = derive_keys(dsid, hardware, context)?;
    let expected_mac = hmac_sha1(&mac_key, &packet[..144]);
    if !constant_time_eq(&packet[144..164], &expected_mac) {
        return Err(Error::new("kbsync HMAC-SHA1 verification failed"));
    }
    let pt = aes128_cbc_decrypt_nopad(&inner_key, &PACKET_IV, &packet[16..144])?;
    let be32 = |off: usize| u32::from_be_bytes(pt[off..off + 4].try_into().unwrap());
    let be16 = |off: usize| u16::from_be_bytes(pt[off..off + 2].try_into().unwrap());
    let (padded_1_val, padded_1_rand) = decode_padded_integer(be32(29))?;
    let (padded_52_val, padded_52_rand) = decode_padded_integer(be32(37))?;
    Ok(DecryptedKbsync {
        header: packet[..4].try_into().unwrap(),
        context: context.to_vec(),
        inner_key,
        mac_key,
        record_length: be32(0),
        magic_hi: be16(4),
        zero8: pt[6..14].try_into().unwrap(),
        field_42: be16(14),
        tlv_tag: be16(16),
        tlv_len: be16(18),
        tx_type: be32(20),
        sub_len: be32(24),
        sub_version: pt[28],
        padded_1_val,
        padded_1_rand,
        fixed_magic: be32(33),
        padded_52_val,
        padded_52_rand,
        nonce31: be32(41),
        payload48: pt[45..93].to_vec(),
        trailer16: pt[93..109].to_vec(),
        padding19: pt[109..128].to_vec(),
        plaintext128: pt,
    })
}

fn hex_string(data: &[u8]) -> String {
    let mut text = String::with_capacity(data.len() * 2);
    for byte in data {
        use std::fmt::Write as _;
        let _ = write!(&mut text, "{byte:02x}");
    }
    text
}

fn md5(data: &[u8]) -> [u8; 16] {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5,
        9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10,
        15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    const K: [u32; 64] = [
        0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613,
        0xfd469501, 0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193,
        0xa679438e, 0x49b40821, 0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d,
        0x02441453, 0xd8a1e681, 0xe7d3fbc8, 0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed,
        0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a, 0xfffa3942, 0x8771f681, 0x6d9d6122,
        0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70, 0x289b7ec6, 0xeaa127fa,
        0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665, 0xf4292244,
        0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
        0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb,
        0xeb86d391,
    ];
    let mut message = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_len.to_le_bytes());
    let mut state: [u32; 4] = [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476];
    for chunk in message.chunks_exact(64) {
        let mut words = [0u32; 16];
        for (i, word) in words.iter_mut().enumerate() {
            *word = u32::from_le_bytes(chunk[i * 4..i * 4 + 4].try_into().unwrap());
        }
        let (mut a, mut b, mut c, mut d) = (state[0], state[1], state[2], state[3]);
        for i in 0..64 {
            let (f, g) = match i {
                0..=15 => ((b & c) | (!b & d), i),
                16..=31 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                32..=47 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let temp = d;
            d = c;
            c = b;
            let sum = a
                .wrapping_add(f)
                .wrapping_add(K[i])
                .wrapping_add(words[g]);
            b = b.wrapping_add(sum.rotate_left(S[i]));
            a = temp;
        }
        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
    }
    let mut out = [0u8; 16];
    for (i, word) in state.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_le_bytes());
    }
    out
}
