//! GUID generation and parsing, including the G(android_id) F1 digest.
//!
//! Rust port of kotone/guid.py and kotone/_guid_f1.py (MIT).

use reprise_crypto::{Error, Result};

pub const DEFAULT_F2: &str = "00000000000000";
pub const OBSERVED_F2: &str = "97cccc9966e22c";
pub const ZERO_SEGMENT: &str = "00000000000000";

const K1_PLAIN: [u8; 64] = [
    0xca, 0xae, 0x80, 0xe9, 0x91, 0x5a, 0x7f, 0xa6, 0x27, 0x59, 0xc4, 0xcd, 0x2e, 0x34, 0xfe, 0x6c,
    0x29, 0xed, 0x0c, 0xe0, 0xd4, 0x25, 0x28, 0x0a, 0x79, 0xfc, 0x5c, 0x29, 0x2d, 0xa4, 0x6a, 0xdb,
    0xba, 0x2f, 0xa6, 0x5d, 0x02, 0x80, 0xe9, 0xec, 0x19, 0xf1, 0x0c, 0x1f, 0xeb, 0x6c, 0x7d, 0xfa,
    0xaf, 0xec, 0x98, 0x87, 0xcf, 0x09, 0xaa, 0xd3, 0xa7, 0xe2, 0x04, 0xf3, 0x68, 0x29, 0x81, 0x0a,
];
const T1_PLAIN: [u8; 64] = [
    0xfe, 0x01, 0xf4, 0x67, 0xab, 0xcc, 0xb3, 0xa5, 0xce, 0xb4, 0x17, 0xd5, 0x36, 0x6f, 0x48, 0xc4,
    0xe6, 0xbd, 0x45, 0xfc, 0xe8, 0x24, 0x0f, 0xb5, 0xfa, 0xfb, 0x50, 0x71, 0x82, 0x7e, 0x29, 0x69,
    0x33, 0x16, 0x8b, 0x48, 0x8c, 0xac, 0x85, 0x4a, 0x9d, 0x85, 0x77, 0x93, 0xb9, 0x5a, 0x4c, 0x52,
    0xe2, 0x49, 0xdf, 0x5d, 0x40, 0xf5, 0xb7, 0x7c, 0xc5, 0x4e, 0xc8, 0xbc, 0xc4, 0xb7, 0x25, 0x12,
];
const S1_PLAIN: [u8; 64] = [
    0x7e, 0x43, 0xd4, 0x58, 0x52, 0xcf, 0x75, 0x1b, 0x2c, 0x43, 0x1a, 0x45, 0xc3, 0xcd, 0xff, 0xdf,
    0x84, 0x8e, 0x25, 0xd4, 0x86, 0x9b, 0xa3, 0x35, 0xb3, 0xf8, 0x38, 0x6a, 0x38, 0xa8, 0xc2, 0x89,
    0x5b, 0xc2, 0x00, 0xe2, 0x2b, 0x39, 0x32, 0x86, 0x33, 0x54, 0x79, 0x4b, 0xcc, 0x8e, 0x96, 0xa9,
    0x34, 0xda, 0x6c, 0xe2, 0xcc, 0x31, 0xed, 0x86, 0x80, 0x4d, 0x61, 0x5c, 0x02, 0xa8, 0xdb, 0x50,
];
const K2_PLAIN: [u8; 64] = [
    0xf0, 0x2e, 0x65, 0x61, 0xd4, 0x68, 0x8c, 0x72, 0xf9, 0x73, 0x90, 0x68, 0x6c, 0x13, 0x60, 0x49,
    0x96, 0xb5, 0x40, 0xa1, 0x3c, 0x09, 0xe6, 0x7d, 0x96, 0x4e, 0x3e, 0xfb, 0xb8, 0xd7, 0x1f, 0x62,
    0x24, 0x78, 0x81, 0x86, 0x66, 0xa3, 0x92, 0xd9, 0xc6, 0xfc, 0xa2, 0xde, 0xd1, 0x14, 0xf5, 0xbe,
    0xd2, 0xbf, 0xdb, 0x02, 0xea, 0x1a, 0x69, 0xde, 0xa2, 0x03, 0x32, 0x97, 0xa9, 0xdd, 0xf6, 0x21,
];
const T2_PLAIN: [u8; 64] = [
    0x1b, 0xe4, 0xc2, 0x81, 0x17, 0x6e, 0xa0, 0xd6, 0x1a, 0xd4, 0x7c, 0x89, 0x3a, 0x6d, 0xc2, 0xd7,
    0xe3, 0xff, 0x25, 0xe0, 0x7d, 0x13, 0x3a, 0x40, 0x37, 0xa2, 0x06, 0x78, 0xa3, 0x98, 0x5e, 0xea,
    0x8e, 0xf0, 0xff, 0x7e, 0x33, 0xaa, 0x9c, 0xa8, 0x6f, 0x8c, 0xfc, 0x25, 0xed, 0xae, 0x22, 0xa0,
    0xcb, 0xcf, 0xf6, 0x39, 0xcb, 0x3c, 0x99, 0xd3, 0xbd, 0x52, 0x11, 0x38, 0x6f, 0x77, 0xae, 0xb7,
];
const S2_PLAIN: [u8; 64] = [
    0x54, 0x56, 0x4e, 0xbb, 0x91, 0xa9, 0x29, 0x1d, 0xa2, 0xbf, 0x31, 0x80, 0x89, 0x70, 0xf1, 0x44,
    0x5d, 0xa2, 0x42, 0x1a, 0x98, 0xe4, 0x5b, 0x8b, 0xe5, 0xf3, 0x49, 0x5d, 0xab, 0x74, 0x91, 0x2d,
    0x07, 0x19, 0x92, 0x78, 0xae, 0xaf, 0x4a, 0x97, 0x8a, 0x21, 0x07, 0xc9, 0xd6, 0x80, 0xfd, 0x75,
    0x33, 0x3d, 0x48, 0x03, 0xae, 0xe8, 0xa8, 0xbe, 0xe6, 0x4c, 0x18, 0xa4, 0xa3, 0xba, 0x4a, 0x86,
];

fn rol8(x: i64, r: i64) -> i64 {
    let r = r & 7;
    let x = x & 0xFF;
    ((x << r) | (x >> ((8 - r) & 7))) & 0xFF
}

fn ror8(x: i64, r: i64) -> i64 {
    let r = r & 7;
    let x = x & 0xFF;
    ((x >> r) | (x << ((8 - r) & 7))) & 0xFF
}

fn rol8_nz(x: i64, r: i64) -> i64 {
    let r = r & 7;
    if r != 0 {
        rol8(x, r)
    } else {
        0
    }
}

fn ror8_nz(x: i64, r: i64) -> i64 {
    let r = r & 7;
    if r != 0 {
        ror8(x, r)
    } else {
        0
    }
}

fn maj(a: i64, b: i64, c: i64) -> i64 {
    (a & b) | (c & (a | b))
}

fn mux(sel: i64, a: i64, b: i64) -> i64 {
    (sel & a) | ((sel ^ 0xFF) & b)
}

fn calc_n(aid_bytes: &[u8]) -> usize {
    let total: i64 = (0..371).map(|i| aid_bytes[i % aid_bytes.len()] as i64).sum();
    80 + (5 - total).rem_euclid(121) as usize
}

fn mix_1312(inp: &[u8]) -> Vec<u8> {
    let n = inp.len();
    let mut b: Vec<i64> = (0..328).map(|i| inp[i % n] as i64).collect();
    for i in 0..1312 {
        let idx = i % 328;
        let a = rol8(b[(idx + 315) % 328], 3);
        let c = rol8(b[(idx + 271) % 328], 5);
        let d = ror8(b[(idx + 173) % 328], 1);
        b[idx] = ((a ^ b[idx]) + c - d) & 0xFF;
    }
    b.into_iter().map(|v| v as u8).collect()
}

fn absorb_xor(out: &mut [u8], s: &[u8], k: &[u8], b: &[u8]) {
    let n = out.len();
    for arr in [s, k, b] {
        for (i, v) in arr.iter().enumerate() {
            out[i % n] ^= v;
        }
    }
}

fn diffuse_256_stage1(m_in: &[u8]) -> Vec<u8> {
    let n = m_in.len() as i64;
    let mut m: Vec<i64> = m_in.iter().map(|v| *v as i64).collect();
    let ni = n as usize;
    for i in 0..256i64 {
        let j = (i % n) as usize;
        let a = rol8(m[((i + n - (7 % n)) % n) as usize], 1);
        let b = rol8(m[((i + n - (37 % n)) % n) as usize], 6);
        let c = rol8(m[((i + n - (177 % n)) % n) as usize], 5);
        m[j] ^= a ^ b ^ c;
        let _ = ni;
    }
    m.into_iter().map(|v| v as u8).collect()
}

fn diffuse_256_stage2(out: &mut [u8; 20]) {
    let mut values: Vec<i64> = out.iter().map(|v| *v as i64).collect();
    for i in 0..256i64 {
        let j = (i % 20) as usize;
        let c = (20 + i) & 0xFFFFFFFF;
        let a = rol8(values[(((c - 7) & 0xFFFFFFFF) % 20) as usize], 1);
        let b = rol8(values[(((c - 37) & 0xFFFFFFFF) % 20) as usize], 6);
        let d = rol8(values[(((c - 177) & 0xFFFFFFFF) % 20) as usize], 5);
        values[j] ^= a ^ b ^ d;
    }
    for (i, v) in values.into_iter().enumerate() {
        out[i] = v as u8;
    }
}

fn stage1_core(b328: &[u8; 328], n_out: usize, k64: &[u8; 64]) -> ([u8; 328], [u8; 64], [u8; 64], Vec<u8>) {
    let mut b = *b328;
    let mut k = *k64;
    let mut s = S1_PLAIN;
    let mut m = vec![0x35u8; n_out];

    macro_rules! bx { ($i:expr) => { b328[($i) as usize] as i64 } }
    macro_rules! bv { ($i:expr) => { b[($i) as usize] as i64 } }
    macro_rules! kv { ($i:expr) => { k[($i) as usize] as i64 } }
    macro_rules! kx { ($i:expr) => { k64[($i) as usize] as i64 } }
    macro_rules! sv { ($i:expr) => { s[($i) as usize] as i64 } }
    macro_rules! t1 { ($i:expr) => { T1_PLAIN[($i) as usize] as i64 } }

    let lk_0 = sv!(bx!(63) & 0x3F);
    b[69] = 0xB4;
    let lk_1 = kv!(bx!(114) & 0x3F);
    s[58] = (((bx!(92) >> 1) ^ ((lk_1 * 3) & 0xFF) ^ 0x61) & 0xFF) as u8;
    let lk_2 = sv!(bx!(247) & 0x3F);
    k[30] = ((kx!(30) ^ ((lk_2 * lk_2 * lk_2 * kx!(40)) & 0xFF)) & 0xFF) as u8;
    let lk_3 = t1!(bx!(17) & 0x3F);
    let t_18 = ((kx!(34) & 0xCF).pow(2)) & 0xFF;
    let sc_0 = (0x36 - t_18) & 0xFF;
    let lk_4 = t1!(bx!(235) & 0x3F);
    k[4] = ((kx!(4) + mux((t_18 + 0xC9) & 0xFF, kx!(20) / 3, 0xAC)) & 0xFF) as u8;
    let t_25 = ((lk_4 / 5)
        + ((((kx!(3) ^ 0x0C) & (kx!(6) ^ 0x60)) ^ 0x0C)
            ^ (((kx!(3) ^ kx!(6)) & lk_3) & 3)))
        & 0xFF;
    let lk_5 = sv!(t_25 & 0x3F);
    let lk_6 = sv!(bx!(78) & 0x3F);
    let v_15 = (0xB7 - maj((kx!(3) & 0xB3) | 4, kx!(42), rol8(bx!(106), 6))) & 0xFF;
    let lk_7 = t1!(v_15 & 0x3F);
    let lk_8 = kv!(bx!(147) & 0x3F);
    let lk_9 = t1!(bx!(138) & 0x3F);
    k[21] = ((lk_8 & 0x42) ^ ((lk_9 * 0x67) & 0xB1)) as u8;
    let lk_10 = sv!(bx!(92) & 0x3F);
    let lk_11 = t1!(bx!(208) & 0x3F);
    s[60] = (rol8_nz(ror8_nz(0xCE, lk_10), lk_11) ^ 2) as u8;
    let lk_12 = kv!(bx!(43) & 0x3F);
    let lk_13 = sv!(bx!(59) & 0x3F);
    let lk_14 = t1!(bx!(176) & 0x3F);
    s[26] = (((((mux(0x8E, lk_13, lk_14) ^ 0xD4) & ((kx!(43) & (lk_12 ^ 0x42)) ^ 0x96)) ^ 0x2B)
        + 0x39)
        & 0xFF) as u8;
    b[105] = ((bx!(105) + 0xC0 - (bx!(44) & 0x0B)) & 0xFF) as u8;
    b[109] = ((bx!(109) - bx!(160)) & 0xFF) as u8;
    s[48] = 0x00;
    let lk_15 = kv!(bx!(247) & 0x3F);
    b[119] = ((bx!(119) + (bx!(223) | lk_15).pow(3)) & 0xFF) as u8;
    let lk_16 = kv!(bx!(219) & 0x3F);
    s[21] = ((t1!(lk_16 & 0x17) ^ 0x9B) & 0xFF) as u8;
    let lk_18 = kv!(v_15 & 0x3F);
    s[25] = (((bx!(176) & 0xF4) - lk_18 + 2) & 0xFF) as u8;
    b[248] = 0x49;
    let lk_19 = t1!(sc_0 & 0x3F);
    b[149] = ((bx!(149) + lk_19 + 1) & 0xFF) as u8;
    let lk_20 = t1!(bx!(158) & 0x3F);
    s[18] = (maj(lk_20, kv!(21) >> 1, v_15) & 0xFF) as u8;
    let lk_21 = kv!(bx!(120) & 0x3F);
    b[108] = ((bx!(108) ^ rol8(maj(kx!(43), lk_21, 0x26), 1)) & 0xFF) as u8;
    let lk_22 = sv!(bx!(168) & 0x3F);
    let lk_23 = sv!(v_15 & 0x3F);
    let sc_4 = (0xBC - maj(kx!(32) ^ 0x8D, maj(kx!(54), lk_0, 0xB8), 0x72)) & 0xFF;
    let lk_24 = kv!(bx!(184) & 0x3F);
    b[180] = ((bx!(180) - mux(v_15, 0xC2, lk_23 >> 1)) & 0xFF) as u8;
    k[45] = ((kx!(45) ^ t1!(bx!(32) & 0x3F)) & 0xFF) as u8;
    b[222] = t1!(bx!(187) & 0x2B) as u8;
    s[63] = 0xD6;
    let lk_27 = t1!(bx!(63) & 0x3F);
    let c_9 = (0x62 - ((sc_4 * sc_4 * sc_4) >> 1)) & 0xFF;
    k[10] = ((kx!(10) + (mux(0xC4, lk_19, lk_27) ^ (c_9 ^ 0xFF)) + 1) & 0xFF) as u8;
    b[177] = sv!(bx!(130) & 0x3F) as u8;
    let u_29 = maj(kx!(17), (lk_5 & 0x8E) | 0x11, (lk_7 * lk_6) & 0xFF) ^ 0x75;
    let lk_29 = t1!(u_29 & 0x3F);
    k[36] = ((lk_29 ^ 0xFF) & 0xFF) as u8;
    let lk_30 = t1!(bx!(73) & 0x3F);
    let lk_31 = kv!(bx!(147) & 0x3F);
    s[53] = ((((lk_31 / 5) & 0x0C) + (lk_30 & 0x33) + 0x31) & 0xFF) as u8;
    let lk_32 = kv!(bx!(241) & 0x3F);
    let lk_33 = t1!(maj(lk_32, sc_4, 3) & 0x3F);
    k[0] = ((kx!(0) ^ (kx!(56) & 0xC8) ^ (lk_7 & 0x37)) & 0xFF) as u8;
    k[62] = lk_29 as u8;
    k[20] = ((bv!(109) ^ kx!(20)) & 0xFF) as u8;
    let lk_34 = kv!(bx!(94) & 0x3F);
    b[238] = (rol8(lk_34, 6).pow(3) & 0xFF) as u8;
    let lk_35 = kv!(bx!(192) & 0x3F);
    let lk_36 = sv!(sc_0 & 0x3F);
    s[21] = ((sv!(21) + maj(bv!(149), kx!(57), lk_36)) & 0xFF) as u8;
    b[234] = ((bx!(234) ^ sv!(bx!(46) & 0x3F)) & 0xFF) as u8;
    k[27] = ((kx!(27) + maj((lk_35 << 1) & 0xFF, kx!(55), 0x42)) & 0xFF) as u8;
    let lk_39 = sv!(bx!(221) & 0x3F);
    let lk_40 = kv!(bx!(224) & 0x3F);
    let lk_41 = t1!(bx!(104) & 0x3F);
    let sc_12 = lk_24 ^ 0x0D;
    let t_24 = mux(kx!(63), (bx!(41) + lk_41) & 0xFF, sc_12);
    let lk_42 = t1!(bx!(113) & 0x3F);
    s[31] = ((0x89 - ror8(lk_42 ^ sc_0, 4 + (bx!(103) & 3))) & 0xFF) as u8;
    let lk_43 = t1!(bx!(12) & 0x3F);
    let lk_44 = kv!(bx!(33) & 0x3F);
    let lk_45 = t1!(bx!(162) & 0x3F);
    let lk_46 = kv!((lk_24 & 0x3F) ^ 0x0D);
    let sc_15 = (lk_43 + 0x8C) & 0xFF;
    k[31] = ((kx!(31) + (maj(sc_15, t_25, 0x70) ^ 0x50) + 1) & 0xFF) as u8;
    b[115] = ((kx!(60) & 0xC8) | 0x17) as u8;
    let lk_47 = kv!(bx!(171) & 0x3F);
    k[26] = ((4 * kv!(31) * kv!(31)) & 0xFF) as u8;
    let lk_48 = kv!((lk_24 & 0x3F) ^ 0x0D);
    let lk_49 = kv!(bx!(23) & 0x3F);
    let t_26 = ((lk_45 * kx!(31)) & 0x33)
        | ((kx!(7) | lk_44) & 0xC8)
        | (((kx!(7) ^ 0xFF) & lk_44) & 4);
    b[200] = ((bx!(200)
        ^ mux(
            kx!(17),
            (lk_48 * 0x79) & 0xFF,
            (lk_49 * lk_49) & 0xFF,
        ))
        & 0xFF) as u8;
    k[5] = ((bx!(81) + kx!(5)) & 0xFF) as u8;

    m[0] = 0xB8;
    m[1] = ((sc_15 + 0x35) & 0xFF) as u8;
    m[2] = 0x6C;
    m[3] = 0x49;
    m[4] = ((sc_12 + 0x35) & 0xFF) as u8;
    m[5] = ((sc_0 + 0x35) & 0xFF) as u8;
    m[6] = ((lk_46 + 0x35) & 0xFF) as u8;
    m[7] = ((t_25 + 0x35) & 0xFF) as u8;
    m[8] = ((maj(bv!(238), kx!(16), 0x18) * (lk_47 & 0xB3) + 0x35) & 0xFF) as u8;
    m[9] = ((c_9 + 0x35) & 0xFF) as u8;
    m[10] = 0xA1;
    m[11] = 0xED;
    m[12] = (((lk_33 ^ 0x78) + 0x35) & 0xFF) as u8;
    m[13] = 0xDD;
    m[14] = 0xBA;
    m[15] = (((kx!(55) / 15) + 0x35) & 0xFF) as u8;
    m[16] = 0x57;
    m[17] = 0x19;
    m[18] = ((((!lk_22).pow(3)) + 0xEE) & 0xFF) as u8;
    m[19] = (((bv!(105) ^ sc_4) - mux(0x39, bx!(58), maj(kx!(57), lk_39, lk_40)) + 0x4B) & 0xFF) as u8;
    m[20] = ((t_26 + 0x35) & 0xFF) as u8;
    m[21] = ((sc_4 + 0x35) & 0xFF) as u8;
    m[22] = 0x54;
    m[23] = 0x98;
    m[24] = 0xA6;
    m[25] = ((v_15 + 0x35) & 0xFF) as u8;
    m[26] = 0x33;
    m[27] = 0x4D;
    m[28] = 0x05;
    m[29] = ((((bx!(171) >> 1) ^ 0x57) + (bx!(171) & 0xAE) + 0xF3) & 0xFF) as u8;
    m[30] = ((0xBB - t_24) & 0xFF) as u8;
    m[31] = ((u_29 + 0x35) & 0xFF) as u8;
    (b, k, s, m)
}

fn stage2_core(b328: &[u8; 328], k64: &[u8; 64]) -> ([u8; 328], [u8; 64], [u8; 64], [u8; 20]) {
    let mut b = *b328;
    let mut k = *k64;
    let mut s = S2_PLAIN;

    macro_rules! bx { ($i:expr) => { b328[($i) as usize] as i64 } }
    macro_rules! bv { ($i:expr) => { b[($i) as usize] as i64 } }
    macro_rules! kv { ($i:expr) => { k[($i) as usize] as i64 } }
    macro_rules! kx { ($i:expr) => { k64[($i) as usize] as i64 } }
    macro_rules! sv { ($i:expr) => { s[($i) as usize] as i64 } }
    macro_rules! t2 { ($i:expr) => { T2_PLAIN[($i) as usize] as i64 } }

    let lk_0 = t2!(bx!(250) & 0x3F);
    let lk_1 = t2!(lk_0 & 0x3F);
    b[233] = ((bx!(233) + mux(kx!(49), lk_1, maj(bx!(249), kx!(0) ^ 0x51, 0x51))) & 0xFF) as u8;
    let lk_2 = t2!(bx!(168) & 0x3F);
    let lk_3 = t2!(bx!(38) & 0x3F);
    b[103] = ((bx!(103)
        ^ ((((lk_2 & 0xBE) + ((lk_2 >> 1) ^ 0x5F) - lk_3 + 0xA0) & 0xFF)))
        & 0xFF) as u8;
    k[58] = ((kx!(58) + 0x99) & 0xFF) as u8;
    let lk_4 = kv!(bx!(46) & 0x3F);
    let lk_5 = sv!(bx!(153) & 0x3F);
    let lk_6 = t2!(bx!(151) & 0x3F);
    b[154] = ((bx!(154) ^ t2!((!bx!(251)) & 0x3F)) & 0xFF) as u8;
    let lk_8 = sv!(bx!(114) & 0x3F);
    b[34] = lk_8 as u8;
    k[8] = ((kx!(8) ^ 0x42) & 0xFF) as u8;
    let lk_9 = sv!(lk_8 & 0x3F);
    let lk_10 = t2!(bx!(108) & 0x3F);
    k[28] = ((kx!(28) + (maj(kx!(34), lk_10, lk_9) & 0x10) + 0xAF) & 0xFF) as u8;
    k[61] = ((kx!(23) ^ kx!(61)) & 0xFF) as u8;
    let sc_0 = (((lk_5 ^ 1) & (lk_6 ^ 1)) & 0x11) ^ 0x19;
    s[49] = ((bx!(124) & sc_0) ^ 0x3D) as u8;
    let lk_11 = t2!(bx!(61) & 0x3F);
    b[3] = ((bx!(3) - maj(kx!(31) & 0xBD, (lk_11 * 0xD5) & 0xFF, 0x33)) & 0xFF) as u8;
    let lk_12 = kv!(bx!(164) & 0x3F);
    b[107] = ((bx!(107) - (mux(kx!(31), lk_12, bx!(71)) & 0x2F) - 0x40) & 0xFF) as u8;
    b[214] = (((bx!(111) & 0x5D) ^ 0xA2 ^ bx!(214)) & 0xFF) as u8;
    k[16] = ((kx!(16) + t2!(sc_0)) & 0xFF) as u8;
    let lk_14 = sv!(bx!(70) & 0x3F);
    let lk_15 = sv!(bx!(7) & 0x3F);
    k[4] = t2!(bx!(75) & 0x3F) as u8;
    k[40] = ((kx!(40) + ror8_nz((lk_14 & 0xAD) ^ 0x42, lk_15 & 3)) & 0xFF) as u8;
    k[35] = ((kx!(35) - (t2!(bx!(111) & 0x3F) & 0x6B) + 0x80) & 0xFF) as u8;
    let lk_18 = sv!(bx!(202) & 0x3F);
    k[11] = ((kx!(11) - ((mux(kx!(39), lk_18 ^ 0x2A, 0x67) & kx!(54)) ^ 0x2A)) & 0xFF) as u8;
    let sc_1 = ((((bx!(131) & 0x84) | ((bx!(131) >> 1) & 0x62)) ^ 0x24) + 0xE6) & 0xFF;
    let lk_19 = sv!(bx!(101) & 0x3F);
    let lk_20 = kv!(bx!(164) & 0x3F);
    k[21] = bx!(102) as u8;
    let lk_21 = kv!(bx!(83) & 0x3F);
    s[51] = ((0x59 - (lk_21 & 0x55)) & 0xFF) as u8;
    k[12] = ((kx!(12) + sv!(bx!(188) & 0x3F)) & 0xFF) as u8;
    b[17] = ((bx!(148) + bx!(17)) & 0xFF) as u8;
    let lk_23 = kv!(bx!(243) & 0x3F);
    s[6] = rol8_nz((kx!(42).pow(3)) & 0xFF, lk_23 / 3) as u8;
    b[142] = ((bx!(142) ^ 0xF7) & 0xFF) as u8;
    let lk_24 = kv!(bx!(23) & 0x3F);
    b[176] = ((bx!(176) + 0xAC - (lk_24 & 0x28)) & 0xFF) as u8;
    b[147] = 0x18;
    let lk_25 = t2!((((((lk_19 >> 1) ^ 0x3B) & (lk_20 ^ 0x3B)) ^ 0x24) + 0x36) & 0x3F);
    b[242] = 0x2D;
    let lk_26 = t2!(bv!(103) & 0x3F);
    k[59] = ((kx!(59) + ((lk_25 * 0x6E) & 0x9E) + 0x61) & 0xFF) as u8;
    k[57] = ((kx!(57) + ror8_nz(0xAF, ror8_nz(lk_26, bx!(115)) & 7) + 0x10) & 0xFF) as u8;
    s[15] = ((sv!(bx!(151) & 0x3F) ^ 0x44) & 0xFF) as u8;
    k[17] = ((kx!(17) + 0xD3) & 0xFF) as u8;
    k[15] = ((kx!(15) - bx!(173) * bx!(173)) & 0xFF) as u8;
    let lk_28 = sv!(bx!(67) & 0x3F);
    b[119] = ((bx!(119) ^ t2!(bx!(0) & 0x3F)) & 0xFF) as u8;
    let sc_4 = ((((kx!(42) << 1) & 0x74) | ((lk_28 << 1) & 0x8A)) + 0x3B) & 0xFF;
    k[46] = ((kx!(46) ^ maj(bx!(125) & 0xF7, kx!(54), 0xCE)) & 0xFF) as u8;
    b[171] = 0xA2;
    k[40] = ((kv!(40) ^ t2!((sc_4 + 0x17) & 0x3E)) & 0xFF) as u8;
    let lk_31 = kv!((sc_1 + 0x3A) & 0x26);
    k[29] = ((kx!(29) + lk_31 * 2) & 0xFF) as u8;
    let lk_32 = t2!(bx!(51) & 0x3F);
    k[15] = ((kv!(15) + ((lk_10 / 3) & mux(0x19, bx!(61), lk_32))) & 0xFF) as u8;
    k[41] = ((kx!(41) - kx!(23)) & 0xFF) as u8;
    let lk_34 = kv!(bx!(45) & 0x3F);
    let lk_35 = kv!(bx!(46) & 0x3F);
    k[5] = ((((lk_34 + 0xE7) & 0xFF) * (lk_35 >> 1)) & 0xFF) as u8;
    let lk_36 = kv!(bx!(193) & 0x3F);
    let sc_5 = maj((0x19 - lk_36) & 0xFF, mux(6, kv!(40), kx!(6)), 0xF6) ^ 0x3D;
    k[36] = (((kx!(31) & 3) ^ (sc_5 & 0x78) ^ 0xEC) & 0xFF) as u8;
    b[73] = ((-((sv!(bx!(97) & 0x3F) / 3) * 4)) & 0xFF) as u8;
    s[59] = bx!(32) as u8;
    let lk_38 = t2!(bx!(100) & 0x3F);
    s[50] = ((0xC2 - (((bx!(248) & 1) ^ 0x68) & ror8_nz(bx!(29), lk_38))) & 0xFF) as u8;
    k[39] = ((kx!(39) ^ t2!(bx!(229) & 0x3F)) & 0xFF) as u8;
    let lk_40 = sv!(bx!(237) & 0x3F);
    let lk_41 = sv!(bx!(35) & 0x3F);
    b[61] = ((bx!(61) ^ (maj(lk_40, lk_41 | 6, 0x18) | 0x60)) & 0xFF) as u8;
    s[8] = 0x6A;
    let rot_a9 = ror8_nz(0xA9, lk_4 / 5);
    let sc_7 = rot_a9 ^ 0xDA;
    k[6] = ((kx!(6) + (((rot_a9 & 0x52) ^ 0xFF) * 0x91)) & 0xFF) as u8;
    let lk_42 = sv!((bx!(248) & 0x11) ^ 0x0A);
    let lk_43 = t2!(bx!(120) & 0x3F);
    s[52] = ((0xAE
        - mux(
            kx!(23),
            (lk_42 - bx!(88)) & 0xFF,
            mux(kx!(33), lk_43, bx!(63)),
        ))
        & 0xFF) as u8;
    k[43] = ((bx!(27) & 0x10) | 0xC0) as u8;

    let out = [
        ((((sc_7 - bx!(6)).pow(3)) + 0x57) & 0xFF) as u8,
        0xE0,
        ((sc_7 + 0x33) & 0xFF) as u8,
        0x3F,
        0xC7,
        (((bx!(248) & 0x51) + 0x7F) & 0xFF) as u8,
        0xD6,
        0xB1,
        ((sc_1 - (bx!(226) & 0x1B) + 0x19) & 0xFF) as u8,
        ((sc_4 + 0xC6) & 0xFF) as u8,
        (((sc_5 ^ 0x6A) - 1) & 0xFF) as u8,
        ((sc_0 + 0x2D) & 0xFF) as u8,
        0x98,
        0xDE,
        0xBE,
        0x59,
        0xC1,
        0x08,
        0xB9,
        0x24,
    ];
    (b, k, s, out)
}

/// Compute the full 20-byte digest produced by the key engine routine for an android_id.
pub fn f1_digest20(android_id: &str) -> Result<[u8; 20]> {
    if android_id.is_empty() || !android_id.is_ascii() {
        return Err(Error::new("android_id must be a non-empty ASCII string"));
    }
    let aid_bytes = android_id.as_bytes();

    let n_out = calc_n(aid_bytes);
    let b1_vec = mix_1312(aid_bytes);
    let b1_in: [u8; 328] = b1_vec.try_into().unwrap();
    let (b1, k1, s1, m_raw) = stage1_core(&b1_in, n_out, &K1_PLAIN);
    let mut m = m_raw;
    absorb_xor(&mut m, &s1, &k1, &b1);
    let m_plain = diffuse_256_stage1(&m);

    let b2_vec = mix_1312(&m_plain);
    let b2_in: [u8; 328] = b2_vec.try_into().unwrap();
    let (b2, k2, s2, out_raw) = stage2_core(&b2_in, &K2_PLAIN);
    let mut out = out_raw;
    absorb_xor(&mut out, &s2, &k2, &b2);
    diffuse_256_stage2(&mut out);
    Ok(out)
}

fn normalize_android_id(android_id: &str) -> Result<&str> {
    if android_id.len() != 16 || !android_id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(Error::new(format!(
            "android_id must be exactly 16 hex characters, got: {android_id:?}"
        )));
    }
    Ok(android_id)
}

fn check_segment14(value: &str, name: &str) -> Result<()> {
    let bytes = value.as_bytes();
    if value.chars().count() != 14
        || bytes.iter().any(|b| !(0x21..=0x7E).contains(b) || *b == b'.')
    {
        return Err(Error::new(format!(
            "{name} must be exactly 14 printable ASCII characters other than '.', got: {value:?}"
        )));
    }
    Ok(())
}

/// Return segment F4 = sha1(android_id ASCII)[-14:] as 14 lowercase hex chars.
pub fn f4(android_id: &str) -> Result<String> {
    normalize_android_id(android_id)?;
    use sha1::{Digest, Sha1};
    let digest = Sha1::digest(android_id.as_bytes());
    let hex = hex_bytes(&digest);
    Ok(hex[hex.len() - 14..].to_owned())
}

fn hex_bytes(data: &[u8]) -> String {
    data.iter().map(|b| format!("{b:02x}")).collect()
}

/// Build the full 111-character GUID for an android_id.
pub fn build_guid(android_id: &str, f2: &str, conf2: &str) -> Result<String> {
    let aid = normalize_android_id(android_id)?;
    let f2_norm = if f2.is_empty() { DEFAULT_F2 } else { f2 };
    check_segment14(f2_norm, "f2")?;
    let f3 = if conf2.is_empty() { ZERO_SEGMENT } else { conf2 };
    check_segment14(f3, "conf2")?;
    let f1 = f1_digest20(aid)?;
    let f1_hex = hex_bytes(&f1[..18]);
    Ok(format!(
        "{}.{}.{}.{}.{}.{}",
        f1_hex,
        f2_norm,
        f3,
        f4(aid)?,
        ZERO_SEGMENT,
        ZERO_SEGMENT
    ))
}
